use super::ffi as vk;
use crate::Error;
use std::{
    ffi::CStr,
    ptr::{null, null_mut},
};

pub(super) type Result<T> = std::result::Result<T, Error>;

pub(super) fn check(code: i32) -> Result<()> {
    if code == vk::SUCCESS {
        Ok(())
    } else {
        Err(match code {
            vk::ERROR_OUT_OF_HOST_MEMORY | vk::ERROR_OUT_OF_DEVICE_MEMORY => Error::OutOfMemory,
            vk::ERROR_DEVICE_LOST => Error::DeviceLost,
            vk::ERROR_SURFACE_LOST => Error::SurfaceLost,
            code => Error::Vulkan(code),
        })
    }
}

pub(super) fn create<T: Default>(call: impl FnOnce(*mut T) -> i32) -> Result<T> {
    let mut out = T::default();
    check(call(&mut out))?;
    Ok(out)
}

pub(super) fn enumerate<T: Default + Copy>(
    mut call: impl FnMut(*mut u32, *mut T) -> i32,
) -> Result<Vec<T>> {
    let mut items = Vec::new();
    for _ in 0..4 {
        let mut n = 0;
        check(call(&mut n, null_mut()))?;
        if n == 0 {
            return Ok(Vec::new());
        }
        items.clear();
        items
            .try_reserve_exact(n as usize)
            .map_err(|_| Error::OutOfMemory)?;
        items.resize(n as usize, T::default());
        let result = call(&mut n, items.as_mut_ptr());
        if result != vk::INCOMPLETE {
            check(result)?;
            if n as usize > items.len() {
                return Err(Error::InvalidDeviceData);
            }
            items.truncate(n as usize);
            return Ok(items);
        }
    }
    Err(Error::InvalidDeviceData)
}

#[derive(Default)]
pub(super) struct Context {
    pub instance: vk::Instance,
    pub physical: vk::PhysicalDevice,
    pub surface: vk::Surface,
    pub device: vk::Device,
    pub family: u32,
    pub queue: vk::Queue,
    pub memory: vk::PhysicalDeviceMemoryProperties,
    properties: vk::PhysicalDeviceProperties,
    #[cfg(test)]
    pub timestamp_valid_bits: u32,
    #[cfg(test)]
    pub memory_budget_enabled: bool,
    #[cfg(test)]
    pub properties2_enabled: bool,
}

impl Context {
    pub fn new<const N: usize>(extensions: [&CStr; N]) -> Result<Self> {
        let extensions = extensions.map(CStr::as_ptr);
        let app = vk::ApplicationInfo {
            p_engine_name: c"Risco".as_ptr(),
            api_version: 1 << 22,
            ..Default::default()
        };
        #[cfg(test)]
        let mut names: Vec<*const std::ffi::c_char> = extensions.to_vec();
        #[cfg(test)]
        let mut properties2_enabled = false;
        #[cfg(test)]
        if let Ok(props) =
            enumerate(|n, p| unsafe { vk::enumerate_instance_extension_properties(null(), n, p) })
            && props.iter().any(|ext| {
                // SAFETY: extension_name is a null-terminated Vulkan string.
                (unsafe { CStr::from_ptr(ext.extension_name.as_ptr()) })
                    == c"VK_KHR_get_physical_device_properties2"
            })
        {
            properties2_enabled = true;
            names.push(c"VK_KHR_get_physical_device_properties2".as_ptr());
        }
        #[cfg(test)]
        let (extension_count, extension_names) = (names.len() as u32, names.as_ptr());
        #[cfg(not(test))]
        let (extension_count, extension_names) = (extensions.len() as u32, extensions.as_ptr());
        let info = vk::InstanceCreateInfo {
            p_application_info: &app,
            enabled_extension_count: extension_count,
            pp_enabled_extension_names: extension_names,
            ..Default::default()
        };
        let instance = create(|out| unsafe { vk::create_instance(&info, null(), out) })?;
        Ok(Self {
            instance,
            #[cfg(test)]
            properties2_enabled,
            ..Self::default()
        })
    }

    pub fn devices(&self) -> Result<Vec<vk::PhysicalDevice>> {
        enumerate(|n, p| unsafe { vk::enumerate_physical_devices(self.instance, n, p) })
    }

    pub fn connect(&mut self, physical: vk::PhysicalDevice) -> Result<bool> {
        let present = !self.surface.0.is_null();
        let swapchain = c"VK_KHR_swapchain";
        unsafe {
            #[cfg(test)]
            let mut budget_enabled = false;
            if present {
                let extensions = enumerate(|n, p| {
                    vk::enumerate_device_extension_properties(physical, null(), n, p)
                })?;
                if !extensions
                    .iter()
                    .any(|ext| CStr::from_ptr(ext.extension_name.as_ptr()) == swapchain)
                {
                    return Ok(false);
                }
                #[cfg(test)]
                if self.properties2_enabled
                    && extensions.iter().any(|ext| {
                        CStr::from_ptr(ext.extension_name.as_ptr()) == c"VK_EXT_memory_budget"
                    })
                {
                    budget_enabled = true;
                }
            }
            let families = enumerate(|n, p| {
                vk::get_physical_device_queue_family_properties(physical, n, p);
                vk::SUCCESS
            })?;
            for (i, q) in families.iter().enumerate() {
                if q.queue_flags & vk::QUEUE_GRAPHICS_BIT == 0 || q.queue_count == 0 {
                    continue;
                }
                let family = i as u32;
                if present {
                    let supported = create(|out| {
                        vk::get_physical_device_surface_support(physical, family, self.surface, out)
                    })?;
                    if supported == 0 {
                        continue;
                    }
                }
                let queue = vk::DeviceQueueCreateInfo {
                    queue_family_index: family,
                    queue_count: 1,
                    p_queue_priorities: &1.,
                    ..Default::default()
                };
                #[cfg(test)]
                let budget_name = c"VK_EXT_memory_budget";
                #[cfg(test)]
                let names = [swapchain.as_ptr(), budget_name.as_ptr()];
                #[cfg(not(test))]
                let names = [swapchain.as_ptr()];
                #[cfg(test)]
                let extension_count = present as u32 + budget_enabled as u32;
                #[cfg(not(test))]
                let extension_count = present as u32;
                let info = vk::DeviceCreateInfo {
                    queue_create_info_count: 1,
                    p_queue_create_infos: &queue,
                    enabled_extension_count: extension_count,
                    pp_enabled_extension_names: names.as_ptr(),
                    ..Default::default()
                };
                self.device = create(|out| vk::create_device(physical, &info, null(), out))?;
                #[cfg(test)]
                {
                    self.timestamp_valid_bits = q.timestamp_valid_bits;
                    self.memory_budget_enabled = budget_enabled;
                }
                self.physical = physical;
                self.family = family;
                vk::get_device_queue(self.device, family, 0, &mut self.queue);
                vk::get_physical_device_properties(physical, &mut self.properties);
                vk::get_physical_device_memory_properties(physical, &mut self.memory);
                return Ok(true);
            }
        }
        Ok(false)
    }

    // The probe example includes this file without the texture store.
    #[cfg(feature = "textures")]
    #[allow(dead_code)]
    pub fn max_image_dimension_2d(&self) -> u32 {
        self.properties.limits.max_image_dimension_2d
    }

    pub fn name(&self) -> &CStr {
        // Vulkan guarantees a null-terminated deviceName.
        unsafe { CStr::from_ptr(self.properties.device_name.as_ptr()) }
    }

    #[cfg(test)]
    pub fn device_type(&self) -> u32 {
        self.properties.device_type
    }

    #[cfg(test)]
    pub fn timestamp_period(&self) -> f32 {
        const _: () =
            assert!(vk::TIMESTAMP_PERIOD_OFFSET + 4 <= size_of::<vk::PhysicalDeviceLimits>());
        // SAFETY: The offset is timestampPeriod in VkPhysicalDeviceLimits,
        // verified against vulkan_core.h. The limits value lives in
        // self.properties for the life of the context.
        unsafe {
            std::ptr::addr_of!(self.properties.limits)
                .cast::<u8>()
                .add(vk::TIMESTAMP_PERIOD_OFFSET)
                .cast::<f32>()
                .read_unaligned()
        }
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        unsafe {
            if !self.device.0.is_null() {
                vk::destroy_device(self.device, null());
            }
            if !self.surface.0.is_null() {
                vk::destroy_surface(self.instance, self.surface, null());
            }
            if !self.instance.0.is_null() {
                vk::destroy_instance(self.instance, null());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vulkan_results_map_to_typed_errors() {
        assert_eq!(check(vk::SUCCESS), Ok(()));
        assert_eq!(check(vk::ERROR_DEVICE_LOST), Err(Error::DeviceLost));
        assert_eq!(check(vk::ERROR_SURFACE_LOST), Err(Error::SurfaceLost));
        assert_eq!(
            check(vk::ERROR_OUT_OF_DEVICE_MEMORY),
            Err(Error::OutOfMemory)
        );
        assert_eq!(
            check(vk::ERROR_OUT_OF_DATE),
            Err(Error::Vulkan(vk::ERROR_OUT_OF_DATE))
        );
    }
}
