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
}

impl Context {
    pub fn new<const N: usize>(extensions: [&CStr; N]) -> Result<Self> {
        let extensions = extensions.map(CStr::as_ptr);
        let app = vk::ApplicationInfo {
            p_engine_name: c"Risco".as_ptr(),
            api_version: 1 << 22,
            ..Default::default()
        };
        let info = vk::InstanceCreateInfo {
            p_application_info: &app,
            enabled_extension_count: extensions.len() as u32,
            pp_enabled_extension_names: extensions.as_ptr(),
            ..Default::default()
        };
        let instance = create(|out| unsafe { vk::create_instance(&info, null(), out) })?;
        Ok(Self {
            instance,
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
                let names = [swapchain.as_ptr()];
                let info = vk::DeviceCreateInfo {
                    queue_create_info_count: 1,
                    p_queue_create_infos: &queue,
                    enabled_extension_count: present as u32,
                    pp_enabled_extension_names: names.as_ptr(),
                    ..Default::default()
                };
                self.device = create(|out| vk::create_device(physical, &info, null(), out))?;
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
