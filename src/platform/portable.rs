//! A host supplies the Vulkan instance, surface and entry points.
//! No window system or loader library is linked into the portable executable.

#[path = "shared.rs"]
mod shared;
#[cfg(feature = "mesh3d")]
use shared::validate_mesh_layers;
#[cfg(any(feature = "soft-present", feature = "vulkan-damage"))]
pub use shared::{Damage, DamageRect};
#[path = "vulkan/mod.rs"]
mod vulkan;

use crate::{Composition, DrawResult, Error};
use std::{
    cell::Cell,
    ffi::{CStr, c_void},
    rc::Rc,
};
pub(crate) use vulkan::RetainedUpload;
pub use vulkan::ffi::CallingConvention;
use vulkan::{
    Gpu,
    ffi::{Dispatch, scoped},
};

/// A host-owned Vulkan surface and instance. Keep both alive until the
/// renderer has dropped. Risco owns its logical device and swapchain.
pub struct VulkanTarget {
    instance: *mut c_void,
    surface: *mut c_void,
    size: Cell<[i32; 2]>,
    api: Rc<Dispatch>,
}

type Connection = VulkanTarget;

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

    fn size(&self) -> [i32; 2] {
        self.size.get()
    }
    fn note_presented(&self) {}
}

/// A Vulkan renderer borrowing a host surface on this thread.
pub struct VulkanRenderer<'a, const N: usize> {
    target: &'a VulkanTarget,
    gpu: Option<Gpu<'a, N>>,
}

impl<'a, const N: usize> VulkanRenderer<'a, N> {
    pub fn open(target: &'a mut VulkanTarget, size: [i32; 2]) -> DrawResult<Self> {
        if size.iter().any(|&v| v <= 0) {
            return Err(Error::InvalidWindow);
        }
        target.size.set(size);
        let gpu = scoped(&target.api, || Gpu::open(target))?;
        Ok(Self {
            target,
            gpu: Some(gpu),
        })
    }

    pub fn name(&self) -> &CStr {
        self.gpu.as_ref().map_or(c"unknown", Gpu::renderer)
    }

    pub fn present(&mut self, size: [i32; 2], scene: &Composition<'_, N>) -> DrawResult {
        if size.iter().any(|&v| v <= 0) {
            return Err(Error::InvalidWindow);
        }
        self.target.size.set(size);
        scoped(&self.target.api, || {
            let gpu = self.gpu.as_mut().ok_or(Error::Presentation)?;
            #[cfg(feature = "blend")]
            shared::validate_blend_layers(scene, gpu.advanced_blend())?;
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
