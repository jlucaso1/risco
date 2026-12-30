#[cfg(any(
    not(target_os = "macos"),
    feature = "metal",
    feature = "vulkan-host",
    feature = "metal-host"
))]
#[derive(Clone, Copy, Default, PartialEq)]
pub(crate) enum Attachments {
    #[default]
    ColorDepth,
    #[cfg(any(feature = "vulkan-host", feature = "metal-host"))]
    Color,
}

#[cfg(any(
    not(target_os = "macos"),
    feature = "metal",
    feature = "vulkan-host",
    feature = "metal-host"
))]
impl Attachments {
    pub(crate) fn depth(self) -> bool {
        self == Self::ColorDepth
    }
}

#[cfg(any(feature = "metal-host", feature = "vulkan-host"))]
pub(super) fn flat(layer: &crate::Layer<'_>) -> bool {
    match layer {
        crate::Layer::Empty | crate::Layer::Flat(_) => true,
        #[cfg(feature = "textures")]
        crate::Layer::TexturedFlat(_) => true,
        _ => false,
    }
}

#[cfg(all(test, any(feature = "metal-host", feature = "vulkan-host")))]
mod flat_tests {
    use super::flat;
    #[test]
    fn flat_target_excludes_every_depth_test() {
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
}

/// One damaged rectangle of a presented frame, in buffer
/// pixels with the first row at the top, like the frame itself.
/// `DamageRect::new` only stores the values. The present calls
/// clamp the rectangle to the frame, so a rectangle may extend
/// past an edge, and a zero width or height damages nothing.
/// Exists with the `soft-present` feature for the CPU presents
/// and with the `vulkan-damage` feature for the Vulkan present.
#[cfg(any(feature = "soft-present", feature = "vulkan-damage"))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DamageRect {
    /// Left column.
    pub x: u32,
    /// Top row.
    pub y: u32,
    /// Columns per row.
    pub width: u32,
    /// Rows.
    pub height: u32,
}

#[cfg(any(feature = "soft-present", feature = "vulkan-damage"))]
impl DamageRect {
    /// Store a damage rectangle with its top-left corner at
    /// (`x`, `y`) and the given size in buffer pixels.
    pub const fn new(x: u32, y: u32, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// This rectangle intersected with a `width` by `height`
    /// frame, or `None` when nothing of it lies inside. The far
    /// edges saturate instead of wrapping, so a rectangle that
    /// starts inside the frame and extends past it clamps to
    /// the edge it crosses.
    #[cfg(any(not(target_os = "macos"), feature = "vulkan-host", test))]
    pub(crate) fn clamped(self, width: u32, height: u32) -> Option<Self> {
        let right = self.x.saturating_add(self.width).min(width);
        let bottom = self.y.saturating_add(self.height).min(height);
        if self.x >= right || self.y >= bottom {
            return None;
        }
        Some(Self {
            x: self.x,
            y: self.y,
            width: right - self.x,
            height: bottom - self.y,
        })
    }
}

/// Which regions of a presented frame changed since the
/// previous successfully presented frame at the same size.
/// Pass one to the `*_with_damage` present calls. The default,
/// [`Damage::Full`], is what the plain present calls already
/// do, so naming damage is opt-in per frame and a caller that
/// never names it presents exactly as before. Exists with the
/// `soft-present` feature for the CPU presents and with the
/// `vulkan-damage` feature for the Vulkan present.
#[cfg(any(feature = "soft-present", feature = "vulkan-damage"))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Damage<'a> {
    /// The whole frame changed, or there is no previous frame
    /// to differ from.
    #[default]
    Full,
    /// Only these rectangles changed. Outside them the frame is
    /// pixel-identical to the previous presented frame.
    /// Rectangles may overlap, may extend past the frame edges
    /// and are clamped before use. An empty slice names a frame
    /// that changed nothing. A backend that cannot encode empty
    /// damage widens it to the whole frame, which shows the same
    /// pixels and only costs the compositor the full update.
    Rects(&'a [DamageRect]),
}

/// Validate explicit views and instance transforms for layers that
/// would draw. The renderer calls this before clearing, so a bad
/// transform fails before any layer is submitted.
#[cfg(feature = "mesh3d")]
pub(super) fn validate_mesh_layers<const N: usize>(
    scene: &crate::Composition<'_, N>,
) -> crate::DrawResult {
    for layer in &scene.layers {
        if let Some((view, nonempty)) = (*layer).explicit_view()
            && nonempty
        {
            view.validate().map_err(|_| crate::Error::InvalidCamera)?;
        }
        match layer {
            crate::Layer::IndexedWorld(mesh, instances, view)
                if !instances.is_empty() && !mesh.indices().is_empty() =>
            {
                if let Some(view) = view {
                    view.validate().map_err(|_| crate::Error::InvalidCamera)?;
                }
                for instance in *instances {
                    instance.validate()?;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// Reject a non-source-over batch before Vulkan submission when
/// the device cannot blend it. Fixed-function blending cannot
/// express these modes over a translucent backdrop, so without
/// the `blend-gpu` feature and a device offering coherent
/// advanced blending a blended batch is a caller error here
/// instead of a silent source-over draw. Every submission route
/// calls this: `Renderer::present` (and through it the
/// external renderer) and the callback loop behind `run`,
/// which submits through the GPU directly.
#[cfg(feature = "blend")]
pub(super) fn validate_blend_layers<const N: usize>(
    frame: &crate::Composition<'_, N>,
    supported: bool,
) -> crate::DrawResult {
    if supported {
        return Ok(());
    }
    for layer in &frame.layers {
        if let Some(batch) = (*layer).batch()
            && !batch.blend_mode().is_source_over()
            && !batch.vertices().is_empty()
        {
            return Err(crate::Error::UnsupportedBlend);
        }
    }
    Ok(())
}

#[cfg(any(
    feature = "metal-host",
    all(feature = "vulkan-host", feature = "textures")
))]
pub(super) fn device_op<G, T>(
    gpu: &mut Option<G>,
    op: impl FnOnce(&mut G) -> crate::DrawResult<T>,
) -> crate::DrawResult<T> {
    use crate::Error;
    let result = op(gpu.as_mut().ok_or(Error::Presentation)?);
    if matches!(result, Err(Error::DeviceLost | Error::SurfaceLost)) {
        *gpu = None;
    }
    result
}

#[cfg(all(
    feature = "textures",
    any(feature = "vulkan-host", feature = "metal-host")
))]
macro_rules! texture_methods {
    () => {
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
        pub fn create_font_texture(
            &mut self,
            font: &crate::VectorFont,
        ) -> DrawResult<crate::Texture> {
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
        pub fn update_texture(
            &mut self,
            texture: crate::Texture,
            image: &crate::Image,
        ) -> DrawResult {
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
    };
}
#[cfg(all(
    feature = "textures",
    any(feature = "vulkan-host", feature = "metal-host")
))]
pub(super) use texture_methods;

#[cfg(all(test, feature = "metal-host"))]
#[test]
fn lost_devices_reject_later_operations_without_calling_the_driver() {
    use crate::Error;
    for loss in [Error::DeviceLost, Error::SurfaceLost] {
        let mut gpu = Some(());
        let retry = Error::DrawableUnavailable;
        assert_eq!(device_op(&mut gpu, |_| Err::<(), _>(retry)), Err(retry));
        assert_eq!(device_op(&mut gpu, |_| Err::<(), _>(loss)), Err(loss));
        assert_eq!(
            device_op::<_, ()>(&mut gpu, |_| unreachable!()),
            Err(Error::Presentation)
        );
    }
}
