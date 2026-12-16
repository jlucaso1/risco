use super::{
    Gpu,
    device::{Result, check},
    ffi as vk,
};
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct HeapEvidence {
    pub index: u32,
    pub flags: u32,
    pub size: u64,
    // None means the optional budget query was unavailable. Some(0) is a
    // reported zero estimate and stays distinct from unsupported.
    pub budget: Option<u64>,
    pub usage: Option<u64>,
    // Raw fact that some memory type in this heap is host visible. A
    // discrete GPU can expose this through resizable BAR, so it says
    // nothing on its own about shared system memory.
    pub host_visible: bool,
    // Cumulative bytes requested through vkAllocateMemory on this thread.
    // Includes test readback buffers. Not a live or budget figure.
    pub requested_cumulative_bytes: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct MemoryEvidence {
    // VkPhysicalDeviceType from the header, reported raw.
    pub device_type: u32,
    pub heaps: Vec<HeapEvidence>,
}

pub(crate) fn timestamp_delta(start: u64, end: u64, valid_bits: u32) -> u64 {
    if valid_bits == 0 {
        return 0;
    }
    if valid_bits >= 64 {
        return end.wrapping_sub(start);
    }
    let mask = (1u64 << valid_bits) - 1;
    end.wrapping_sub(start) & mask
}

impl<const N: usize> Gpu<'_, N> {
    pub(crate) fn timestamp_support(&self) -> (u32, f32) {
        (
            self.ctx.timestamp_valid_bits,
            self.ctx.properties.limits.timestamp_period,
        )
    }

    pub(crate) fn gpu_duration_ns(&self) -> Result<f64> {
        let frame = &self.chain.frames[self.chain.last];
        let (valid_bits, period_ns) = self.timestamp_support();
        assert!(!frame.queries.0.is_null());
        frame.wait()?;
        let mut ticks = [0u64; 2];
        let code = unsafe {
            vk::get_query_pool_results(
                self.ctx.device,
                frame.queries,
                0,
                2,
                size_of::<[u64; 2]>(),
                ticks.as_mut_ptr().cast(),
                size_of::<u64>() as u64,
                vk::QUERY_RESULT_64_BIT,
            )
        };
        check(code)?;
        Ok(timestamp_delta(ticks[0], ticks[1], valid_bits) as f64 * f64::from(period_ns))
    }

    fn memory_budget(&self) -> Option<vk::PhysicalDeviceMemoryBudgetPropertiesEXT> {
        if !self.ctx.memory_budget_enabled {
            return None;
        }
        // SAFETY: The name and signature match
        // vkGetPhysicalDeviceMemoryProperties2KHR in vulkan_core.h. The
        // pointer is only used when the loader returns one and the KHR
        // instance extension was enabled at instance creation.
        let get = unsafe {
            vk::get_instance_proc_addr(
                self.ctx.instance,
                c"vkGetPhysicalDeviceMemoryProperties2KHR".as_ptr(),
            )
        }?;
        // SAFETY: get came from vkGetInstanceProcAddr for the name above.
        let get: vk::GetMemoryProperties2Khr = unsafe { std::mem::transmute(get) };
        let mut props = vk::PhysicalDeviceMemoryProperties2 {
            memory_properties: self.ctx.memory,
            ..Default::default()
        };
        let mut budget = vk::PhysicalDeviceMemoryBudgetPropertiesEXT::default();
        props.p_next = std::ptr::addr_of_mut!(budget).cast();
        unsafe { get(self.ctx.physical, &mut props) };
        Some(budget)
    }

    pub(crate) fn memory_evidence(&self) -> MemoryEvidence {
        let budget = self.memory_budget();
        let requested = crate::platform::checks::requested_by_heap();
        let heap_count = self.ctx.memory.memory_heap_count.min(16) as usize;
        let mut heaps = Vec::with_capacity(heap_count);
        for (index, heap) in self
            .ctx
            .memory
            .memory_heaps
            .iter()
            .take(heap_count)
            .enumerate()
        {
            let host_visible = self
                .ctx
                .memory
                .memory_types
                .iter()
                .take(self.ctx.memory.memory_type_count.min(32) as usize)
                .any(|t| {
                    t.heap_index == index as u32
                        && t.property_flags & vk::MEMORY_PROPERTY_HOST_VISIBLE_BIT != 0
                });
            heaps.push(HeapEvidence {
                index: index as u32,
                flags: heap.flags,
                size: heap.size,
                budget: budget.map(|b| b.heap_budget[index]),
                usage: budget.map(|b| b.heap_usage[index]),
                host_visible,
                requested_cumulative_bytes: requested[index],
            });
        }
        MemoryEvidence {
            device_type: self.ctx.properties.device_type,
            heaps,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamp_delta_handles_wrap_and_valid_bits() {
        assert_eq!(timestamp_delta(100, 250, 36), 150);
        let mask = (1u64 << 36) - 1;
        assert_eq!(timestamp_delta(mask - 9, 5, 36), 15);
        assert_eq!(timestamp_delta(123, 999, 0), 0);
        assert_eq!(timestamp_delta(u64::MAX - 2, 2, 64), 5);
        assert_eq!(timestamp_delta(7, 7, 36), 0);
        // Bits above the valid count are ignored even when they differ.
        assert_eq!(timestamp_delta(1 << 40, (1 << 40) + 3, 36), 3);
    }
}
