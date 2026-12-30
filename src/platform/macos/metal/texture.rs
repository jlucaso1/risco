use super::*;
use crate::{Image, ImageRect, Texture, texture::UploadPlan};

#[repr(C)]
struct Region {
    origin: [usize; 3],
    size: [usize; 3],
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum Source {
    Image(u64),
    #[cfg(feature = "vector-font")]
    Font,
    #[cfg(feature = "vector-font")]
    Dynamic(u64),
    #[cfg(feature = "font-atlas")]
    Atlas,
    #[cfg(feature = "external-image")]
    External,
}
impl Source {
    fn unchanged(self, old: u64, new: u64) -> bool {
        match self {
            Self::Image(_) => old == new && old != u64::MAX,
            #[cfg(feature = "vector-font")]
            Self::Dynamic(_) => old == new && old != u64::MAX,
            #[cfg(feature = "vector-font")]
            Self::Font => false,
            #[cfg(feature = "font-atlas")]
            Self::Atlas => false,
            #[cfg(feature = "external-image")]
            Self::External => false,
        }
    }
}
struct Pixels<'a> {
    source: Source,
    revision: u64,
    width: u32,
    height: u32,
    bytes: &'a [u8],
    stride: usize,
    format: usize,
}
impl<'a> Pixels<'a> {
    fn image(image: &'a Image) -> Self {
        Self {
            source: Source::Image(image.id),
            revision: image.revision,
            width: image.width(),
            height: image.height(),
            bytes: image.pixels(),
            stride: image.width() as usize * 4,
            format: 70,
        }
    }
    #[cfg(feature = "external-image")]
    fn external(image: crate::ExternalImage<'a>) -> Self {
        Self {
            source: Source::External,
            revision: 0,
            width: image.width(),
            height: image.height(),
            bytes: image.pixels(),
            stride: image.stride_bytes(),
            format: if image.format().swap_rb() { BGRA8 } else { 70 },
        }
    }
    #[cfg(any(feature = "font-atlas", feature = "vector-font"))]
    fn coverage(source: Source, width: u32, height: u32, bytes: &'a [u8], revision: u64) -> Self {
        Self {
            source,
            revision,
            width,
            height,
            bytes,
            stride: width as usize,
            format: 10,
        }
    }
    #[cfg(feature = "vector-font")]
    fn dynamic(font: &'a crate::DynamicFont) -> Self {
        Self::coverage(
            Source::Dynamic(font.font_id()),
            font.atlas_width(),
            font.atlas_height(),
            font.atlas_pixels(),
            font.atlas_revision(),
        )
    }
    #[cfg(feature = "font-atlas")]
    fn atlas(atlas: crate::FontAtlas<'a>) -> DrawResult<Self> {
        atlas.validate()?;
        Ok(Self::coverage(
            Source::Atlas,
            atlas.width,
            atlas.height,
            atlas.pixels,
            atlas.revision,
        ))
    }
    fn write(&self, texture: Id, rect: ImageRect) {
        let texel = if self.format == 10 { 1 } else { 4 };
        let x = rect.x as usize;
        let y = rect.y as usize;
        let width = rect.width as usize;
        let height = rect.height as usize;
        let offset = y * self.stride + x * texel;
        // External rows may have odd padding. Metal needs whole texels in
        // bytesPerRow, so submit individual rows without a repacking buffer.
        let rows = if self.stride.is_multiple_of(texel) {
            height
        } else {
            1
        };
        for line in (0..height).step_by(rows) {
            let bytes = &self.bytes[offset + line * self.stride..];
            let pitch = if rows == 1 {
                width * texel
            } else {
                self.stride
            };
            let region = Region {
                origin: [x, y + line, 0],
                size: [width, rows, 1],
            };
            send!(texture,c"replaceRegion:mipmapLevel:withBytes:bytesPerRow:",Region=>region,usize=>0,*const u8=>bytes.as_ptr(),usize=>pitch);
        }
    }

    fn upload(&self, device: Id) -> DrawResult<Resource> {
        let _pool = Pool::new();
        let w = self.width as usize;
        let h = self.height as usize;
        let row = w
            .checked_mul(if self.format == 10 { 1 } else { 4 })
            .ok_or(Error::CapacityOverflow)?;
        // Baseline Mac GPU family limit for macOS 12.
        if w > 16384 || h > 16384 {
            return Err(Error::InvalidImage);
        }
        if w == 0
            || h == 0
            || row > self.stride
            || (h - 1)
                .checked_mul(self.stride)
                .and_then(|n| n.checked_add(row))
                .is_none_or(|n| n > self.bytes.len())
        {
            return Err(Error::InvalidImage);
        }
        // The descriptor chooses a CPU-accessible default (shared on
        // Apple silicon, managed on discrete Macs). Never replace bytes
        // in a texture that an earlier command buffer can still sample.
        let desc = send!(get(c"MTLTextureDescriptor"),c"texture2DDescriptorWithPixelFormat:width:height:mipmapped:",usize=>self.format,usize=>w,usize=>h,ObjBool=>NO;Id);
        send!(desc,c"setUsage:",usize=>1);
        let tex = Owned::new(send!(device,c"newTextureWithDescriptor:",Id=>desc;Id))?;
        self.write(tex.0, ImageRect::new(0, 0, self.width, self.height));
        Ok(Resource {
            source: self.source,
            revision: self.revision,
            tex,
            coverage: u32::from(self.format == 10),
            size: [self.width, self.height],
        })
    }
}
struct Resource {
    source: Source,
    revision: u64,
    tex: Owned,
    coverage: u32,
    size: [u32; 2],
}
struct Entry {
    generation: u32,
    resource: Option<Resource>,
}
pub(super) struct Store {
    session: u64,
    entries: Vec<Entry>,
}
impl Store {
    pub(super) fn new() -> DrawResult<Self> {
        Ok(Self {
            session: crate::texture::next_id()?,
            entries: Vec::new(),
        })
    }
    fn index(&self, texture: Texture) -> DrawResult<usize> {
        let i = texture.slot as usize;
        if texture.session != self.session
            || !self.entries.get(i).is_some_and(|slot| {
                slot.resource.is_some() && slot.generation == texture.generation
            })
        {
            return Err(Error::InvalidTexture);
        }
        Ok(i)
    }
    pub(super) fn get(&self, texture: Texture) -> DrawResult<(Id, u32)> {
        let item = self.entries[self.index(texture)?]
            .resource
            .as_ref()
            .unwrap();
        Ok((item.tex.0, item.coverage))
    }
}
impl<const N: usize> Gpu<'_, N> {
    fn install(&mut self, pixels: Pixels<'_>) -> DrawResult<Texture> {
        let slots = &mut self.textures.entries;
        let index = slots
            .iter()
            .position(|slot| slot.resource.is_none() && slot.generation < u32::MAX)
            .unwrap_or(slots.len());
        let slot = u32::try_from(index).map_err(|_| Error::CapacityOverflow)?;
        let resource = Some(pixels.upload(self.device.0)?);
        if index == slots.len() {
            slots.try_reserve(1).map_err(|_| Error::OutOfMemory)?;
            slots.push(Entry {
                generation: 1,
                resource,
            });
        } else {
            slots[index].generation += 1;
            slots[index].resource = resource;
        }
        Ok(Texture::new(
            self.textures.session,
            slot,
            slots[index].generation,
        ))
    }
    fn replace(
        &mut self,
        texture: Texture,
        pixels: Pixels<'_>,
        plan: impl FnOnce(u64) -> UploadPlan,
    ) -> DrawResult {
        let index = self.textures.index(texture)?;
        let slot = self.textures.entries[index].resource.as_mut().unwrap();
        if slot.source != pixels.source || slot.size != [pixels.width, pixels.height] {
            return Err(match pixels.source {
                #[cfg(feature = "vector-font")]
                Source::Dynamic(_) => Error::InvalidFont,
                #[cfg(feature = "font-atlas")]
                Source::Atlas => Error::InvalidFont,
                _ => Error::InvalidImage,
            });
        }
        if slot.source.unchanged(slot.revision, pixels.revision) {
            return Ok(());
        }
        let rect = match plan(slot.revision) {
            UploadPlan::Unchanged => return Ok(()),
            UploadPlan::Full => ImageRect::new(0, 0, pixels.width, pixels.height),
            UploadPlan::Partial(rect) => rect,
        };
        // A partial write needs the previous texels. Wait only when the
        // allocation is reused. A complete replacement may proceed while
        // earlier submissions retain the old immutable texture.
        let partial = rect.width != pixels.width || rect.height != pixels.height;
        let ready = self.slots.iter().all(|s| {
            s.pending
                .as_ref()
                .is_none_or(|cmd| send!(cmd.0,c"status";usize) == 4)
        });
        if (ready || partial) && send!(slot.tex.0,c"pixelFormat";usize) == pixels.format {
            if !ready {
                for submission in &mut self.slots {
                    submission.retire()?;
                }
            }
            pixels.write(slot.tex.0, rect);
            slot.revision = pixels.revision;
        } else {
            *slot = pixels.upload(self.device.0)?;
        }
        Ok(())
    }
    pub fn destroy_texture(&mut self, texture: Texture) -> DrawResult {
        let i = self.textures.index(texture)?;
        self.textures.entries[i].resource = None;
        Ok(())
    }
    pub fn create_texture(&mut self, image: &Image) -> DrawResult<Texture> {
        self.install(Pixels::image(image))
    }
    pub fn update_texture(&mut self, texture: Texture, image: &Image) -> DrawResult {
        self.replace(texture, Pixels::image(image), |rev| image.upload_plan(rev))
    }
    #[cfg(feature = "external-image")]
    pub fn create_external_texture<R: FnOnce()>(
        &mut self,
        lease: &crate::ImageLease<'_, R>,
    ) -> DrawResult<Texture> {
        self.install(Pixels::external(lease.image()))
    }
    #[cfg(feature = "external-image")]
    pub fn update_external_texture<R: FnOnce()>(
        &mut self,
        t: Texture,
        lease: &crate::ImageLease<'_, R>,
    ) -> DrawResult {
        self.replace(t, Pixels::external(lease.image()), |_| UploadPlan::Full)
    }
    #[cfg(feature = "vector-font")]
    pub fn create_font_texture(&mut self, font: &crate::FontCoverage) -> DrawResult<Texture> {
        self.install(Pixels::coverage(
            Source::Font,
            font.width(),
            font.height(),
            font.pixels(),
            0,
        ))
    }
    #[cfg(feature = "vector-font")]
    pub fn create_dynamic_font_texture(
        &mut self,
        font: &crate::DynamicFont,
    ) -> DrawResult<Texture> {
        self.install(Pixels::dynamic(font))
    }
    #[cfg(feature = "vector-font")]
    pub fn update_dynamic_font_texture(
        &mut self,
        t: Texture,
        font: &crate::DynamicFont,
    ) -> DrawResult {
        self.replace(t, Pixels::dynamic(font), |rev| {
            match font.atlas_upload_since(rev) {
                crate::vector_font::AtlasUpload::Full => UploadPlan::Full,
                crate::vector_font::AtlasUpload::Unchanged => UploadPlan::Unchanged,
                crate::vector_font::AtlasUpload::Rect(x, y, w, h) => {
                    UploadPlan::Partial(ImageRect::new(x, y, w, h))
                }
            }
        })
    }
    #[cfg(feature = "font-atlas")]
    pub fn create_provider_texture(&mut self, atlas: crate::FontAtlas<'_>) -> DrawResult<Texture> {
        self.install(Pixels::atlas(atlas)?)
    }
    #[cfg(feature = "font-atlas")]
    pub fn update_provider_texture(
        &mut self,
        t: Texture,
        atlas: crate::FontAtlas<'_>,
    ) -> DrawResult {
        self.replace(t, Pixels::atlas(atlas)?, |_| UploadPlan::Full)
    }
}

#[cfg(all(test, feature = "vector-font"))]
#[test]
fn cached_font_revision_needs_no_texture_upload() {
    assert!(Source::Dynamic(7).unchanged(12, 12));
    assert!(!Source::Dynamic(7).unchanged(12, 13));
    #[cfg(feature = "external-image")]
    assert!(!Source::External.unchanged(0, 0));
}
