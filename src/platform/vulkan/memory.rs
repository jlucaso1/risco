use super::{
    device::{Context, Result, check, create},
    ffi as vk,
};
use crate::Error;
use std::ptr::null;

pub(super) fn allocate(
    ctx: &Context,
    requirements: vk::MemoryRequirements,
    flags: u32,
) -> Result<vk::DeviceMemory> {
    let types = ctx
        .memory
        .memory_types
        .get(..ctx.memory.memory_type_count as usize)
        .ok_or(Error::InvalidDeviceData)?;
    let index = types
        .iter()
        .enumerate()
        .position(|(i, t)| {
            requirements.memory_type_bits & (1 << i) != 0 && t.property_flags & flags == flags
        })
        .ok_or(Error::UnsupportedMemory)?;
    #[cfg(test)]
    crate::platform::checks::requested(requirements.size, types[index].heap_index);
    let info = vk::MemoryAllocateInfo {
        allocation_size: requirements.size,
        memory_type_index: index as u32,
        ..Default::default()
    };
    create(|out| unsafe { vk::allocate_memory(ctx.device, &info, null(), out) })
}

pub(super) fn view(
    device: vk::Device,
    image: vk::Image,
    format: u32,
    aspect: u32,
) -> Result<vk::ImageView> {
    view_with_components(
        device,
        image,
        format,
        aspect,
        vk::ComponentMapping::default(),
    )
}

pub(super) fn view_with_components(
    device: vk::Device,
    image: vk::Image,
    format: u32,
    aspect: u32,
    components: vk::ComponentMapping,
) -> Result<vk::ImageView> {
    let info = vk::ImageViewCreateInfo {
        image,
        format,
        view_type: vk::IMAGE_VIEW_TYPE_2D,
        components,
        subresource_range: subresource_range(aspect),
        ..Default::default()
    };
    create(|out| unsafe { vk::create_image_view(device, &info, null(), out) })
}

pub(super) fn subresource_range(aspect: u32) -> vk::ImageSubresourceRange {
    vk::ImageSubresourceRange {
        aspect_mask: aspect,
        level_count: 1,
        layer_count: 1,
        ..Default::default()
    }
}

#[cfg(any(feature = "textures", test))]
pub(super) fn image_copy(width: u32, height: u32, x: i32, y: i32) -> vk::BufferImageCopy {
    vk::BufferImageCopy {
        image_subresource: vk::ImageSubresourceLayers {
            aspect_mask: vk::IMAGE_ASPECT_COLOR_BIT,
            layer_count: 1,
            ..Default::default()
        },
        image_offset: vk::Offset3D { x, y, z: 0 },
        image_extent: vk::Extent3D {
            width,
            height,
            depth: 1,
        },
        ..Default::default()
    }
}

/// Record one pipeline barrier with no dependency flags.
///
/// # Safety
/// The caller must be recording into `cmd`, and every barrier in
/// `memory` and `images` must stay valid for the call.
#[cfg(any(feature = "textures", test))]
pub(super) unsafe fn barrier(
    cmd: vk::CommandBuffer,
    src_stage: u32,
    dst_stage: u32,
    memory: &[vk::MemoryBarrier],
    images: &[vk::ImageMemoryBarrier],
) {
    unsafe {
        vk::cmd_pipeline_barrier(
            cmd,
            src_stage,
            dst_stage,
            0,
            memory.len() as u32,
            if memory.is_empty() {
                null()
            } else {
                memory.as_ptr()
            },
            0,
            null(),
            images.len() as u32,
            if images.is_empty() {
                null()
            } else {
                images.as_ptr()
            },
        )
    }
}

#[derive(Default)]
pub(super) struct Depth {
    device: vk::Device,
    image: vk::Image,
    memory: vk::DeviceMemory,
    pub view: vk::ImageView,
}

impl Depth {
    pub fn new(ctx: &Context, extent: vk::Extent2D) -> Result<Self> {
        let info = vk::ImageCreateInfo {
            image_type: vk::IMAGE_TYPE_2D,
            format: vk::FORMAT_D16_UNORM,
            extent: vk::Extent3D {
                width: extent.width,
                height: extent.height,
                depth: 1,
            },
            mip_levels: 1,
            array_layers: 1,
            samples: vk::SAMPLE_COUNT_1_BIT,
            usage: vk::IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT,
            ..Default::default()
        };
        let device = ctx.device;
        let mut depth = Self {
            device,
            ..Default::default()
        };
        unsafe {
            depth.image = create(|out| vk::create_image(device, &info, null(), out))?;
            let mut requirements = vk::MemoryRequirements::default();
            vk::get_image_memory_requirements(device, depth.image, &mut requirements);
            depth.memory = allocate(ctx, requirements, vk::MEMORY_PROPERTY_DEVICE_LOCAL_BIT)?;
            check(vk::bind_image_memory(device, depth.image, depth.memory, 0))?;
        }
        depth.view = view(device, depth.image, info.format, vk::IMAGE_ASPECT_DEPTH_BIT)?;
        Ok(depth)
    }
}

impl Drop for Depth {
    fn drop(&mut self) {
        if self.device.0.is_null() {
            return;
        }
        unsafe {
            vk::destroy_image_view(self.device, self.view, null());
            vk::destroy_image(self.device, self.image, null());
            vk::free_memory(self.device, self.memory, null());
        }
    }
}

#[derive(Default)]
pub(super) struct Buffer {
    device: vk::Device,
    pub handle: vk::Buffer,
    memory: vk::DeviceMemory,
    pub data: *mut u8,
    pub bytes: usize,
}

impl Buffer {
    #[cfg(feature = "mesh3d")]
    pub fn instances(ctx: &Context, bytes: usize) -> Result<Self> {
        // Small, sequential writes can go straight to a host-visible
        // device heap. Keep large streams off limited PCIe BAR apertures.
        let usage = vk::BUFFER_USAGE_VERTEX_BUFFER_BIT;
        if bytes <= 1024 * 1024 {
            match Self::mapped(ctx, bytes, usage, vk::MEMORY_PROPERTY_DEVICE_LOCAL_BIT) {
                Err(
                    Error::UnsupportedMemory
                    | Error::OutOfMemory
                    | Error::Vulkan(vk::ERROR_MEMORY_MAP_FAILED),
                ) => {}
                result => return result,
            }
        }
        Self::new(ctx, bytes, usage)
    }

    pub fn new(ctx: &Context, bytes: usize, usage: u32) -> Result<Self> {
        Self::mapped(ctx, bytes, usage, 0)
    }

    fn mapped(ctx: &Context, bytes: usize, usage: u32, extra: u32) -> Result<Self> {
        let info = vk::BufferCreateInfo {
            size: bytes as u64,
            usage,
            ..Default::default()
        };
        let device = ctx.device;
        let mut buffer = Self {
            device,
            bytes,
            ..Default::default()
        };
        unsafe {
            buffer.handle = create(|out| vk::create_buffer(device, &info, null(), out))?;
            let mut requirements = vk::MemoryRequirements::default();
            vk::get_buffer_memory_requirements(device, buffer.handle, &mut requirements);
            buffer.memory = allocate(
                ctx,
                requirements,
                vk::MEMORY_PROPERTY_HOST_VISIBLE_BIT
                    | vk::MEMORY_PROPERTY_HOST_COHERENT_BIT
                    | extra,
            )?;
            check(vk::bind_buffer_memory(
                device,
                buffer.handle,
                buffer.memory,
                0,
            ))?;
            buffer.data =
                create(|out| vk::map_memory(device, buffer.memory, 0, info.size, 0, out))?.cast();
        }
        Ok(buffer)
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        if self.device.0.is_null() {
            return;
        }
        unsafe {
            if !self.data.is_null() {
                vk::unmap_memory(self.device, self.memory);
            }
            vk::destroy_buffer(self.device, self.handle, null());
            vk::free_memory(self.device, self.memory, null());
        }
    }
}
