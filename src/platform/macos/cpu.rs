use super::*;
pub(in crate::platform) struct Gpu<'a, const N: usize> {
    window: &'a Connection,
    #[cfg(feature = "soft")]
    state: crate::SoftState,
}
impl<'a, const N: usize> Gpu<'a, N> {
    pub fn open(window: &'a Connection) -> DrawResult<Self> {
        Ok(Self {
            window,
            #[cfg(feature = "soft")]
            state: crate::SoftState::new(),
        })
    }
    pub fn renderer(&self) -> &CStr {
        c"soft"
    }
    #[cfg(feature = "blend")]
    pub fn advanced_blend(&self) -> bool {
        false
    }
    pub fn render(
        &mut self,
        frame: &crate::Composition<'_, N>,
        #[cfg(feature = "vulkan-damage")] _damage: Option<&[super::super::DamageRect]>,
    ) -> DrawResult {
        let [w, h] = self.window.size().map(|n| n as u32);
        self.window.paint([w, h], |pixels| {
            #[cfg(feature = "soft")]
            let mut surface =
                crate::SurfaceMut::new_with_state(&mut self.state, pixels, w, h, w as usize * 4)?;
            #[cfg(not(feature = "soft"))]
            let mut surface = crate::SurfaceMut::new(pixels, w, h, w as usize * 4)?;
            surface.draw_composition(frame)
        })
    }
}

#[cfg(all(feature = "soft", feature = "textures"))]
impl<const N: usize> Gpu<'_, N> {
    pub fn create_texture(&mut self, image: &crate::Image) -> DrawResult<crate::Texture> {
        self.state.create_texture(image)
    }
    pub fn update_texture(&mut self, t: crate::Texture, image: &crate::Image) -> DrawResult {
        self.state.update_texture(t, image)
    }
    pub fn destroy_texture(&mut self, t: crate::Texture) -> DrawResult {
        self.state.destroy_texture(t)
    }
    #[cfg(feature = "font-atlas")]
    pub fn create_provider_texture(
        &mut self,
        a: crate::FontAtlas<'_>,
    ) -> DrawResult<crate::Texture> {
        self.state.create_provider_texture(a)
    }
    #[cfg(feature = "font-atlas")]
    pub fn update_provider_texture(
        &mut self,
        t: crate::Texture,
        a: crate::FontAtlas<'_>,
    ) -> DrawResult {
        self.state.update_provider_texture(t, a)
    }
    #[cfg(feature = "vector-font")]
    pub fn create_font_texture(&mut self, f: &crate::FontCoverage) -> DrawResult<crate::Texture> {
        self.state.install_texture(
            0,
            0,
            f.width(),
            f.height(),
            crate::soft::SoftTextureKind::Coverage,
            crate::try_vec_from_slice(f.pixels())?,
        )
    }
    #[cfg(feature = "vector-font")]
    pub fn create_dynamic_font_texture(
        &mut self,
        f: &crate::DynamicFont,
    ) -> DrawResult<crate::Texture> {
        self.state.install_texture(
            f.font_id(),
            f.atlas_revision(),
            f.atlas_width(),
            f.atlas_height(),
            crate::soft::SoftTextureKind::Coverage,
            crate::try_vec_from_slice(f.atlas_pixels())?,
        )
    }
    #[cfg(feature = "vector-font")]
    pub fn update_dynamic_font_texture(
        &mut self,
        t: crate::Texture,
        f: &crate::DynamicFont,
    ) -> DrawResult {
        let i = self.state.texture_index(t)?;
        let slot = &mut self.state.textures[i];
        if slot.kind != crate::soft::SoftTextureKind::Coverage
            || slot.image_id != f.font_id()
            || slot.width != f.atlas_width()
            || slot.height != f.atlas_height()
        {
            return Err(Error::InvalidFont);
        }
        match f.atlas_upload_since(slot.revision) {
            crate::vector_font::AtlasUpload::Unchanged => return Ok(()),
            crate::vector_font::AtlasUpload::Full => slot.pixels.copy_from_slice(f.atlas_pixels()),
            crate::vector_font::AtlasUpload::Rect(x, y, w, h) => {
                for row in y..y + h {
                    let start = row as usize * slot.width as usize + x as usize;
                    let range = start..start + w as usize;
                    slot.pixels[range.clone()].copy_from_slice(&f.atlas_pixels()[range]);
                }
            }
        }
        slot.revision = f.atlas_revision();
        Ok(())
    }
    #[cfg(feature = "external-image")]
    pub fn create_external_texture<R: FnOnce()>(
        &mut self,
        lease: &crate::ImageLease<'_, R>,
    ) -> DrawResult<crate::Texture> {
        let src = lease.image();
        let mut bytes = crate::try_vec_filled(
            crate::checked_rgba_bytes(src.width(), src.height()).ok_or(Error::CapacityOverflow)?,
            0u8,
        )?;
        copy_external(src, &mut bytes);
        self.state.install_texture(
            0,
            0,
            src.width(),
            src.height(),
            crate::soft::SoftTextureKind::Image,
            bytes,
        )
    }
    #[cfg(feature = "external-image")]
    pub fn update_external_texture<R: FnOnce()>(
        &mut self,
        t: crate::Texture,
        lease: &crate::ImageLease<'_, R>,
    ) -> DrawResult {
        let i = self.state.texture_index(t)?;
        let slot = &mut self.state.textures[i];
        let src = lease.image();
        if slot.image_id != 0
            || slot.kind != crate::soft::SoftTextureKind::Image
            || slot.width != src.width()
            || slot.height != src.height()
        {
            return Err(Error::InvalidImage);
        }
        copy_external(src, &mut slot.pixels);
        Ok(())
    }
}
#[cfg(all(feature = "soft", feature = "external-image"))]
fn copy_external(src: crate::ExternalImage<'_>, out: &mut [u8]) {
    for (y, row) in out.chunks_exact_mut(src.width() as usize * 4).enumerate() {
        row.copy_from_slice(src.row(y as u32).unwrap());
        if src.format().swap_rb() {
            for pixel in row.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2)
            }
        }
    }
}

#[cfg(all(not(feature = "soft"), feature = "textures"))]
impl<const N: usize> Gpu<'_, N> {
    pub fn create_texture(&mut self, _image: &crate::Image) -> DrawResult<crate::Texture> {
        Err(Error::UnsupportedLayer)
    }
    pub fn update_texture(&mut self, _t: crate::Texture, _image: &crate::Image) -> DrawResult {
        Err(Error::UnsupportedLayer)
    }
    pub fn destroy_texture(&mut self, _t: crate::Texture) -> DrawResult {
        Err(Error::UnsupportedLayer)
    }
    #[cfg(feature = "font-atlas")]
    pub fn create_provider_texture(
        &mut self,
        _a: crate::FontAtlas<'_>,
    ) -> DrawResult<crate::Texture> {
        Err(Error::UnsupportedLayer)
    }
    #[cfg(feature = "font-atlas")]
    pub fn update_provider_texture(
        &mut self,
        _t: crate::Texture,
        _a: crate::FontAtlas<'_>,
    ) -> DrawResult {
        Err(Error::UnsupportedLayer)
    }
    #[cfg(feature = "vector-font")]
    pub fn create_font_texture(&mut self, _f: &crate::FontCoverage) -> DrawResult<crate::Texture> {
        Err(Error::UnsupportedLayer)
    }
    #[cfg(feature = "vector-font")]
    pub fn create_dynamic_font_texture(
        &mut self,
        _f: &crate::DynamicFont,
    ) -> DrawResult<crate::Texture> {
        Err(Error::UnsupportedLayer)
    }
    #[cfg(feature = "vector-font")]
    pub fn update_dynamic_font_texture(
        &mut self,
        _t: crate::Texture,
        _f: &crate::DynamicFont,
    ) -> DrawResult {
        Err(Error::UnsupportedLayer)
    }
    #[cfg(feature = "external-image")]
    pub fn create_external_texture<R: FnOnce()>(
        &mut self,
        _lease: &crate::ImageLease<'_, R>,
    ) -> DrawResult<crate::Texture> {
        Err(Error::UnsupportedLayer)
    }
    #[cfg(feature = "external-image")]
    pub fn update_external_texture<R: FnOnce()>(
        &mut self,
        _t: crate::Texture,
        _lease: &crate::ImageLease<'_, R>,
    ) -> DrawResult {
        Err(Error::UnsupportedLayer)
    }
}
