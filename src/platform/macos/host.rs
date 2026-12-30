use super::*;
use std::{cell::Cell, ffi::c_void};

/// A host-owned CAMetalLayer. The host drives its event loop and supplies
/// the layer's backing size and scale before each present.
pub struct MetalTarget {
    layer: Owned,
    pub(super) size: Cell<[i32; 2]>,
    pub(super) scale: Cell<f64>,
}

impl MetalTarget {
    /// Retain a layer for use with the default Metal device. The resolver is
    /// only used by portable hosts. Native builds link directly.
    ///
    /// # Safety
    /// Call on the main thread with a live CAMetalLayer reserved exclusively
    /// for this target. The resolver must return the named C entry points
    /// from the Objective-C runtime and Metal with process lifetime. AppKit
    /// and QuartzCore must be loaded. Keep the layer attached until drop.
    pub unsafe fn new(
        layer: *mut c_void,
        resolve: impl FnMut(&CStr) -> *mut c_void,
    ) -> DrawResult<Self> {
        if layer.is_null() {
            return Err(Error::InvalidWindow);
        }
        #[cfg(not(target_os = "macos"))]
        // SAFETY: The caller guarantees the process-lifetime symbol table.
        unsafe {
            dispatch::load(resolve)?;
        }
        #[cfg(target_os = "macos")]
        let _ = resolve;
        let _pool = Pool::new();
        if send!(get(c"NSThread"),c"isMainThread";ObjBool) == NO {
            return Err(Error::InvalidWindow);
        }
        let layer = Owned::new(send!(Id(layer),c"retain";Id))?;
        Ok(Self {
            layer,
            size: Cell::new([0; 2]),
            scale: Cell::new(1.),
        })
    }
}

/// Metal renderer borrowing a host layer on the main thread.
pub struct MetalRenderer<'a, const N: usize = 3> {
    gpu: metal::Gpu<'a, N>,
    target: &'a MetalTarget,
    failed: bool,
}
impl<'a, const N: usize> MetalRenderer<'a, N> {
    /// Set up the layer and its draw pipelines. Request synchronization
    /// when the display should pace the frame loop.
    pub fn open(target: &'a mut MetalTarget, synchronized: bool) -> DrawResult<Self> {
        let layer = Owned::new(send!(target.layer.0,c"retain";Id))?;
        let gpu = metal::Gpu::create(metal::Target::Host(target), layer, synchronized)?;
        Ok(Self {
            gpu,
            target,
            failed: false,
        })
    }
    /// Await outstanding frames and report asynchronous command errors.
    pub fn finish(&mut self) -> DrawResult {
        self.gpu.finish()
    }
    /// Name of the active backend.
    pub fn name(&self) -> &CStr {
        self.gpu.renderer()
    }
    /// Present in backing pixels at the host's current scale.
    pub fn present(
        &mut self,
        size: [i32; 2],
        scale: f64,
        frame: &crate::Composition<'_, N>,
    ) -> DrawResult {
        if self.failed {
            return Err(Error::Presentation);
        }
        if !scale.is_finite() || scale <= 0. || size.iter().any(|&d| d <= 0) {
            return Err(Error::InvalidWindow);
        }
        #[cfg(feature = "blend")]
        super::super::shared::validate_blend_layers(frame, false)?;
        self.target.size.set(size);
        self.target.scale.set(scale);
        let result = self.gpu.render(
            frame,
            #[cfg(feature = "vulkan-damage")]
            None,
        );
        self.failed = result.is_err();
        result
    }

    #[cfg(feature = "textures")]
    fn texture_op<T>(
        &mut self,
        op: impl FnOnce(&mut metal::Gpu<'_, N>) -> DrawResult<T>,
    ) -> DrawResult<T> {
        if self.failed {
            return Err(Error::Presentation);
        }
        op(&mut self.gpu)
    }
    #[cfg(feature = "textures")]
    crate::platform::shared::texture_methods!();
}
