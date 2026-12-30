pub use super::vulkan::ffi::CallingConvention;
use super::vulkan::{
    Gpu,
    ffi::{Dispatch, scoped},
};
use crate::{Composition, DrawResult, Error};
use std::{
    cell::Cell,
    ffi::{CStr, c_void},
    rc::Rc,
};

/// A host-owned Vulkan surface and instance. Keep both alive until the
/// renderer has dropped. Risco owns its logical device and swapchain.
pub struct VulkanTarget {
    pub(super) instance: *mut c_void,
    pub(super) surface: *mut c_void,
    size: Cell<[i32; 2]>,
    api: Rc<Dispatch>,
}

impl VulkanTarget {
    /// # Safety
    /// The instance and surface must belong together and remain live for
    /// this target's lifetime. Resolve each name for that instance, using
    /// the given ABI, and keep the loader and all addresses valid. Only
    /// this renderer may present to the surface while it holds the target.
    pub unsafe fn new(
        instance: *mut c_void,
        surface: *mut c_void,
        abi: CallingConvention,
        resolve: impl FnMut(&CStr) -> *mut c_void,
    ) -> DrawResult<Self> {
        if instance.is_null() || surface.is_null() {
            return Err(Error::InvalidWindow);
        }
        let api = Dispatch::load(abi, resolve).ok_or(Error::NoDevice)?;
        Ok(Self {
            instance,
            surface,
            size: Cell::new([0, 0]),
            api: Rc::new(api),
        })
    }

    pub(super) fn size(&self) -> [i32; 2] {
        self.size.get()
    }
}

/// A Vulkan renderer borrowing a host surface on this thread.
pub struct VulkanRenderer<'a, const N: usize> {
    target: &'a VulkanTarget,
    gpu: Option<Gpu<'a, N>>,
}

impl<'a, const N: usize> VulkanRenderer<'a, N> {
    /// Create a swapchain at the supplied size in pixels.
    pub fn open(target: &'a mut VulkanTarget, size: [i32; 2]) -> DrawResult<Self> {
        if size.iter().any(|&v| v <= 0) {
            return Err(Error::InvalidWindow);
        }
        target.size.set(size);
        let gpu = scoped(&target.api, || Gpu::open_host(target))?;
        Ok(Self {
            target,
            gpu: Some(gpu),
        })
    }

    /// Physical device name, or `unknown` after a failed frame.
    pub fn name(&self) -> &CStr {
        self.gpu.as_ref().map_or(c"unknown", Gpu::renderer)
    }

    /// Submit a frame and resize the swapchain if the drawable size changed.
    pub fn present(&mut self, size: [i32; 2], scene: &Composition<'_, N>) -> DrawResult {
        if size.iter().any(|&v| v <= 0) {
            return Err(Error::InvalidWindow);
        }
        self.target.size.set(size);
        scoped(&self.target.api, || {
            let gpu = self.gpu.as_mut().ok_or(Error::Presentation)?;
            #[cfg(feature = "blend")]
            super::shared::validate_blend_layers(scene, gpu.advanced_blend())?;
            let result = gpu.render(
                scene,
                #[cfg(feature = "vulkan-damage")]
                None,
            );
            if result.is_err() {
                self.gpu = None;
            }
            result
        })
    }
}

impl<const N: usize> Drop for VulkanRenderer<'_, N> {
    fn drop(&mut self) {
        scoped(&self.target.api, || drop(self.gpu.take()));
    }
}

#[cfg(test)]
mod tests {
    use super::super::vulkan::ffi;
    use super::*;

    #[cfg(target_arch = "x86_64")]
    unsafe extern "C" fn first(_: ffi::Device) -> i32 {
        17
    }

    #[cfg(target_arch = "x86_64")]
    unsafe extern "win64" fn second(_: ffi::Device) -> i32 {
        23
    }

    #[test]
    fn missing_commands_fail_before_device_creation() {
        assert!(Dispatch::load(CallingConvention::C, |_| std::ptr::null_mut()).is_none());
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn nested_calls_restore_the_outer_table_and_abi() {
        let a = Rc::new(Dispatch::load(CallingConvention::C, |_| first as *mut c_void).unwrap());
        let b =
            Rc::new(Dispatch::load(CallingConvention::Win64, |_| second as *mut c_void).unwrap());
        // SAFETY: Only device_wait_idle is called. Both test entries match
        // its signature and accept the null device without dereferencing it.
        let invoke = || unsafe { ffi::device_wait_idle(ffi::Device::default()) };
        scoped(&a, || {
            assert_eq!(invoke(), 17);
            assert_eq!(scoped(&b, invoke), 23);
            assert_eq!(invoke(), 17);
        });
    }
}
