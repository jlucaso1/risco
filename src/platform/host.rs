pub use super::vulkan::ffi::CallingConvention;
use super::vulkan::{
    Attachments, Gpu,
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

fn flat(layer: &crate::Layer<'_>) -> bool {
    match layer {
        crate::Layer::Empty | crate::Layer::Flat(_) => true,
        #[cfg(feature = "textures")]
        crate::Layer::TexturedFlat(_) => true,
        _ => false,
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
        Self::open_with(target, size, Attachments::ColorDepth)
    }

    /// Create a color-only swapchain for flat layers. World and backdrop
    /// layers return `InvalidGeometry` before acquisition. Use `open` for
    /// compositions that can switch between flat and depth-tested layers.
    pub fn open_flat(target: &'a mut VulkanTarget, size: [i32; 2]) -> DrawResult<Self> {
        Self::open_with(target, size, Attachments::Color)
    }

    fn open_with(
        target: &'a mut VulkanTarget,
        size: [i32; 2],
        attachments: Attachments,
    ) -> DrawResult<Self> {
        if size.iter().any(|&v| v <= 0) {
            return Err(Error::InvalidWindow);
        }
        target.size.set(size);
        let gpu = scoped(&target.api, || Gpu::open_host(target, attachments))?;
        Ok(Self {
            target,
            gpu: Some(gpu),
        })
    }

    /// Physical device name, or `unknown` after a failed frame.
    pub fn name(&self) -> &CStr {
        self.gpu.as_ref().map_or(c"unknown", Gpu::renderer)
    }

    #[cfg(feature = "textures")]
    fn texture_op<T>(
        &mut self,
        op: impl FnOnce(&mut Gpu<'_, N>) -> DrawResult<T>,
    ) -> DrawResult<T> {
        scoped(&self.target.api, || {
            let result = op(self.gpu.as_mut().ok_or(Error::Presentation)?);
            if matches!(result, Err(Error::DeviceLost | Error::SurfaceLost)) {
                self.gpu = None;
            }
            result
        })
    }

    #[cfg(feature = "textures")]
    /// Upload an image to this renderer.
    pub fn create_texture(&mut self, image: &crate::Image) -> DrawResult<crate::Texture> {
        self.texture_op(|gpu| gpu.create_texture(image))
    }

    ///
    #[cfg(feature = "external-image")]
    /// Upload a borrowed image before returning the lease to its owner.
    pub fn create_external_texture<R: FnOnce()>(
        &mut self,
        lease: &crate::ImageLease<'_, R>,
    ) -> DrawResult<crate::Texture> {
        self.texture_op(|gpu| gpu.create_external_texture(lease))
    }

    #[cfg(all(feature = "textures", feature = "vector-font"))]
    /// Upload the coverage atlas for a vector font.
    pub fn create_font_texture(&mut self, font: &crate::VectorFont) -> DrawResult<crate::Texture> {
        self.texture_op(|gpu| gpu.create_font_texture(font.coverage()))
    }

    #[cfg(all(feature = "textures", feature = "vector-font"))]
    /// Upload a dynamic font atlas.
    pub fn create_dynamic_font_texture(
        &mut self,
        font: &crate::DynamicFont,
    ) -> DrawResult<crate::Texture> {
        self.texture_op(|gpu| gpu.create_dynamic_font_texture(font))
    }

    #[cfg(all(feature = "textures", feature = "vector-font"))]
    /// Synchronize a dynamic font texture with its atlas.
    pub fn update_dynamic_font_texture(
        &mut self,
        texture: crate::Texture,
        font: &crate::DynamicFont,
    ) -> DrawResult {
        self.texture_op(|gpu| gpu.update_dynamic_font_texture(texture, font))
    }

    #[cfg(feature = "font-atlas")]
    /// Upload a font provider coverage page.
    pub fn create_provider_texture(
        &mut self,
        atlas: crate::FontAtlas<'_>,
    ) -> DrawResult<crate::Texture> {
        self.texture_op(|gpu| gpu.create_provider_texture(atlas))
    }

    #[cfg(feature = "font-atlas")]
    /// Replace a font provider coverage page.
    pub fn update_provider_texture(
        &mut self,
        texture: crate::Texture,
        atlas: crate::FontAtlas<'_>,
    ) -> DrawResult {
        self.texture_op(|gpu| gpu.update_provider_texture(texture, atlas))
    }

    #[cfg(feature = "textures")]
    /// Synchronize a texture with its source image.
    pub fn update_texture(&mut self, texture: crate::Texture, image: &crate::Image) -> DrawResult {
        self.texture_op(|gpu| gpu.update_texture(texture, image))
    }

    ///
    #[cfg(feature = "external-image")]
    /// Replace a texture from a borrowed frame.
    pub fn update_external_texture<R: FnOnce()>(
        &mut self,
        texture: crate::Texture,
        lease: &crate::ImageLease<'_, R>,
    ) -> DrawResult {
        self.texture_op(|gpu| gpu.update_external_texture(texture, lease))
    }

    #[cfg(feature = "textures")]
    /// Release a texture slot and invalidate the handle.
    pub fn destroy_texture(&mut self, texture: crate::Texture) -> DrawResult {
        self.texture_op(|gpu| gpu.destroy_texture(texture))
    }

    /// Submit a frame and resize the swapchain if the drawable size changed.
    pub fn present(&mut self, size: [i32; 2], scene: &Composition<'_, N>) -> DrawResult {
        if size.iter().any(|&v| v <= 0) {
            return Err(Error::InvalidWindow);
        }
        self.target.size.set(size);
        scoped(&self.target.api, || {
            let gpu = self.gpu.as_mut().ok_or(Error::Presentation)?;
            if gpu.attachments() == Attachments::Color && !scene.layers.iter().all(flat) {
                return Err(Error::InvalidGeometry);
            }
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
    unsafe extern "C" fn other(_: ffi::Device) -> i32 {
        31
    }

    #[cfg(target_arch = "x86_64")]
    unsafe extern "win64" fn second(_: ffi::Device) -> i32 {
        23
    }

    #[test]
    fn flat_swapchain_excludes_every_depth_test() {
        let batch = crate::Batch::default();
        assert!(flat(&crate::Layer::Flat(&batch)));
        assert!(flat(&crate::Layer::Empty));
        assert!(!flat(&crate::Layer::World(&batch)));
        assert!(!flat(&crate::Layer::Backdrop(&batch)));
        #[cfg(feature = "textures")]
        {
            let tex = crate::TexturedBatch::default();
            assert!(flat(&crate::Layer::TexturedFlat(&tex)));
            assert!(!flat(&crate::Layer::TexturedWorld(&tex)));
        }
    }

    #[test]
    fn missing_commands_fail_before_device_creation() {
        assert!(Dispatch::load(CallingConvention::C, |_| std::ptr::null_mut()).is_none());
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn nested_calls_restore_the_outer_table_and_abi() {
        let a = Rc::new(
            Dispatch::load(CallingConvention::C, |name| {
                if name == c"vkDeviceWaitIdle" {
                    first as *mut c_void
                } else {
                    other as *mut c_void
                }
            })
            .unwrap(),
        );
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
