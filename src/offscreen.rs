#[cfg(all(not(feature = "std"), not(test)))]
use crate::float::Float as _;
use crate::{
    Batch, Color, Composition, DrawResult, Error, Layer, Vertex, checked_rgba_bytes, color01,
    premultiplied_bytes, reserve_exact, straight_bytes, try_vec_filled,
};
use alloc::vec::Vec;

#[cfg(feature = "mask")]
mod mask;
#[cfg(feature = "mask")]
pub use mask::AlphaMask;
#[cfg(feature = "pixel")]
mod pixel;
#[cfg(feature = "pixel")]
pub use pixel::{
    Bgra8, Bgra8Straight, DrawState, Pixel, Rgba8, Rgba8Straight, Rgba16, Rgba32F, Surface,
};

/// Reusable drawing state behind the CPU surfaces: the depth
/// buffer, any retained plan streams, the strip-job scratch plans
/// and the worker pool. [`Offscreen`] owns one together with its
/// pixel buffer. Borrowed surfaces from [`SurfaceMut::new_with_state`]
/// borrow one instead, so a caller whose pixel memory changes
/// every frame, such as a window presentation buffer, keeps one
/// state across frames instead of rebuilding depth, plans and
/// threads per frame. Creating a state allocates nothing. The
/// depth buffer and scratch capacities grow to the largest draw
/// and then persist, and steady drawing allocates nothing after
/// warmup.
#[cfg(feature = "soft")]
pub struct SoftState {
    depth: Vec<f32>,
    // CPU texture slots behind the handles this state issues.
    // One owned pixel copy per live slot, so a handle stays valid
    // after its source image drops, as a GPU slot does. Empty and
    // session zero until the first create, so a state that never
    // draws textured pays two words.
    #[cfg(feature = "textures")]
    pub(crate) textures: Vec<crate::soft::SoftTexture>,
    #[cfg(feature = "textures")]
    texture_session: u64,
    cache: core::cell::UnsafeCell<Vec<crate::soft::PlanCache>>,
    #[cfg(any(feature = "std", feature = "soft-executor"))]
    scratch: core::cell::UnsafeCell<crate::soft::ScratchPlans>,
    #[cfg(any(feature = "std", feature = "soft-executor"))]
    pool: Option<crate::soft::StripPool>,
}

#[cfg(feature = "soft")]
impl SoftState {
    /// An empty state with no depth buffer, no retained streams
    /// and no worker pool. Allocates nothing.
    pub fn new() -> Self {
        Self {
            depth: Vec::new(),
            #[cfg(feature = "textures")]
            textures: Vec::new(),
            #[cfg(feature = "textures")]
            texture_session: 0,
            cache: core::cell::UnsafeCell::new(Vec::new()),
            #[cfg(any(feature = "std", feature = "soft-executor"))]
            scratch: core::cell::UnsafeCell::new(crate::soft::ScratchPlans {
                world_segments: Vec::new(),
                world_total: 0,
                world_segment_count: 0,
                flat: Vec::new(),
                world_bands: Vec::new(),
                world_band_entries: Vec::new(),
                band_cursors: Vec::new(),
                batch_steps: Vec::new(),
                sim_depth: Vec::new(),
            }),
            #[cfg(any(feature = "std", feature = "soft-executor"))]
            pool: None,
        }
    }

    /// Set how many row strips draws through borrowed surfaces
    /// split across, counting the calling thread. The clamping,
    /// spawn and allocation rules match [`Offscreen::set_threads`].
    #[cfg(feature = "std")]
    pub fn set_threads(&mut self, threads: usize) {
        if threads <= 1 {
            self.pool = None;
        } else if self.pool.as_ref().is_none_or(|pool| {
            pool.std_threads() != Some(threads.min(crate::soft::pool::MAX_THREADS))
        }) {
            self.pool = Some(crate::soft::StripPool::std(threads));
        }
    }

    /// Draw through a caller-supplied executor instead of the
    /// `std` worker pool. Requires the `soft-executor` feature,
    /// which implies `soft`. The executor participant count is
    /// read once here and clamped to 64; a count of 0 or 1
    /// installs nothing, drops any pool and keeps draws
    /// single-threaded. Installing replaces any pool or
    /// executor already present, and steady draws on the
    /// installed executor allocate nothing. Output bytes match
    /// the single-thread path and every other participant
    /// count. See [`crate::SoftExecutor`] for the contract.
    #[cfg(feature = "soft-executor")]
    pub fn set_executor<E: crate::SoftExecutor + 'static>(&mut self, executor: E) {
        self.pool = crate::soft::StripPool::executor(executor);
    }

    /// Strip count draws through borrowed surfaces split across,
    /// counting the calling thread. Always at least 1.
    #[cfg(any(feature = "std", feature = "soft-executor"))]
    pub fn threads(&self) -> usize {
        self.pool.as_ref().map_or(1, |pool| pool.threads())
    }

    /// Copy an image into a new CPU texture slot owned by this
    /// state and return its handle. The slot keeps its own pixel
    /// copy, so the handle stays valid after the image drops,
    /// until [`SoftState::destroy_texture`] or until this state
    /// drops. A handle from another state or renderer drawn
    /// through a surface borrowing this state returns
    /// [`Error::InvalidTexture`]. Requires the `soft` and
    /// `textures` features. Creation allocates the pixel copy
    /// once; steady draws allocate nothing.
    #[cfg(feature = "textures")]
    pub fn create_texture(&mut self, image: &crate::Image) -> DrawResult<crate::Texture> {
        let pixels = crate::try_vec_from_slice(image.pixels())?;
        self.install_texture(
            image.id,
            image.revision,
            image.width(),
            image.height(),
            crate::soft::SoftTextureKind::Image,
            pixels,
        )
    }

    /// Copy a vector font's coverage atlas into a new CPU texture
    /// slot. Sampling yields white RGB and glyph coverage in
    /// alpha, as the GPU font texture does, at one byte per texel.
    /// The slot has no image source, so
    /// [`SoftState::update_texture`] rejects it with
    /// [`Error::InvalidImage`]. Requires the `soft`, `textures`
    /// and `vector-font` features.
    #[cfg(all(
        feature = "textures",
        feature = "vector-font",
        any(target_os = "linux", target_os = "windows", target_os = "macos")
    ))]
    pub fn create_font_texture(&mut self, font: &crate::VectorFont) -> DrawResult<crate::Texture> {
        let coverage = font.coverage();
        let pixels = crate::try_vec_from_slice(coverage.pixels())?;
        self.install_texture(
            0,
            0,
            coverage.width(),
            coverage.height(),
            crate::soft::SoftTextureKind::Coverage,
            pixels,
        )
    }

    /// Copy a font provider coverage page into a new CPU texture
    /// slot at one byte per texel. Sampling yields white RGB and
    /// glyph coverage in alpha, as the GPU provider texture does,
    /// for any [`FontProvider`](crate::FontProvider) instead of
    /// only the built-in fonts. A malformed page, a zero side or a
    /// byte count that is not one per texel, fails with
    /// [`Error::InvalidFont`] and creates no slot. The slot has no
    /// image source, so [`SoftState::update_texture`] rejects it
    /// with [`Error::InvalidImage`]; refresh it with
    /// [`SoftState::update_provider_texture`]. Requires the
    /// `soft` and `font-atlas` features.
    #[cfg(feature = "font-atlas")]
    pub fn create_provider_texture(
        &mut self,
        atlas: crate::FontAtlas<'_>,
    ) -> DrawResult<crate::Texture> {
        atlas.validate()?;
        let pixels = crate::try_vec_from_slice(atlas.pixels)?;
        self.install_texture(
            0,
            atlas.revision,
            atlas.width,
            atlas.height,
            crate::soft::SoftTextureKind::Provider,
            pixels,
        )
    }

    /// Replace a provider page whole after shaping moved its
    /// revision. The caller compares the revision it last uploaded
    /// and calls only when it moved; every call copies the full
    /// page, one byte per texel. The texture must come from
    /// [`SoftState::create_provider_texture`] with the same page
    /// size, or the call fails with [`Error::InvalidTexture`] or
    /// [`Error::InvalidFont`] and the slot keeps its page. Destroy
    /// and recreate the texture to change the page size. Requires
    /// the `soft` and `font-atlas` features.
    #[cfg(feature = "font-atlas")]
    pub fn update_provider_texture(
        &mut self,
        texture: crate::Texture,
        atlas: crate::FontAtlas<'_>,
    ) -> DrawResult {
        atlas.validate()?;
        let index = self.texture_index(texture)?;
        let slot = &mut self.textures[index];
        match slot.kind {
            crate::soft::SoftTextureKind::Image => return Err(Error::InvalidTexture),
            #[cfg(any(feature = "vector-font", test))]
            crate::soft::SoftTextureKind::Coverage => return Err(Error::InvalidFont),
            crate::soft::SoftTextureKind::Provider => {
                if slot.width != atlas.width || slot.height != atlas.height {
                    return Err(Error::InvalidFont);
                }
            }
        }
        slot.pixels.copy_from_slice(atlas.pixels);
        slot.revision = atlas.revision;
        Ok(())
    }

    #[cfg(feature = "textures")]
    pub(crate) fn install_texture(
        &mut self,
        image_id: u64,
        revision: u64,
        width: u32,
        height: u32,
        kind: crate::soft::SoftTextureKind,
        pixels: Vec<u8>,
    ) -> DrawResult<crate::Texture> {
        if self.texture_session == 0 {
            self.texture_session = crate::texture::next_id()?;
        }
        let reuse = self
            .textures
            .iter()
            .position(|slot| !slot.alive && slot.generation != u32::MAX);
        let (index, generation) = match reuse {
            Some(index) => (index, self.textures[index].generation + 1),
            None => (self.textures.len(), 0),
        };
        // Build the handle before mutating the store, so a failed
        // conversion installs no unreachable slot.
        let texture = crate::Texture::new(
            self.texture_session,
            u32::try_from(index).map_err(|_| Error::CapacityOverflow)?,
            generation,
        );
        let slot = crate::soft::SoftTexture {
            generation,
            alive: true,
            image_id,
            revision,
            width,
            height,
            kind,
            pixels,
        };
        match reuse {
            Some(slot_index) => self.textures[slot_index] = slot,
            None => {
                self.textures
                    .try_reserve(1)
                    .map_err(|_| Error::OutOfMemory)?;
                self.textures.push(slot);
            }
        }
        Ok(texture)
    }

    /// Refresh a slot from its source image after the image
    /// changed. An unchanged revision copies nothing; edits the
    /// image history still covers copy only their bounding
    /// rectangle, and the whole image otherwise, mirroring the
    /// GPU upload plan. The image must be the one the slot was
    /// created from.
    #[cfg(feature = "textures")]
    pub fn update_texture(&mut self, texture: crate::Texture, image: &crate::Image) -> DrawResult {
        let index = self.texture_index(texture)?;
        let slot = &mut self.textures[index];
        if slot.kind != crate::soft::SoftTextureKind::Image || slot.image_id != image.id {
            return Err(Error::InvalidImage);
        }
        if slot.pixels.len() != image.pixels().len() {
            return Err(Error::InvalidImage);
        }
        match image.upload_plan(slot.revision) {
            crate::texture::UploadPlan::Unchanged => return Ok(()),
            crate::texture::UploadPlan::Partial(rect) => {
                let stride = image.width() as usize * 4;
                let row_bytes = rect.width as usize * 4;
                for row in 0..rect.height as usize {
                    let start = (rect.y as usize + row) * stride + rect.x as usize * 4;
                    slot.pixels[start..start + row_bytes]
                        .copy_from_slice(&image.pixels()[start..start + row_bytes]);
                }
            }
            crate::texture::UploadPlan::Full => slot.pixels.copy_from_slice(image.pixels()),
        }
        self.textures[index].revision = image.revision;
        Ok(())
    }

    /// Free one slot. Later textures may reuse the slot; old
    /// handles stay invalid through the generation counter.
    #[cfg(feature = "textures")]
    pub fn destroy_texture(&mut self, texture: crate::Texture) -> DrawResult {
        let index = self.texture_index(texture)?;
        let slot = &mut self.textures[index];
        slot.alive = false;
        slot.image_id = 0;
        slot.revision = 0;
        slot.pixels = Vec::new();
        Ok(())
    }

    #[cfg(feature = "textures")]
    pub(crate) fn texture_index(&self, texture: crate::Texture) -> DrawResult<usize> {
        crate::soft::resolve_texture(&self.textures, self.texture_session, texture)?;
        Ok(texture.slot as usize)
    }
}

#[cfg(feature = "soft")]
impl Default for SoftState {
    fn default() -> Self {
        Self::new()
    }
}

/// Byte layout and alpha form of one 8-bit pixel in CPU storage
/// and in packed frames handed to presentation.
///
/// Every variant carries sRGB-encoded bytes. Blending runs in
/// that encoded space, as it always has in Risco: the Vulkan
/// swapchain declares `SRGB_NONLINEAR` and textures are UNORM
/// with no decode stage, so encoded-space blending keeps CPU
/// and GPU results on the same values. Blending in linear
/// light was rejected for this surface. It would change every
/// translucent result (a half blend of black and white encodes
/// to 128 in gamma space and to about 188 in linear light) and
/// would add a decode and an encode per blended fragment,
/// while the encoded blend below adds nothing to the existing
/// premultiplied path. A caller that needs linear blending
/// has to decode the source and the destination to linear
/// light, blend there, and encode the result back to sRGB
/// bytes itself. Converting the input colors alone does not
/// produce a correctly encoded result, because the stored
/// bytes would still hold linear values in an sRGB format.
/// Risco provides no stage for that conversion.
///
/// The default, [`PixelFormat::Rgba8Premultiplied`], is the
/// layout `Offscreen` and `SurfaceMut` have always stored, so
/// existing callers and hashes are unchanged. The BGRA
/// variants match the native little-endian byte order of
/// Windows DIB sections and of the Wayland `argb8888`
/// shared-memory format, so a caller can draw straight into
/// such a buffer instead of converting a copy first. The
/// straight variants store color channels unscaled by alpha;
/// blending reads the straight destination, composites in
/// premultiplied space, and stores the straight result, so a
/// fully transparent source over a stored pixel leaves that
/// pixel's bytes unchanged and a fully opaque source lands
/// exactly.
///
/// Storage in any non-default variant takes the scalar
/// rasterizer path. The `soft` SIMD kernels, strip dispatch
/// and retained plan replay write premultiplied RGBA8 and
/// stay exclusive to the default variant, so callers that
/// never name a format pay nothing for this enum beyond its
/// size. Vertex and clear colors stay straight RGBA in every
/// variant; the format describes storage only.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub enum PixelFormat {
    /// Red, green, blue, alpha bytes with color channels
    /// already scaled by alpha. The historic storage layout.
    #[default]
    Rgba8Premultiplied,
    /// Blue, green, red, alpha bytes, premultiplied.
    Bgra8Premultiplied,
    /// Red, green, blue, alpha bytes with color channels not
    /// scaled by alpha.
    Rgba8Straight,
    /// Blue, green, red, alpha bytes, straight alpha.
    Bgra8Straight,
}

impl PixelFormat {
    /// Whether the red and blue byte positions are exchanged
    /// relative to [`Color`] order.
    pub const fn swap_rb(self) -> bool {
        matches!(self, Self::Bgra8Premultiplied | Self::Bgra8Straight)
    }

    /// Whether color channels are scaled by alpha, as in
    /// premultiplied storage, rather than stored straight.
    pub const fn premultiplied(self) -> bool {
        matches!(self, Self::Rgba8Premultiplied | Self::Bgra8Premultiplied)
    }

    #[inline]
    fn swapped(self, color: Color) -> Color {
        if self.swap_rb() {
            [color[2], color[1], color[0], color[3]]
        } else {
            color
        }
    }

    /// Stored bytes for one logical premultiplied RGBA pixel.
    #[inline]
    pub(crate) fn store_premultiplied(self, premult: Color) -> Color {
        let logical = if self.premultiplied() {
            premult
        } else {
            straight_bytes(premult)
        };
        self.swapped(logical)
    }

    /// Stored bytes for one logical premultiplied RGBA pixel
    /// held as floats in `[0, 1]`. Straight storage divides the
    /// float color by the float alpha before rounding: rounding
    /// the premultiplied color to bytes first would destroy it
    /// at low alpha, where one premultiplied step spans most of
    /// the straight range.
    #[cfg(any(feature = "blend", feature = "pixel"))]
    #[inline]
    pub(crate) fn store_premultiplied_float(self, premult: [f32; 4]) -> Color {
        let alpha = premult[3].clamp(0., 1.);
        if alpha <= 0. {
            return [0, 0, 0, 0];
        }
        let logical = if self.premultiplied() {
            premult.map(|c| (c.clamp(0., 1.) * 255. + 0.5) as u8)
        } else {
            [
                ((premult[0] / alpha).clamp(0., 1.) * 255. + 0.5) as u8,
                ((premult[1] / alpha).clamp(0., 1.) * 255. + 0.5) as u8,
                ((premult[2] / alpha).clamp(0., 1.) * 255. + 0.5) as u8,
                (alpha * 255. + 0.5) as u8,
            ]
        };
        self.swapped(logical)
    }

    /// Logical premultiplied RGBA pixel recovered from stored
    /// bytes. Straight storage premultiplies with rounding, so
    /// the recovered premultiplied value can differ from the
    /// value that was stored by one step at low alpha.
    #[inline]
    pub(crate) fn load_premultiplied(self, stored: Color) -> Color {
        let logical = self.swapped(stored);
        if self.premultiplied() {
            logical
        } else {
            premultiplied_bytes(logical)
        }
    }

    /// Stored bytes for one straight RGBA color, as clear and
    /// fill colors arrive. Alpha zero stores `[0, 0, 0, 0]` in
    /// every variant, matching premultiplied storage, where
    /// scaling by zero already yields zeroes.
    #[inline]
    pub(crate) fn store_straight(self, straight: Color) -> Color {
        if straight[3] == 0 {
            return [0, 0, 0, 0];
        }
        let logical = if self.premultiplied() {
            premultiplied_bytes(straight)
        } else {
            straight
        };
        self.swapped(logical)
    }

    /// Straight RGBA color recovered from stored bytes.
    #[inline]
    pub(crate) fn load_straight(self, stored: Color) -> Color {
        let logical = self.swapped(stored);
        if self.premultiplied() {
            straight_bytes(logical)
        } else {
            logical
        }
    }
}

/// Source-over one straight f64 source, in `[0, 1]` channels,
/// over a straight-alpha stored pixel. The destination bytes
/// enter the blend unmodified, so a transparent source returns
/// the stored pixel byte for byte, including bytes whose alpha
/// is zero, and an opaque source returns the source.
#[inline(never)]
pub(crate) fn blend_over_stored_straight(pixel: &mut [u8; 4], src: [f64; 4], swap_rb: bool) {
    let alpha = src[3].clamp(0., 1.);
    if alpha == 0. {
        return;
    }
    let dst_alpha = f64::from(pixel[3]) / 255.;
    let rest = 1. - alpha;
    let out_alpha = alpha + dst_alpha * rest;
    let dst = [
        f64::from(pixel[if swap_rb { 2 } else { 0 }]) / 255.,
        f64::from(pixel[1]) / 255.,
        f64::from(pixel[if swap_rb { 0 } else { 2 }]) / 255.,
    ];
    let mut out = [0u8; 4];
    for channel in 0..3 {
        let premult = src[channel].clamp(0., 1.) * alpha + dst[channel] * dst_alpha * rest;
        let straight = (premult / out_alpha).clamp(0., 1.);
        out[if swap_rb { 2 - channel } else { channel }] = (straight * 255. + 0.5) as u8;
    }
    out[3] = (out_alpha.clamp(0., 1.) * 255. + 0.5) as u8;
    *pixel = out;
}

/// Source-over one straight f64 source, in `[0, 1]` channels,
/// over a premultiplied RGBA stored pixel. This is the f64 blend
/// the scalar gradient path uses, with the source supplied
/// directly so textured and external fragments can feed filtered
/// colors.
#[cfg(any(feature = "soft", feature = "external-image"))]
pub(crate) fn blend_over_stored_premultiplied(pixel: &mut [u8; 4], src: [f64; 4]) {
    let alpha = src[3].clamp(0., 1.);
    let rest = 1. - alpha;
    for (channel, &source) in src[..3].iter().enumerate() {
        let dst = f64::from(pixel[channel]) / 255.;
        let blended = (source.clamp(0., 1.) * alpha + dst * rest).clamp(0., 1.);
        pixel[channel] = (blended * 255. + 0.5) as u8;
    }
    let dst_alpha = f64::from(pixel[3]) / 255.;
    let blended = (alpha + dst_alpha * rest).clamp(0., 1.);
    pixel[3] = (blended * 255. + 0.5) as u8;
}

/// Source-over one straight f64 source over a stored pixel,
/// converting by the target storage format. Premultiplied
/// storage blends in logical RGBA order and converts back on
/// store. Straight storage enters the blend unmodified, so a
/// fully transparent source leaves its bytes alone. The soft
/// textured sampler and the external-image draw share this one
/// decision, so their pixels cannot drift apart by format.
#[cfg(any(feature = "soft", feature = "external-image"))]
pub(crate) fn blend_straight_over_stored(pixel: &mut [u8; 4], src: [f64; 4], format: PixelFormat) {
    match format {
        PixelFormat::Rgba8Premultiplied => blend_over_stored_premultiplied(pixel, src),
        PixelFormat::Bgra8Premultiplied => {
            let mut logical = format.load_premultiplied(*pixel);
            blend_over_stored_premultiplied(&mut logical, src);
            *pixel = format.store_premultiplied(logical);
        }
        PixelFormat::Rgba8Straight | PixelFormat::Bgra8Straight => {
            blend_over_stored_straight(pixel, src, format.swap_rb());
        }
    }
}

/// A reusable RGBA8 image that draws flat batches on the CPU.
///
/// Rows run from the top of the image. Each pixel is four bytes in red,
/// green, blue, alpha order. Input colors are straight RGBA, as
/// [`Color`] defines. Default storage is premultiplied so layered
/// drawing composites correctly over translucent pixels, and the
/// exported bytes from [`Offscreen::pixels`] and
/// [`Offscreen::pixel`] are the stored bytes. The width, height
/// and format stay fixed until
/// [`Offscreen::resize`] succeeds, and drawing allocates nothing
/// after warmup. With the `soft` feature, a retained stream
/// allocates its snapshot and plans on its first build and a
/// world composition allocates its depth buffer on its first
/// use. Both are then reused. With strip dispatch compiled
/// (`std` or `soft-executor` beside `soft`) the pixel buffer
/// sits behind an interior cell for the deferred clear, so an
/// `Offscreen` cannot be shared by
/// reference across threads there. Moving one to another
/// thread still works.
/// Callers that already own compatible memory draw into it in
/// place through [`SurfaceMut`] instead of copying each frame.
pub struct Offscreen {
    width: u32,
    height: u32,
    format: PixelFormat,
    #[cfg(all(feature = "soft", any(feature = "std", feature = "soft-executor")))]
    pixels: core::cell::UnsafeCell<Vec<u8>>,
    #[cfg(not(all(feature = "soft", any(feature = "std", feature = "soft-executor"))))]
    pixels: Vec<u8>,
    #[cfg(feature = "soft")]
    state: SoftState,
    // Deferred standalone clear color. With a pool present,
    // `clear` records the color here instead of filling, and the
    // next dispatched draw fills its own rows with it before
    // drawing, so the frame pays one dispatch instead of a
    // serial fill plus a cold wake. Readers and serial draws
    // materialize it first. The cell keeps `Offscreen` from
    // being shared across threads, which the materialization
    // through the buffer cell relies on.
    // A panic inside a draw that took the color drops it. The
    // frame is already partial in that case, matching how
    // other draw panics leave the target, and the next clear
    // or resize resets the state.
    #[cfg(all(feature = "soft", any(feature = "std", feature = "soft-executor")))]
    pending_clear: core::cell::Cell<Option<Color>>,
}

fn checked_bytes(width: u32, height: u32) -> DrawResult<usize> {
    if width == 0 || height == 0 {
        return Err(Error::InvalidSize);
    }
    let bytes = checked_rgba_bytes(width, height).ok_or(Error::CapacityOverflow)?;
    if bytes > isize::MAX as usize {
        return Err(Error::CapacityOverflow);
    }
    Ok(bytes)
}

/// `(n + 127) / 255` for `n <= 255 * 255`, the largest blend
/// numerator, without a division: `(n + 128) * 257 >> 16` matches
/// the rounded quotient on the whole range, which the tests pin
/// exhaustively.
#[inline]
fn div255_round(n: u32) -> u32 {
    ((n + 128) * 257) >> 16
}

/// Source-over one straight color over stored premultiplied bytes.
#[inline]
fn blend_over_stored(pixel: &mut [u8; 4], fg: Color) {
    let alpha = u32::from(fg[3]);
    let rest = 255 - alpha;
    for channel in 0..3 {
        let dst = u32::from(pixel[channel]);
        pixel[channel] = div255_round(u32::from(fg[channel]) * alpha + dst * rest) as u8;
    }
    let dst = u32::from(pixel[3]);
    pixel[3] = div255_round(alpha * 255 + dst * rest) as u8;
}

impl Offscreen {
    /// Create a zero filled target. Zero sizes return
    /// [`Error::InvalidSize`]. Sizes whose byte count overflows return
    /// [`Error::CapacityOverflow`] before any allocation is attempted.
    pub fn new(width: u32, height: u32) -> DrawResult<Self> {
        Self::new_inner(width, height, PixelFormat::Rgba8Premultiplied)
    }

    /// Create a zero filled target storing bytes in `format`.
    /// Validation, allocation and zero filling match
    /// [`Offscreen::new`]; zero bytes read the same in every
    /// format. Non-default formats draw through the scalar
    /// path described on [`PixelFormat`], and
    /// [`Offscreen::pixels`] and [`Offscreen::pixel`] return
    /// the stored bytes, while [`Offscreen::write_straight`]
    /// keeps returning straight RGBA bytes in every format.
    pub fn new_with_format(width: u32, height: u32, format: PixelFormat) -> DrawResult<Self> {
        Self::new_inner(width, height, format)
    }

    #[inline(never)]
    fn new_inner(width: u32, height: u32, format: PixelFormat) -> DrawResult<Self> {
        let pixels = try_vec_filled(checked_bytes(width, height)?, 0)?;
        Ok(Self {
            width,
            height,
            format,
            #[cfg(all(feature = "soft", any(feature = "std", feature = "soft-executor")))]
            pixels: core::cell::UnsafeCell::new(pixels),
            #[cfg(not(all(feature = "soft", any(feature = "std", feature = "soft-executor"))))]
            pixels,
            #[cfg(feature = "soft")]
            state: SoftState::new(),
            #[cfg(all(feature = "soft", any(feature = "std", feature = "soft-executor")))]
            pending_clear: core::cell::Cell::new(None),
        })
    }

    #[cfg(all(feature = "soft", any(feature = "std", feature = "soft-executor")))]
    fn buf(&self) -> &Vec<u8> {
        // SAFETY: Reads through the cell happen only after
        // `materialize_pending`, and `Offscreen` is not Sync, so
        // no other thread can read or materialize concurrently.
        // Writes happen through `buf_mut` under `&mut self` or
        // during materialization, which the pending contract
        // keeps disjoint from outstanding slices: pending is
        // set only under `&mut self`, so no slice returned
        // earlier can still be live when it materializes.
        unsafe { &*self.pixels.get() }
    }

    #[cfg(not(all(feature = "soft", any(feature = "std", feature = "soft-executor"))))]
    fn buf(&self) -> &Vec<u8> {
        &self.pixels
    }

    #[cfg(all(feature = "soft", any(feature = "std", feature = "soft-executor")))]
    fn buf_mut(&mut self) -> &mut Vec<u8> {
        self.pixels.get_mut()
    }

    #[cfg(not(all(feature = "soft", any(feature = "std", feature = "soft-executor"))))]
    fn buf_mut(&mut self) -> &mut Vec<u8> {
        &mut self.pixels
    }

    /// Apply a deferred clear serially. Runs on every reader so
    /// a pending color is never observable as stale pixels.
    #[cfg(all(feature = "soft", any(feature = "std", feature = "soft-executor")))]
    fn materialize_pending(&self) {
        if let Some(color) = self.pending_clear.take() {
            // SAFETY: Same disjointness contract as `buf`. The
            // owned buffer length is exactly width times height
            // times four, so filling it whole matches the packed
            // serial clear.
            let buf = unsafe { &mut *self.pixels.get() };
            buf.as_chunks_mut::<4>()
                .0
                .fill(self.format.store_straight(color));
        }
    }

    #[cfg(not(all(feature = "soft", any(feature = "std", feature = "soft-executor"))))]
    fn materialize_pending(&self) {}

    /// Create a target that draws batches across `threads` raster
    /// strips. Requires the `soft` and `std` features. Thread
    /// counts of 0 or 1 keep the single-thread path. Counts above
    /// the pool ceiling clamp to it. The result bytes are identical
    /// for every thread count. See [`Offscreen::set_threads`].
    #[cfg(all(feature = "soft", feature = "std"))]
    pub fn with_threads(width: u32, height: u32, threads: usize) -> DrawResult<Self> {
        let mut target = Self::new(width, height)?;
        target.set_threads(threads);
        Ok(target)
    }

    /// Set how many row strips later draws split across, counting
    /// the calling thread. Requires the `soft` and `std` features.
    /// `0` and `1` select the single-thread path and drop any
    /// pool. Values above the pool ceiling clamp. Changing the
    /// count spawns or drops worker threads once; steady draws on
    /// an existing pool allocate nothing. Output bytes do not
    /// depend on the count. Panics if the operating system refuses
    /// to spawn a worker.
    #[cfg(all(feature = "soft", feature = "std"))]
    pub fn set_threads(&mut self, threads: usize) {
        self.state.set_threads(threads);
    }

    /// Create a target that draws batches across the strips of
    /// a caller-supplied executor. Requires the `soft-executor`
    /// feature. See [`Offscreen::set_executor`].
    #[cfg(feature = "soft-executor")]
    pub fn with_executor<E: crate::SoftExecutor + 'static>(
        width: u32,
        height: u32,
        executor: E,
    ) -> DrawResult<Self> {
        let mut target = Self::new(width, height)?;
        target.set_executor(executor);
        Ok(target)
    }

    /// Split later draws across a caller-supplied executor
    /// instead of the `std` worker pool, so risco spawns no
    /// threads of its own. Requires the `soft-executor`
    /// feature. The clamping, replacement and identity rules
    /// match [`SoftState::set_executor`].
    #[cfg(feature = "soft-executor")]
    pub fn set_executor<E: crate::SoftExecutor + 'static>(&mut self, executor: E) {
        self.state.set_executor(executor);
    }

    /// Strip count later draws split across, counting the calling
    /// thread. Always at least 1. Requires the `soft` feature
    /// with `std` or `soft-executor`.
    #[cfg(all(feature = "soft", any(feature = "std", feature = "soft-executor")))]
    pub fn threads(&self) -> usize {
        self.state.threads()
    }

    /// Copy an image into a CPU texture slot owned by this target
    /// and return its handle for textured layers. Requires the
    /// `soft` and `textures` features. See
    /// [`SoftState::create_texture`] for the slot rules.
    #[cfg(all(feature = "soft", feature = "textures"))]
    pub fn create_texture(&mut self, image: &crate::Image) -> DrawResult<crate::Texture> {
        self.state.create_texture(image)
    }

    /// Copy a vector font coverage atlas into a CPU texture slot
    /// owned by this target. Requires the `soft`, `textures` and
    /// `vector-font` features. See
    /// [`SoftState::create_font_texture`].
    #[cfg(all(
        feature = "soft",
        feature = "textures",
        feature = "vector-font",
        any(target_os = "linux", target_os = "windows", target_os = "macos")
    ))]
    pub fn create_font_texture(&mut self, font: &crate::VectorFont) -> DrawResult<crate::Texture> {
        self.state.create_font_texture(font)
    }

    /// Copy a font provider coverage page into a CPU texture slot
    /// owned by this target at one byte per texel. Requires the
    /// `soft` and `font-atlas` features. See
    /// [`SoftState::create_provider_texture`].
    #[cfg(all(feature = "soft", feature = "font-atlas"))]
    pub fn create_provider_texture(
        &mut self,
        atlas: crate::FontAtlas<'_>,
    ) -> DrawResult<crate::Texture> {
        self.state.create_provider_texture(atlas)
    }

    /// Replace a provider page whole in a CPU texture slot owned
    /// by this target. Requires the `soft` and `font-atlas`
    /// features. See [`SoftState::update_provider_texture`].
    #[cfg(all(feature = "soft", feature = "font-atlas"))]
    pub fn update_provider_texture(
        &mut self,
        texture: crate::Texture,
        atlas: crate::FontAtlas<'_>,
    ) -> DrawResult {
        self.state.update_provider_texture(texture, atlas)
    }

    /// Refresh a CPU texture slot from its source image. Requires
    /// the `soft` and `textures` features. See
    /// [`SoftState::update_texture`].
    #[cfg(all(feature = "soft", feature = "textures"))]
    pub fn update_texture(&mut self, texture: crate::Texture, image: &crate::Image) -> DrawResult {
        self.state.update_texture(texture, image)
    }

    /// Free a CPU texture slot. Requires the `soft` and
    /// `textures` features. See
    /// [`SoftState::destroy_texture`].
    #[cfg(all(feature = "soft", feature = "textures"))]
    pub fn destroy_texture(&mut self, texture: crate::Texture) -> DrawResult {
        self.state.destroy_texture(texture)
    }

    /// Image width in pixels.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Image height in pixels.
    pub fn height(&self) -> u32 {
        self.height
    }

    /// Byte layout and alpha form of the stored pixels, as
    /// chosen at construction. Resizing keeps it.
    pub fn format(&self) -> PixelFormat {
        self.format
    }

    /// The stored bytes in [`Offscreen::format`], top row
    /// first. In the default premultiplied RGBA8 format color
    /// channels carry the alpha scale, so opaque pixels match
    /// the straight input and translucent pixels read back
    /// darker than the straight color that produced them.
    /// Other formats return their own byte order and alpha
    /// form; use [`Offscreen::write_straight`] for straight
    /// RGBA bytes from any format.
    pub fn pixels(&self) -> &[u8] {
        self.materialize_pending();
        self.buf()
    }

    /// One stored pixel by coordinates with the origin at the
    /// top left, in [`Offscreen::format`] byte order.
    pub fn pixel(&self, x: u32, y: u32) -> Option<Color> {
        if x >= self.width || y >= self.height {
            return None;
        }
        self.materialize_pending();
        let index = (y as usize)
            .checked_mul(self.width as usize)?
            .checked_add(x as usize)?
            .checked_mul(4)?;
        let pixel = self.buf().get(index..index + 4)?;
        Some([pixel[0], pixel[1], pixel[2], pixel[3]])
    }

    /// Convert the stored bytes to straight RGBA bytes in a
    /// caller supplied buffer, whatever [`Offscreen::format`]
    /// the target stores. This allocates nothing and writes
    /// nothing on failure. The buffer length must equal
    /// [`Offscreen::pixels`] length, or the call returns
    /// [`Error::InvalidSize`].
    ///
    /// From premultiplied storage each color channel divides
    /// by alpha with rounding, so opaque pixels come back
    /// exact. Translucent pixels recover the straight color
    /// within the premultiplied rounding step, which grows as
    /// alpha shrinks. Alpha zero becomes `[0, 0, 0, 0]`. From
    /// straight storage the stored color comes back unchanged
    /// apart from channel order. The result is the byte form
    /// that `Image::new` accepts under the image feature, so
    /// an offscreen result can move into a GPU texture through
    /// a buffer the caller owns.
    pub fn write_straight(&self, out: &mut [u8]) -> DrawResult {
        self.materialize_pending();
        let buf = self.buf();
        if out.len() != buf.len() {
            return Err(Error::InvalidSize);
        }
        for (dst, src) in out
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(buf.as_chunks::<4>().0)
        {
            dst.copy_from_slice(&self.format.load_straight(*src));
        }
        Ok(())
    }

    /// Replace the size and clear to zero, including at the same size.
    /// Storage is reused when its capacity already fits the new size.
    /// Growth reserves fallibly before anything changes, so on failure
    /// the previous size and pixels stay in place.
    pub fn resize(&mut self, width: u32, height: u32) -> DrawResult {
        let bytes = checked_bytes(width, height)?;
        {
            let buf = self.buf_mut();
            if bytes > buf.capacity() {
                let additional = bytes - buf.len();
                reserve_exact(buf, additional)?;
            }
        }
        #[cfg(all(feature = "soft", any(feature = "std", feature = "soft-executor")))]
        {
            // Resize zero-fills below, which supersedes any
            // deferred clear color. Taken only after the
            // reserve succeeded, so a failed resize keeps it.
            let _ = self.pending_clear.take();
        }
        let buf = self.buf_mut();
        buf.clear();
        buf.resize(bytes, 0);
        self.width = width;
        self.height = height;
        #[cfg(feature = "soft")]
        {
            // Cached plans carry bounds for the old size. Dropping
            // the Vec frees their storage instead of holding it
            // until the next build.
            let _ = core::mem::take(self.state.cache.get_mut());
        }
        Ok(())
    }

    fn target(&mut self) -> Target<'_> {
        #[cfg(all(feature = "soft", any(feature = "std", feature = "soft-executor")))]
        let pending_clear = self.pending_clear.take();
        #[cfg(not(all(feature = "soft", any(feature = "std", feature = "soft-executor"))))]
        let pending_clear = None;
        #[cfg(all(feature = "soft", any(feature = "std", feature = "soft-executor")))]
        let pixels = self.pixels.get_mut();
        #[cfg(not(all(feature = "soft", any(feature = "std", feature = "soft-executor"))))]
        let pixels = &mut self.pixels;
        Target {
            pixels,
            width: self.width,
            height: self.height,
            format: self.format,
            pending_clear,
            // checked_bytes bounded width * height * 4, so one row
            // of width * 4 bytes cannot overflow.
            stride: self.width as usize * 4,
            #[cfg(all(feature = "soft", feature = "textures"))]
            textures: &self.state.textures,
            #[cfg(all(feature = "soft", feature = "textures"))]
            texture_session: self.state.texture_session,
            #[cfg(feature = "soft")]
            depth: &mut self.state.depth,
            #[cfg(feature = "soft")]
            cache: &self.state.cache,
            #[cfg(all(feature = "soft", any(feature = "std", feature = "soft-executor")))]
            scratch: &self.state.scratch,
            #[cfg(all(feature = "soft", any(feature = "std", feature = "soft-executor")))]
            pool: self.state.pool.as_ref(),
            #[cfg(feature = "soft")]
            simd_batch_ok: true,
            #[cfg(feature = "soft")]
            depth_min: 1.,
            #[cfg(feature = "soft")]
            track_depth_min: true,
            y_offset: 0,
            strip_top: 0,
            strip_bottom: self.height,
            #[cfg(all(test, feature = "soft"))]
            lanes_override: None,
            #[cfg(all(test, feature = "soft"))]
            skip_simd: false,
        }
    }

    /// Fill every pixel with one straight color, stored premultiplied.
    pub fn clear(&mut self, color: Color) {
        #[cfg(all(feature = "soft", any(feature = "std", feature = "soft-executor")))]
        if self.state.pool.is_some() {
            // Defer the fill: the next dispatched draw fills its
            // own rows with this color before drawing, and
            // readers or serial draws materialize it first. A
            // second clear simply replaces the deferred color.
            self.pending_clear.set(Some(color));
            return;
        }
        self.target().clear(color);
    }

    /// Fill an axis-aligned integer rectangle with one opaque RGB color.
    ///
    /// The origin is the top left corner of the rectangle. Positive x
    /// runs right and positive y runs down, matching the pixel
    /// coordinates of [`Offscreen::pixel`]. Before clipping, the
    /// rectangle covers pixels with x in `[x, x + width)` and y in
    /// `[y, y + height)`. Negative origins and rectangles that extend
    /// past any edge clip to the target. A zero width or height, and a
    /// rectangle with no overlap, change nothing. Extreme origin and
    /// size combinations saturate instead of overflowing.
    ///
    /// Covered pixels become `[red, green, blue, 255]` exactly. The
    /// fill replaces the destination. It does not blend, so a
    /// translucent pixel under the rectangle becomes opaque. Callers
    /// that need translucency, fractional bounds or transformed
    /// geometry keep using [`Offscreen::draw_batch`]. This call
    /// allocates nothing.
    pub fn fill_rgb_rect(&mut self, x: i32, y: i32, width: u32, height: u32, rgb: [u8; 3]) {
        self.target().fill_rgb_rect(x, y, width, height, rgb);
    }

    /// Draw one batch with the flat GPU semantics described below.
    ///
    /// Coordinates are pixel space with positive Y down, matching the
    /// flat projection of the Vulkan renderer. A pixel is covered when its
    /// center lies inside a triangle. Centers on an edge follow the
    /// top-left rule, so the two triangles of a quad never draw the
    /// shared diagonal twice. Straight vertex colors interpolate
    /// across the triangle, each pixel premultiplies, and the result
    /// blends source-over: color `src * src_alpha + dst_premult *
    /// (1 - src_alpha)` and alpha `src_alpha + dst_alpha *
    /// (1 - src_alpha)`. The Vulkan renderer uses the same blend state
    /// for flat and world layers, so translucent destinations layer
    /// the same way in both targets.
    ///
    /// The Z coordinate clips against the flat projection range, so
    /// vertices need Z in [-1, 1] to draw in full. Triangles touching
    /// a non-finite coordinate draw nothing. Fully offscreen geometry
    /// draws nothing and costs no per-pixel work.
    pub fn draw_batch(&mut self, batch: &Batch) {
        self.target().draw_batch_z::<false>(batch);
    }

    /// Draw one leased external frame into `dst`, sampling the
    /// borrowed pixels in place. Requires the `external-image`
    /// feature; the `soft` feature is not needed.
    ///
    /// Sampling is bilinear with clamp to edge over the straight
    /// leased texels, stride padding never read and BGRA swapped
    /// per texel, matching the soft textured sampler and the
    /// Vulkan sampler state. The straight `tint` multiplies
    /// every sampled channel, alpha included, and the product
    /// composites source-over into this target's storage format.
    /// A destination pixel is covered when its center lies in
    /// the half-open `dst`, and pixels outside the target clip
    /// away. No slot copy is made and nothing allocates: the
    /// only writes are the destination pixels.
    ///
    /// The lease is borrowed, never released here; after this
    /// call returns, success or failure, the leased bytes are
    /// never read again and the producer may reuse the frame.
    /// A negative or non-finite `dst` extent returns
    /// [`Error::InvalidGeometry`] before anything is touched,
    /// so the target keeps its pixels. A zero extent and a
    /// fully offscreen `dst` draw nothing and return `Ok`.
    #[cfg(feature = "external-image")]
    pub fn draw_external_image<R: FnOnce()>(
        &mut self,
        lease: &crate::ImageLease<'_, R>,
        dst: crate::Rect,
        tint: Color,
    ) -> DrawResult {
        // Validate before materializing a deferred clear, so an
        // invalid destination mutates nothing at all.
        crate::external_image::validate_dst(dst)?;
        self.materialize_pending();
        crate::external_image::draw_into(&mut self.target(), lease.image(), dst, tint)
    }

    /// Draw one batch with a compile-time blend function, with
    /// the flat semantics [`Offscreen::draw_batch`] describes.
    /// Requires the `blend` feature.
    ///
    /// The explicit `blend` overrides the batch mode for this
    /// draw only. Coverage, interpolation and clipping match
    /// `draw_batch`; compositing is [`crate::composite`] per
    /// pixel on the scalar rasterizer, so the result rounds once
    /// from the premultiplied value even in straight-alpha
    /// formats, where a source-over function can differ from the
    /// `draw_batch` fast path by one step at low alpha. A fully
    /// transparent fragment leaves the stored pixel byte for byte
    /// unchanged in every format.
    #[cfg(feature = "blend")]
    pub fn draw_batch_with_blend<B: crate::Blend>(&mut self, blend: &B, batch: &Batch) {
        self.target().draw_batch_blended::<false, B>(blend, batch);
    }

    /// Draw one batch through an [`AlphaMask`], with the flat
    /// semantics [`Offscreen::draw_batch`] describes and the
    /// mask value at each destination pixel multiplying the
    /// fragment alpha of every covered triangle before the
    /// source-over blend. A mask value of 255 draws exactly as
    /// unmasked and 0, including every pixel outside the mask,
    /// draws nothing, so a rounded-rectangle mask is an
    /// antialiased clip and an alpha surface is a coverage
    /// stencil. Overlapping translucent triangles each pay the
    /// mask once. With the `blend` feature a non-source-over
    /// batch composites under its blend mode, the mask scaling
    /// the fragment alpha first. The masked path is a scalar scan on the
    /// calling thread in every format, allocates nothing, and
    /// its pixels do not depend on the strip thread count.
    /// Callers that never mask keep the unmasked paths and
    /// their cost unchanged.
    #[cfg(feature = "mask")]
    pub fn draw_batch_masked(&mut self, batch: &Batch, mask: AlphaMask<'_>) {
        self.target().draw_batch_masked(batch, mask);
    }

    /// Clear to the composition color, then draw each flat layer in
    /// array order. A backdrop layer draws like `Flat` here: the CPU
    /// target has no depth, and a nonempty world layer is rejected
    /// below, so nothing can occlude it.
    ///
    /// A world or textured layer with vertices returns
    /// [`Error::UnsupportedLayer`] without touching the target. The
    /// CPU path skips empty world layers.
    ///
    /// With the `soft` feature, world, view and indexed world layers
    /// draw with perspective-correct color, affine NDC depth and a strict LESS
    /// depth test against a buffer cleared to 1, and a backdrop layer
    /// tests at the far-plane step without writing depth. An invalid
    /// camera or view returns [`Error::InvalidCamera`] before the
    /// target is touched. With `soft` and `textures`, textured
    /// layers draw too: handles come from
    /// `Offscreen::create_texture` or
    /// `Offscreen::create_font_texture` on this target, sampling
    /// is linear filtering with clamp to edge like the Vulkan
    /// sampler, flat UVs interpolate affinely and world UVs and
    /// tints perspective-correct. A handle this target did not
    /// issue returns `Error::InvalidTexture` before the target
    /// is touched. Textured layers draw on the calling thread, so
    /// their pixels do not depend on the strip thread count. A
    /// world triangle with any vertex at or behind the camera plane draws
    /// nothing. See the README soft renderer section.
    pub fn draw_composition<const N: usize>(&mut self, scene: &Composition<'_, N>) -> DrawResult {
        #[cfg(feature = "soft")]
        if composition_needs_depth(scene) {
            crate::soft::ensure_depth_buffer(&mut self.state.depth, self.width, self.height)?;
        }
        #[cfg(all(feature = "soft", any(feature = "std", feature = "soft-executor")))]
        {
            // A validation error must leave a deferred clear
            // pending and the pixels untouched, so hand the
            // color back when the draw refuses.
            let (result, pending) = {
                let mut target = self.target();
                let result = target.draw_composition(scene);
                (result, target.pending_clear)
            };
            if result.is_err() {
                self.pending_clear.set(pending);
            }
            result
        }
        #[cfg(not(all(feature = "soft", any(feature = "std", feature = "soft-executor"))))]
        self.target().draw_composition(scene)
    }
}

/// Whether any layer needs the depth buffer. Mirrors the layer
/// scan in `Target::draw_composition` without validating, so the
/// public wrappers size the buffer before lending a slice target.
/// Validation still runs inside the draw and still precedes any
/// pixel write.
#[cfg(feature = "soft")]
fn composition_needs_depth<const N: usize>(scene: &Composition<'_, N>) -> bool {
    scene.layers.iter().any(|layer| match layer {
        Layer::Flat(_) | Layer::Backdrop(_) | Layer::Empty => false,
        #[cfg(feature = "textures")]
        Layer::TexturedFlat(_) => false,
        #[cfg(feature = "textures")]
        Layer::TexturedWorld(batch) => !batch.vertices().is_empty(),
        #[cfg(all(feature = "textures", feature = "mesh3d"))]
        Layer::TexturedWorldView(batch, _) => !batch.vertices().is_empty(),
        #[cfg(feature = "mesh3d")]
        Layer::IndexedWorld(mesh, instances, _) => {
            !instances.is_empty() && !mesh.indices().is_empty()
        }
        _ => (*layer)
            .batch()
            .is_some_and(|batch| !batch.vertices().is_empty()),
    })
}

/// Whether any layer of this composition will dispatch to the
/// pool, reusing the same work estimates as the dispatch gates.
/// The composition clear rides the wake those draws already pay:
/// dispatching it beside them is nearly free, while a clear
/// before only serial draws pays a wake of its own.
#[cfg(all(feature = "soft", any(feature = "std", feature = "soft-executor")))]
fn composition_parallel_ahead<const N: usize>(
    scene: &Composition<'_, N>,
    width: u32,
    height: u32,
) -> bool {
    for layer in &scene.layers {
        match layer {
            Layer::Flat(batch) => {
                if crate::soft::flat_work_estimate(batch, crate::soft::FLAT_DISPATCH_MIN_WORK)
                    >= crate::soft::FLAT_DISPATCH_MIN_WORK
                {
                    return true;
                }
            }
            Layer::Backdrop(batch) => {
                if crate::soft::backdrop_work_estimate(
                    batch,
                    width,
                    height,
                    crate::soft::BACKDROP_DISPATCH_MIN_WORK,
                ) >= crate::soft::BACKDROP_DISPATCH_MIN_WORK
                {
                    return true;
                }
            }
            Layer::World(batch) => {
                let proj = crate::soft::Projection::Camera(scene.camera);
                if crate::soft::world_work_estimate(
                    batch,
                    &proj,
                    width,
                    height,
                    crate::soft::WORLD_DISPATCH_MIN_WORK,
                ) >= crate::soft::WORLD_DISPATCH_MIN_WORK
                {
                    return true;
                }
            }
            #[cfg(feature = "mesh3d")]
            Layer::WorldView(batch, view) => {
                let proj = crate::soft::Projection::View(**view);
                if crate::soft::world_work_estimate(
                    batch,
                    &proj,
                    width,
                    height,
                    crate::soft::WORLD_DISPATCH_MIN_WORK,
                ) >= crate::soft::WORLD_DISPATCH_MIN_WORK
                {
                    return true;
                }
            }
            #[cfg(feature = "mesh3d")]
            Layer::IndexedWorld(mesh, instances, _) => {
                let total = instances
                    .len()
                    .saturating_mul(mesh.indices().as_chunks::<3>().0.len());
                if total >= crate::soft::WORLD_DISPATCH_MIN_TRIS {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// A borrowed RGBA8 surface that draws flat batches on the CPU into
/// memory the caller already owns.
///
/// This is the [`Offscreen`] drawing surface without the owned
/// buffer: wrap a framebuffer, a texture staging area or a subarea
/// of a larger image and draw in place, with no per-frame copy and
/// no allocation after warmup. With the `soft` feature the
/// surface allocates a depth buffer and any retained stream
/// snapshot on first use and keeps them while it lives. The
/// caller keeps control of the memory and its
/// lifetime; dropping the surface hands the bytes back.
///
/// Rows run from the top of the image. Each pixel is four bytes
/// in the order and alpha form of the surface format, which
/// [`SurfaceMut::new`] sets to premultiplied RGBA8 exactly as
/// [`Offscreen`] stores them, and `stride` is the byte distance
/// between the starts of consecutive rows. The stride may exceed
/// the visible row, may be odd, and the slice may start at any byte
/// offset: pixels are addressed as bytes, never as aligned words.
/// Construction preserves every byte, and drawing writes only the
/// visible pixels. Padding between rows, bytes before the first
/// row and bytes after the last visible pixel are never touched,
/// and no padding is required after the last row.
///
/// The existing contents are the destination: translucent drawing
/// blends source-over against the bytes already there, read in
/// the surface format, so the surface does not need to be zeroed
/// first. A caller whose memory holds BGRA or straight-alpha
/// data names that format at construction and drawing converts
/// at the store, with no intermediate copy.
pub struct SurfaceMut<'a> {
    pub(crate) pixels: &'a mut [u8],
    pub(crate) width: u32,
    pub(crate) height: u32,
    format: PixelFormat,
    pub(crate) stride: usize,
    #[cfg(feature = "soft")]
    state: SurfaceState<'a>,
}

/// Drawing state behind a borrowed surface. Surfaces built with
/// [`SurfaceMut::new`] own their state. Surfaces built with
/// [`SurfaceMut::new_with_state`] borrow a caller kept
/// [`SoftState`], so the caller can move the surface from one
/// pixel buffer to the next frame buffer without losing depth,
/// retained streams, scratch or the worker pool.
#[cfg(feature = "soft")]
#[allow(clippy::large_enum_variant)]
enum SurfaceState<'a> {
    Owned(SoftState),
    Borrowed(&'a mut SoftState),
}

#[cfg(feature = "soft")]
impl SurfaceState<'_> {
    #[cfg(any(feature = "std", feature = "soft-executor"))]
    fn get(&self) -> &SoftState {
        match self {
            Self::Owned(state) => state,
            Self::Borrowed(state) => state,
        }
    }

    fn get_mut(&mut self) -> &mut SoftState {
        match self {
            Self::Owned(state) => state,
            Self::Borrowed(state) => state,
        }
    }
}

/// The borrowed destination both surfaces draw into. Construction
/// checks the invariant once: `stride >= width * 4` and `pixels`
/// holds at least `(height - 1) * stride + width * 4` bytes, with
/// positive dimensions. Every address the rasterizer forms is
/// `y * stride + x * 4` for a clamped `x < width` and
/// `y < height`, which that extent covers.
pub(crate) struct Target<'a> {
    pub(crate) pixels: &'a mut [u8],
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) format: PixelFormat,
    // Deferred clear color taken from `Offscreen`. Dispatched
    // draws fill their rows with it before drawing; serial
    // draws materialize it first. Always `None` for borrowed
    // surfaces, whose owner can read the bytes at any time.
    pub(crate) pending_clear: Option<Color>,
    pub(crate) stride: usize,
    // CPU texture store borrowed from the owning state, plus the
    // session handles were issued under. Strip subtargets carry
    // an empty store and a zero session: textured layers never
    // dispatch to strips, so no strip job resolves a handle.
    #[cfg(all(feature = "soft", feature = "textures"))]
    pub(crate) textures: &'a [crate::soft::SoftTexture],
    #[cfg(all(feature = "soft", feature = "textures"))]
    pub(crate) texture_session: u64,
    #[cfg(feature = "soft")]
    pub(crate) depth: &'a mut [f32],
    #[cfg(feature = "soft")]
    pub(crate) cache: &'a core::cell::UnsafeCell<Vec<crate::soft::PlanCache>>,
    #[cfg(all(feature = "soft", any(feature = "std", feature = "soft-executor")))]
    pub(crate) scratch: &'a core::cell::UnsafeCell<crate::soft::ScratchPlans>,
    #[cfg(all(feature = "soft", any(feature = "std", feature = "soft-executor")))]
    pub(crate) pool: Option<&'a crate::soft::StripPool>,
    #[cfg(feature = "soft")]
    pub(crate) simd_batch_ok: bool,
    #[cfg(feature = "soft")]
    pub(crate) depth_min: f32,
    #[cfg(feature = "soft")]
    pub(crate) track_depth_min: bool,
    pub(crate) y_offset: u32,
    pub(crate) strip_top: u32,
    pub(crate) strip_bottom: u32,
    #[cfg(all(test, feature = "soft"))]
    pub(crate) lanes_override: Option<u8>,
    #[cfg(all(test, feature = "soft"))]
    pub(crate) skip_simd: bool,
}

fn checked_surface(pixels_len: usize, width: u32, height: u32, stride: usize) -> DrawResult {
    if width == 0 || height == 0 {
        return Err(Error::InvalidSize);
    }
    let row_bytes = (width as usize)
        .checked_mul(4)
        .ok_or(Error::CapacityOverflow)?;
    if stride < row_bytes {
        return Err(Error::InvalidSize);
    }
    let extent = (height as usize - 1)
        .checked_mul(stride)
        .and_then(|bytes| bytes.checked_add(row_bytes))
        .ok_or(Error::CapacityOverflow)?;
    if pixels_len < extent {
        return Err(Error::InvalidSize);
    }
    Ok(())
}

impl<'a> SurfaceMut<'a> {
    /// Wrap caller memory as a drawing surface, preserving its
    /// bytes. `stride` is the byte distance between row starts and
    /// must cover one visible row of `width * 4` bytes.
    ///
    /// Zero dimensions, a stride below the row size and a slice
    /// shorter than `(height - 1) * stride + width * 4` bytes return
    /// [`Error::InvalidSize`]. A size or extent that overflows
    /// `usize` returns [`Error::CapacityOverflow`]. Validation is
    /// constant time and allocates nothing.
    pub fn new(pixels: &'a mut [u8], width: u32, height: u32, stride: usize) -> DrawResult<Self> {
        Self::new_with_format(
            pixels,
            width,
            height,
            stride,
            PixelFormat::Rgba8Premultiplied,
        )
    }

    /// Wrap caller memory in the given byte layout and alpha
    /// form, preserving its bytes. Validation matches
    /// [`SurfaceMut::new`]. The existing bytes are read as
    /// `format` pixels from the first draw on, and every store
    /// converts to `format` in place.
    #[inline(never)]
    pub fn new_with_format(
        pixels: &'a mut [u8],
        width: u32,
        height: u32,
        stride: usize,
        format: PixelFormat,
    ) -> DrawResult<Self> {
        checked_surface(pixels.len(), width, height, stride)?;
        Ok(Self {
            pixels,
            width,
            height,
            format,
            stride,
            #[cfg(feature = "soft")]
            state: SurfaceState::Owned(SoftState::new()),
        })
    }

    /// Wrap caller memory as a drawing surface that borrows a
    /// caller kept [`SoftState`] instead of owning its drawing
    /// state. The state keeps its depth buffer, retained streams,
    /// scratch capacities and worker pool across surfaces, so a
    /// caller presenting through a sequence of buffers draws
    /// through a fresh surface each frame at no extra allocation
    /// after warmup. The state must outlive the surface, and only
    /// one surface may borrow it at a time. Retained streams
    /// are keyed by surface extent, so alternating extents
    /// through one state, as tile streaming does between full
    /// and edge tiles, keep each extent's plans within the
    /// cache ceiling instead of rebuilding them per switch.
    /// Validation matches [`SurfaceMut::new`].
    #[cfg(feature = "soft")]
    pub fn new_with_state(
        state: &'a mut SoftState,
        pixels: &'a mut [u8],
        width: u32,
        height: u32,
        stride: usize,
    ) -> DrawResult<Self> {
        Self::new_with_state_and_format(
            state,
            pixels,
            width,
            height,
            stride,
            PixelFormat::Rgba8Premultiplied,
        )
    }

    /// Wrap caller memory as a borrowed-state drawing surface
    /// in the given byte layout, as [`SurfaceMut::new_with_format`]
    /// does without borrowing state. Validation and extent
    /// handling match [`SurfaceMut::new_with_state`]. A frame
    /// presented through a sequence of buffers, such as a
    /// Wayland shared-memory pool whose format names the
    /// layout, names that layout on every surface it builds.
    #[cfg(feature = "soft")]
    pub fn new_with_state_and_format(
        state: &'a mut SoftState,
        pixels: &'a mut [u8],
        width: u32,
        height: u32,
        stride: usize,
        format: PixelFormat,
    ) -> DrawResult<Self> {
        checked_surface(pixels.len(), width, height, stride)?;
        Ok(Self {
            pixels,
            width,
            height,
            format,
            stride,
            state: SurfaceState::Borrowed(state),
        })
    }

    /// Wrap caller memory as a drawing surface that draws batches
    /// across `threads` raster strips. Requires the `soft` and
    /// `std` features. Thread counts of 0 or 1 keep the
    /// single-thread path. See [`Offscreen::set_threads`] for the
    /// clamping and identity rules.
    #[cfg(all(feature = "soft", feature = "std"))]
    pub fn with_threads(
        pixels: &'a mut [u8],
        width: u32,
        height: u32,
        stride: usize,
        threads: usize,
    ) -> DrawResult<Self> {
        let mut surface = Self::new(pixels, width, height, stride)?;
        surface.set_threads(threads);
        Ok(surface)
    }

    /// Set how many row strips later draws split across, counting
    /// the calling thread. Requires the `soft` and `std` features.
    /// `0` and `1` drop any pool. Output bytes do not depend on
    /// the count. Panics if the operating system refuses to spawn
    /// a worker.
    #[cfg(all(feature = "soft", feature = "std"))]
    pub fn set_threads(&mut self, threads: usize) {
        self.state.get_mut().set_threads(threads);
    }

    /// Wrap caller memory as a drawing surface that draws
    /// batches across the strips of a caller-supplied
    /// executor. Requires the `soft-executor` feature. See
    /// [`SurfaceMut::set_executor`].
    #[cfg(feature = "soft-executor")]
    pub fn with_executor<E: crate::SoftExecutor + 'static>(
        pixels: &'a mut [u8],
        width: u32,
        height: u32,
        stride: usize,
        executor: E,
    ) -> DrawResult<Self> {
        let mut surface = Self::new(pixels, width, height, stride)?;
        surface.set_executor(executor);
        Ok(surface)
    }

    /// Split later draws across a caller-supplied executor
    /// instead of the `std` worker pool. Requires the
    /// `soft-executor` feature. On a borrowed state the
    /// executor persists across surfaces with the state. The
    /// clamping, replacement and identity rules match
    /// [`SoftState::set_executor`].
    #[cfg(feature = "soft-executor")]
    pub fn set_executor<E: crate::SoftExecutor + 'static>(&mut self, executor: E) {
        self.state.get_mut().set_executor(executor);
    }

    /// Strip count later draws split across, counting the calling
    /// thread. Always at least 1. Requires the `soft` feature
    /// with `std` or `soft-executor`.
    #[cfg(all(feature = "soft", any(feature = "std", feature = "soft-executor")))]
    pub fn threads(&self) -> usize {
        self.state.get().threads()
    }

    /// Copy an image into a CPU texture slot in this surface
    /// state and return its handle for textured layers. Requires
    /// the `soft` and `textures` features. On a state borrowed
    /// with [`SurfaceMut::new_with_state`] the slot persists
    /// across surfaces. See [`SoftState::create_texture`].
    #[cfg(all(feature = "soft", feature = "textures"))]
    pub fn create_texture(&mut self, image: &crate::Image) -> DrawResult<crate::Texture> {
        self.state.get_mut().create_texture(image)
    }

    /// Copy a vector font coverage atlas into a CPU texture slot
    /// in this surface state. Requires the `soft`, `textures`
    /// and `vector-font` features. See
    /// [`SoftState::create_font_texture`].
    #[cfg(all(
        feature = "soft",
        feature = "textures",
        feature = "vector-font",
        any(target_os = "linux", target_os = "windows", target_os = "macos")
    ))]
    pub fn create_font_texture(&mut self, font: &crate::VectorFont) -> DrawResult<crate::Texture> {
        self.state.get_mut().create_font_texture(font)
    }

    /// Copy a font provider coverage page into a CPU texture slot
    /// in this surface state at one byte per texel. Requires the
    /// `soft` and `font-atlas` features. See
    /// [`SoftState::create_provider_texture`].
    #[cfg(all(feature = "soft", feature = "font-atlas"))]
    pub fn create_provider_texture(
        &mut self,
        atlas: crate::FontAtlas<'_>,
    ) -> DrawResult<crate::Texture> {
        self.state.get_mut().create_provider_texture(atlas)
    }

    /// Replace a provider page whole in a CPU texture slot in this
    /// surface state. Requires the `soft` and `font-atlas`
    /// features. See [`SoftState::update_provider_texture`].
    #[cfg(all(feature = "soft", feature = "font-atlas"))]
    pub fn update_provider_texture(
        &mut self,
        texture: crate::Texture,
        atlas: crate::FontAtlas<'_>,
    ) -> DrawResult {
        self.state.get_mut().update_provider_texture(texture, atlas)
    }

    /// Refresh a CPU texture slot from its source image. Requires
    /// the `soft` and `textures` features. See
    /// [`SoftState::update_texture`].
    #[cfg(all(feature = "soft", feature = "textures"))]
    pub fn update_texture(&mut self, texture: crate::Texture, image: &crate::Image) -> DrawResult {
        self.state.get_mut().update_texture(texture, image)
    }

    /// Free a CPU texture slot. Requires the `soft` and
    /// `textures` features. See [`SoftState::destroy_texture`].
    #[cfg(all(feature = "soft", feature = "textures"))]
    pub fn destroy_texture(&mut self, texture: crate::Texture) -> DrawResult {
        self.state.get_mut().destroy_texture(texture)
    }

    fn target(&mut self) -> Target<'_> {
        #[cfg(feature = "soft")]
        let state = self.state.get_mut();
        Target {
            pixels: &mut *self.pixels,
            width: self.width,
            height: self.height,
            format: self.format,
            pending_clear: None,
            stride: self.stride,
            #[cfg(all(feature = "soft", feature = "textures"))]
            textures: &state.textures,
            #[cfg(all(feature = "soft", feature = "textures"))]
            texture_session: state.texture_session,
            #[cfg(feature = "soft")]
            depth: &mut state.depth,
            #[cfg(feature = "soft")]
            cache: &state.cache,
            #[cfg(all(feature = "soft", any(feature = "std", feature = "soft-executor")))]
            scratch: &state.scratch,
            #[cfg(all(feature = "soft", any(feature = "std", feature = "soft-executor")))]
            pool: state.pool.as_ref(),
            #[cfg(feature = "soft")]
            simd_batch_ok: true,
            #[cfg(feature = "soft")]
            depth_min: 1.,
            #[cfg(feature = "soft")]
            track_depth_min: true,
            y_offset: 0,
            strip_top: 0,
            strip_bottom: self.height,
            #[cfg(all(test, feature = "soft"))]
            lanes_override: None,
            #[cfg(all(test, feature = "soft"))]
            skip_simd: false,
        }
    }

    /// Image width in pixels.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Image height in pixels.
    pub fn height(&self) -> u32 {
        self.height
    }

    /// Byte distance between the starts of consecutive rows.
    pub fn stride(&self) -> usize {
        self.stride
    }

    /// Byte layout and alpha form the surface was built with.
    pub fn format(&self) -> PixelFormat {
        self.format
    }

    /// Fill every visible pixel with one straight color,
    /// converted to the surface format. Padding and trailing
    /// bytes stay untouched.
    pub fn clear(&mut self, color: Color) {
        self.target().clear(color);
    }

    /// Fill an axis-aligned integer rectangle with one opaque RGB
    /// color, with the clipping [`Offscreen::fill_rgb_rect`]
    /// describes. This call allocates nothing.
    pub fn fill_rgb_rect(&mut self, x: i32, y: i32, width: u32, height: u32, rgb: [u8; 3]) {
        self.target().fill_rgb_rect(x, y, width, height, rgb);
    }

    /// Draw one batch with the flat semantics
    /// [`Offscreen::draw_batch`] describes, blending against
    /// the bytes already in the borrowed memory read in the
    /// surface format.
    pub fn draw_batch(&mut self, batch: &Batch) {
        self.target().draw_batch_z::<false>(batch);
    }

    /// Draw one leased external frame into `dst`, as
    /// [`Offscreen::draw_external_image`] describes, blending
    /// against the bytes already in the borrowed memory read in
    /// the surface format. Padding bytes stay untouched and
    /// nothing allocates. Requires the `external-image`
    /// feature.
    #[cfg(feature = "external-image")]
    pub fn draw_external_image<R: FnOnce()>(
        &mut self,
        lease: &crate::ImageLease<'_, R>,
        dst: crate::Rect,
        tint: Color,
    ) -> DrawResult {
        crate::external_image::draw_into(&mut self.target(), lease.image(), dst, tint)
    }

    /// Draw one batch with a compile-time blend function, as
    /// [`Offscreen::draw_batch_with_blend`] describes, against
    /// the bytes already in the borrowed memory.
    #[cfg(feature = "blend")]
    pub fn draw_batch_with_blend<B: crate::Blend>(&mut self, blend: &B, batch: &Batch) {
        self.target().draw_batch_blended::<false, B>(blend, batch);
    }

    /// Draw one batch through an [`AlphaMask`], as
    /// [`Offscreen::draw_batch_masked`] describes, blending
    /// against the bytes already in the borrowed memory read
    /// in the surface format. Padding bytes stay untouched.
    #[cfg(feature = "mask")]
    pub fn draw_batch_masked(&mut self, batch: &Batch, mask: AlphaMask<'_>) {
        self.target().draw_batch_masked(batch, mask);
    }

    /// Clear to the composition color, then draw each flat layer in
    /// array order, as [`Offscreen::draw_composition`] describes.
    /// A nonempty world or textured layer returns
    /// [`Error::UnsupportedLayer`] without touching the surface.
    /// With the `soft` feature, world layers draw with depth into a
    /// buffer this surface owns while it lives, and with `textures`
    /// textured layers sample slots from this surface state
    /// (`SurfaceMut::create_texture`).
    pub fn draw_composition<const N: usize>(&mut self, scene: &Composition<'_, N>) -> DrawResult {
        #[cfg(feature = "soft")]
        if composition_needs_depth(scene) {
            crate::soft::ensure_depth_buffer(
                &mut self.state.get_mut().depth,
                self.width,
                self.height,
            )?;
        }
        self.target().draw_composition(scene)
    }
}

impl Target<'_> {
    pub(crate) fn clear(&mut self, color: Color) {
        // The fill below covers every pixel, so a deferred
        // color taken into this target is overwritten, never
        // applied.
        self.pending_clear = None;
        #[cfg(all(feature = "soft", any(feature = "std", feature = "soft-executor")))]
        if self.dispatch_clear(color, false, false) {
            return;
        }
        self.clear_serial(color);
    }

    /// Fill every pixel serially, without dispatch. Strip
    /// subtargets and deferred-clear materialization share it.
    pub(crate) fn clear_serial(&mut self, color: Color) {
        let stored = self.format.store_straight(color);
        let row_bytes = self.width as usize * 4;
        if self.stride == row_bytes && self.y_offset == 0 && self.strip_bottom == self.height {
            // Packed rows form one run; trailing bytes past the last
            // row stay untouched.
            let extent = row_bytes * self.height as usize;
            self.pixels[..extent].as_chunks_mut::<4>().0.fill(stored);
        } else {
            self.fill_stored_span(0, self.width as usize, 0, self.height as usize, stored);
        }
    }

    /// Apply a deferred clear serially before a draw that does
    /// not dispatch. Dispatched draws consume the color in
    /// their strips instead.
    fn materialize_pending(&mut self) {
        if let Some(color) = self.pending_clear.take() {
            self.clear_serial(color);
        }
    }

    fn fill_rgb_rect(&mut self, x: i32, y: i32, width: u32, height: u32, rgb: [u8; 3]) {
        self.materialize_pending();
        let end = |origin: i32, size: u32, limit: u32| {
            (i64::from(origin) + i64::from(size)).clamp(0, i64::from(limit)) as usize
        };
        let x_end = end(x, width, self.width);
        let y_end = end(y, height, self.height);
        let x_start = x.max(0) as usize;
        let y_start = y.max(0) as usize;
        if x_start >= x_end || y_start >= y_end {
            return;
        }
        let [red, green, blue] = rgb;
        self.fill_stored_span(
            x_start,
            x_end,
            y_start,
            y_end,
            self.format.store_straight([red, green, blue, 255]),
        );
    }

    fn fill_stored_span(
        &mut self,
        x_start: usize,
        x_end: usize,
        y_start: usize,
        y_end: usize,
        stored: Color,
    ) {
        let y_start = y_start.max(self.strip_top as usize);
        let y_end = y_end.min(self.strip_bottom as usize);
        if x_start >= x_end || y_start >= y_end {
            return;
        }
        for row in y_start..y_end {
            let start = (row - self.y_offset as usize) * self.stride + x_start * 4;
            let end = start + (x_end - x_start) * 4;
            self.pixels[start..end].as_chunks_mut::<4>().0.fill(stored);
        }
    }

    // A backdrop batch ignores vertex Z, matching the GPU matrix
    // that places every fragment at the far plane. The const flag
    // keeps the flat path free of the extra check.
    pub(crate) fn draw_batch_z<const IGNORE_Z: bool>(&mut self, batch: &Batch) {
        // A non-source-over batch never enters the dispatch,
        // retained-stream, rect-pair or SIMD paths, which are all
        // source-over only. The check is one compare per batch
        // and compiles away without the `blend` feature.
        #[cfg(feature = "blend")]
        if !batch.blend_mode().is_source_over() {
            let mode = batch.blend_mode();
            self.draw_batch_blended::<IGNORE_Z, _>(&mode, batch);
            return;
        }
        #[cfg(all(feature = "soft", any(feature = "std", feature = "soft-executor")))]
        if self.dispatch_batch_z::<IGNORE_Z>(batch) {
            return;
        }
        self.materialize_pending();
        #[cfg(feature = "soft")]
        {
            self.simd_batch_ok = true;
            if self.try_stream_flat(batch) {
                return;
            }
        }
        self.draw_batch_z_loop::<IGNORE_Z>(batch);
    }

    pub(crate) fn draw_batch_z_loop<const IGNORE_Z: bool>(&mut self, batch: &Batch) {
        let triangles = batch.vertices().as_chunks::<3>().0;
        let mut index = 0;
        while index + 1 < triangles.len() {
            if self.rect_pair_step::<IGNORE_Z>(&triangles[index], &triangles[index + 1]) {
                index += 2;
            } else {
                self.draw_triangle_z::<IGNORE_Z>(&triangles[index]);
                index += 1;
            }
        }
        if index < triangles.len() {
            self.draw_triangle_z::<IGNORE_Z>(&triangles[index]);
        }
    }

    /// Scalar draw of one batch under an explicit blend function.
    /// Coverage, Z clipping and interpolation reuse the same
    /// nodes, edge weights and top-left rule as the source-over
    /// scan, so a blended batch covers exactly the pixels the
    /// same batch covers source-over; only the per-pixel
    /// composite differs. No rect-pair, stream or SIMD shortcut
    /// runs here, and nothing allocates.
    #[cfg(feature = "blend")]
    pub(crate) fn draw_batch_blended<const IGNORE_Z: bool, B: crate::Blend>(
        &mut self,
        blend: &B,
        batch: &Batch,
    ) {
        self.materialize_pending();
        for tri in batch.vertices().as_chunks::<3>().0 {
            self.draw_triangle_blended::<IGNORE_Z, B>(blend, tri);
        }
    }

    #[cfg(feature = "blend")]
    fn draw_triangle_blended<const IGNORE_Z: bool, B: crate::Blend>(
        &mut self,
        blend: &B,
        tri: &[Vertex; 3],
    ) {
        // Same flattening, finiteness and Z-clip decisions as
        // `draw_triangle_z`; only the rasterizer differs.
        let flattened;
        let tri = if IGNORE_Z {
            flattened = tri.map(|mut vertex| {
                if vertex.position[2].is_finite() {
                    vertex.position[2] = 0.;
                }
                vertex
            });
            &flattened
        } else {
            tri
        };
        let (p0, p1, p2) = (tri[0].position, tri[1].position, tri[2].position);
        if !(p0[0].is_finite()
            && p0[1].is_finite()
            && p0[2].is_finite()
            && p1[0].is_finite()
            && p1[1].is_finite()
            && p1[2].is_finite()
            && p2[0].is_finite()
            && p2[1].is_finite()
            && p2[2].is_finite())
        {
            return;
        }
        let min_z = min_f32(p0[2], min_f32(p1[2], p2[2]));
        let max_z = max_f32(p0[2], max_f32(p1[2], p2[2]));
        if max_z < -1. || min_z > 1. {
            return;
        }
        let nodes = core::array::from_fn(|i| Node::from_vertex(&tri[i]));
        let below = min_z < -1.;
        let above = max_z > 1.;
        if !below && !above {
            self.rasterize_blended(blend, &nodes);
            return;
        }
        let mut first = [Node::default(); 8];
        first[..3].copy_from_slice(&nodes);
        let mut second = [Node::default(); 8];
        let polygon: &[Node] = if below && above {
            let kept = clip_z(&first[..3], -1., true, &mut second);
            let count = clip_z(&second[..kept], 1., false, &mut first);
            &first[..count]
        } else if below {
            let kept = clip_z(&first[..3], -1., true, &mut second);
            &second[..kept]
        } else {
            let kept = clip_z(&first[..3], 1., false, &mut second);
            &second[..kept]
        };
        for i in 1..polygon.len().saturating_sub(1) {
            self.rasterize_blended(blend, &[polygon[0], polygon[i], polygon[i + 1]]);
        }
    }

    #[cfg(feature = "blend")]
    #[inline(never)]
    fn rasterize_blended<B: crate::Blend>(&mut self, blend: &B, tri: &[Node; 3]) {
        let area = edge(tri[0], tri[1], tri[2].x, tri[2].y);
        if area == 0. {
            return;
        }
        let mut order = [0, 1, 2];
        if area < 0. {
            order.swap(1, 2);
        }
        let area = area.abs();
        let (v0, v1, v2) = (&tri[order[0]], &tri[order[1]], &tri[order[2]]);
        let x_start = clamp_floor_u32(min_f64(min_f64(v0.x, v1.x), v2.x), self.width);
        let x_end = clamp_ceil_u32(max_f64(max_f64(v0.x, v1.x), v2.x), self.width);
        let y_start =
            clamp_floor_u32(min_f64(min_f64(v0.y, v1.y), v2.y), self.height).max(self.strip_top);
        let y_end =
            clamp_ceil_u32(max_f64(max_f64(v0.y, v1.y), v2.y), self.height).min(self.strip_bottom);
        if x_start >= x_end || y_start >= y_end {
            return;
        }
        let top_left = [
            is_top_left(*v1, *v2),
            is_top_left(*v2, *v0),
            is_top_left(*v0, *v1),
        ];
        let mut py = f64::from(y_start) + 0.5;
        for y in y_start..y_end {
            let mut px = f64::from(x_start) + 0.5;
            for x in x_start..x_end {
                let covered = covered_weights(v0, v1, v2, &top_left, px, py);
                px += 1.0;
                let Some(weights) = covered else {
                    continue;
                };
                let index = (y - self.y_offset) as usize * self.stride + x as usize * 4;
                let src = src_from_weights(weights, area, [v0, v1, v2]);
                self.blend_pixel_at(blend, index, src);
            }
            py += 1.0;
        }
    }

    /// Composite one interpolated straight source, in `[0, 1]`
    /// f64 channels, over the stored pixel at `index` under
    /// `blend`. The backdrop straight color is recovered from the
    /// stored bytes in the surface format without a byte
    /// roundtrip, and the premultiplied result rounds once at
    /// the store. A transparent source writes nothing, matching
    /// the straight-format source-over guarantee.
    #[cfg(feature = "blend")]
    pub(crate) fn blend_pixel_at<B: crate::Blend>(
        &mut self,
        blend: &B,
        index: usize,
        src: [f64; 4],
    ) {
        if src[3] <= 0. {
            return;
        }
        let pixel = &mut self.pixels[index..index + 4].as_chunks_mut::<4>().0[0];
        let stored = *pixel;
        let logical = if self.format.swap_rb() {
            [stored[2], stored[1], stored[0], stored[3]]
        } else {
            stored
        };
        let backdrop = if self.format.premultiplied() {
            let alpha = f32::from(logical[3]) / 255.;
            if alpha == 0. {
                [0., 0., 0., 0.]
            } else {
                [
                    (f32::from(logical[0]) / 255. / alpha).clamp(0., 1.),
                    (f32::from(logical[1]) / 255. / alpha).clamp(0., 1.),
                    (f32::from(logical[2]) / 255. / alpha).clamp(0., 1.),
                    alpha,
                ]
            }
        } else {
            logical.map(|c| f32::from(c) / 255.)
        };
        let premult = crate::composite(blend, backdrop, src.map(|c| c as f32));
        *pixel = self.format.store_premultiplied_float(premult);
    }

    /// Rect-pair fill for one loop step over `first` and `second`.
    /// Returns true when the pair was consumed as a rect (the
    /// caller advances two triangles), matching the consumption
    /// decision [`batch_z_steps`] simulates: an empty rect span, a
    /// solid rect, or a gradient rect consumes; anything else
    /// leaves both triangles to the single-triangle path.
    #[inline(always)]
    fn rect_pair_step<const IGNORE_Z: bool>(
        &mut self,
        first: &[Vertex; 3],
        second: &[Vertex; 3],
    ) -> bool {
        // The rect fills write premultiplied RGBA8 directly.
        // Other formats draw both triangles through the
        // converting scalar scan instead.
        if self.format != PixelFormat::Rgba8Premultiplied {
            return false;
        }
        let Some((x_start, x_end, y_start, y_end, color, solid)) =
            rect_span_z::<IGNORE_Z>(first, second, self.width, self.height)
        else {
            return false;
        };
        if x_start >= x_end || y_start >= y_end {
            return true;
        }
        if solid {
            match color[3] {
                255 => {
                    self.fill_stored_span(
                        x_start as usize,
                        x_end as usize,
                        y_start as usize,
                        y_end as usize,
                        color,
                    );
                }
                0 => {}
                _alpha => {
                    for row in y_start.max(self.strip_top)..y_end.min(self.strip_bottom) {
                        let start =
                            (row - self.y_offset) as usize * self.stride + x_start as usize * 4;
                        let end = start + (x_end - x_start) as usize * 4;
                        for pixel in self.pixels[start..end].as_chunks_mut::<4>().0 {
                            blend_over_stored(pixel, color);
                        }
                    }
                }
            }
            return true;
        }
        if let Some(gradient) =
            rect_gradient_span_z(first, second, self.width, self.height, IGNORE_Z)
        {
            self.fill_gradient_rect_span(gradient, first, second);
            return true;
        }
        false
    }

    /// Strip replay of [`Self::draw_batch_z_loop`] over the
    /// simulated steps from [`batch_z_steps`]. A step advances to
    /// the next step's index, so the rect-pair consumption matches
    /// the serial loop exactly for every strip split. Steps whose
    /// triangles cannot touch this strip's rows are skipped
    /// without the rect geometry or triangle setup the serial
    /// loop pays per chunk visit.
    #[cfg(all(feature = "soft", any(feature = "std", feature = "soft-executor")))]
    pub(crate) fn draw_batch_z_steps<const IGNORE_Z: bool>(
        &mut self,
        batch: &Batch,
        steps: &[u32],
    ) {
        let triangles = batch.vertices().as_chunks::<3>().0;
        for (step, &head) in steps.iter().enumerate() {
            let index = head as usize;
            let Some(first) = triangles.get(index) else {
                continue;
            };
            let next = steps
                .get(step + 1)
                .copied()
                .map_or(triangles.len(), |n| n as usize);
            let second = if next == index + 2 {
                triangles.get(index + 1)
            } else {
                None
            };
            let overlaps = |tri: &[Vertex; 3]| {
                tri_rows_overlap(
                    [tri[0].position[1], tri[1].position[1], tri[2].position[1]],
                    self.strip_top,
                    self.strip_bottom,
                    self.height,
                )
            };
            if !overlaps(first) && !second.is_some_and(overlaps) {
                continue;
            }
            match second {
                Some(second) => {
                    // The simulation consumed this pair, so the
                    // step must consume here too. The single-draw
                    // fallback only fires if a future edit breaks
                    // that agreement.
                    if !self.rect_pair_step::<IGNORE_Z>(first, second) {
                        self.draw_triangle_z::<IGNORE_Z>(first);
                    }
                }
                None => self.draw_triangle_z::<IGNORE_Z>(first),
            }
        }
    }

    /// Fill an opaque gradient rect. Horizontal pairs come from
    /// their first row, copied to the rest of the rect below.
    /// Both triangles interpolate the same affine color field, so
    /// every row holds the same bytes and later rows copy the
    /// first. Edge products at covered centers are bounded by
    /// the triangle area itself, since each factor stays within
    /// the span, so general-path weights differ from the exact
    /// affine weights by a few times `2^-53`, under `1e-9` of a
    /// byte after scaling, and this affine evaluation differs
    /// from exact by under `1e-12` of a byte. A channel landing
    /// within `1e-6` of a half-byte boundary marks its column
    /// ambiguous: the column keeps its original destination
    /// pixels in every row and is blended by the general
    /// arithmetic afterwards. Columns are processed in blocks of
    /// 512 so the ambiguous list always fits its stack buffer.
    fn fill_gradient_rect_span(
        &mut self,
        gradient: GradientRect,
        first: &[Vertex; 3],
        second: &[Vertex; 3],
    ) {
        if gradient.8 {
            self.fill_gradient_rows(gradient, first, second);
            return;
        }
        let (x_start, x_end, y_start, y_end, left, right, left_color, right_color, _) = gradient;
        let y_start = y_start.max(self.strip_top);
        let y_end = y_end.min(self.strip_bottom);
        if y_start >= y_end {
            return;
        }
        let from = color01(left_color);
        let to = color01(right_color);
        let span = right - left;
        // Byte-scale affine coefficients per channel. Evaluating
        // base + t * slope with t from the reciprocal differs from
        // the direct formula by about 1e-12 byte, far inside the
        // ambiguity band below, so trusted pixels round identically
        // and band pixels still take the generic repair.
        let inv_span = 1.0 / span;
        let base = [from[0] * 255., from[1] * 255., from[2] * 255.];
        let slope = [
            (to[0] - from[0]) * 255.,
            (to[1] - from[1]) * 255.,
            (to[2] - from[2]) * 255.,
        ];
        let row_start = (y_start - self.y_offset) as usize * self.stride + x_start as usize * 4;
        let tris = [ordered_nodes(first), ordered_nodes(second)];
        let mut ambiguous = [0u32; 512];
        let mut saved = [[0u8; 4]; 512];
        let mut block_start = x_start;
        while block_start < x_end {
            let block_end = (block_start + 512).min(x_end);
            let block_row_start = row_start + (block_start - x_start) as usize * 4;
            let block_row_end = row_start + (block_end - x_start) as usize * 4;
            let mut ambiguous_count = 0usize;
            // Stepped t: at most 512 additions from the direct block
            // start, drifting under about 1e-11 byte in value, far
            // inside the ambiguity band below.
            let mut t = (f64::from(block_start) + 0.5 - left) * inv_span;
            for (offset, pixel) in self.pixels[block_row_start..block_row_end]
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .enumerate()
            {
                let mut color = [0u8; 4];
                let mut hit = false;
                for channel in 0..3 {
                    let value = base[channel] + t * slope[channel];
                    let shifted = value + 0.5;
                    let byte = shifted as u8;
                    // Distance to the nearest integer through the
                    // 2^52 rounding trick: shifted is in [0.5, 255.5]
                    // here, where the add rounds to integer at ulp 1.
                    // Near an integer means near a half-byte boundary.
                    let rounded = shifted + 4503599627370496.0 - 4503599627370496.0;
                    if (shifted - rounded).abs() < 1e-6 {
                        hit = true;
                    }
                    color[channel] = byte;
                }
                t += inv_span;
                if hit {
                    ambiguous[ambiguous_count] = block_start + offset as u32;
                    ambiguous_count += 1;
                    continue;
                }
                color[3] = 255;
                *pixel = color;
            }
            for row in y_start + 1..y_end {
                let dst_base =
                    (row - self.y_offset) as usize * self.stride + block_start as usize * 4;
                if ambiguous_count == 0 {
                    self.pixels
                        .copy_within(block_row_start..block_row_end, dst_base);
                    continue;
                }
                for (i, &col) in ambiguous[..ambiguous_count].iter().enumerate() {
                    let at = dst_base + (col - block_start) as usize * 4;
                    saved[i] = self.pixels[at..at + 4].try_into().unwrap();
                }
                self.pixels
                    .copy_within(block_row_start..block_row_end, dst_base);
                for (i, &col) in ambiguous[..ambiguous_count].iter().enumerate() {
                    let at = dst_base + (col - block_start) as usize * 4;
                    self.pixels[at..at + 4].copy_from_slice(&saved[i]);
                }
            }
            for &col in &ambiguous[..ambiguous_count] {
                for row in y_start..y_end {
                    self.blend_generic_pixel(col, row, &tris);
                }
            }
            block_start = block_end;
        }
    }

    /// Fill an opaque vertical gradient rect one row at a time.
    /// Both triangles interpolate the same affine field along y,
    /// so each row holds one source color. A row with a channel
    /// within `1e-6` of a half-byte boundary is ambiguous: the
    /// general path's interpolated alpha and weight rounding can
    /// land on either side of the boundary, so the row keeps its
    /// original destination pixels here and is blended by the
    /// general arithmetic in `fix_gradient_rows` instead.
    fn fill_gradient_rows(
        &mut self,
        gradient: GradientRect,
        first: &[Vertex; 3],
        second: &[Vertex; 3],
    ) {
        let (x_start, x_end, y_start, y_end, top, bottom, top_color, bottom_color, _) = gradient;
        let y_start = y_start.max(self.strip_top);
        let y_end = y_end.min(self.strip_bottom);
        let from = color01(top_color);
        let to = color01(bottom_color);
        let span = bottom - top;
        let mut ambiguous = [0u32; 64];
        let mut ambiguous_count = 0usize;
        for row in y_start..y_end {
            let py = f64::from(row) + 0.5;
            let t = (py - top) / span;
            let mut color = [0u8; 4];
            let mut row_ambiguous = false;
            for channel in 0..3 {
                let value = (from[channel] + t * (to[channel] - from[channel])) * 255.;
                let shifted = value + 0.5;
                let byte = shifted as u8;
                let rounded = shifted + 4503599627370496.0 - 4503599627370496.0;
                if (shifted - rounded).abs() < 1e-6 {
                    row_ambiguous = true;
                }
                color[channel] = byte;
            }
            if row_ambiguous {
                if ambiguous_count == ambiguous.len() {
                    self.fix_gradient_rows(&ambiguous, x_start, x_end, first, second);
                    ambiguous_count = 0;
                }
                ambiguous[ambiguous_count] = row;
                ambiguous_count += 1;
                continue;
            }
            color[3] = 255;
            self.fill_stored_span(
                x_start as usize,
                x_end as usize,
                row as usize,
                row as usize + 1,
                color,
            );
        }
        if ambiguous_count > 0 {
            self.fix_gradient_rows(&ambiguous[..ambiguous_count], x_start, x_end, first, second);
        }
    }

    /// Blend one pixel through the general path arithmetic over
    /// its current destination bytes, using whichever of the two
    /// ordered triangles covers its center.
    #[inline(never)]
    fn blend_generic_pixel(&mut self, x: u32, y: u32, tris: &[([Node; 3], [bool; 3], f64); 2]) {
        let px = f64::from(x) + 0.5;
        let py = f64::from(y) + 0.5;
        for (nodes, top_left, area) in tris {
            if let Some(w) = covered_weights(&nodes[0], &nodes[1], &nodes[2], top_left, px, py) {
                let index = (y - self.y_offset) as usize * self.stride + x as usize * 4;
                self.blend_gradient_at(index, w, *area, [&nodes[0], &nodes[1], &nodes[2]]);
                break;
            }
        }
    }

    /// Blend ambiguous gradient rows through the general path.
    /// The rows still hold their original destination pixels, so
    /// `blend_gradient_pixel` sees exactly what the general path
    /// would see, including its interpolated alpha.
    fn fix_gradient_rows(
        &mut self,
        rows: &[u32],
        x_start: u32,
        x_end: u32,
        first: &[Vertex; 3],
        second: &[Vertex; 3],
    ) {
        let tris = [ordered_nodes(first), ordered_nodes(second)];
        for &row in rows {
            for x in x_start..x_end {
                self.blend_generic_pixel(x, row, &tris);
            }
        }
    }

    fn draw_composition<const N: usize>(&mut self, scene: &Composition<'_, N>) -> DrawResult {
        let layers = &scene.layers;
        // The depth slice arrives sized by the public wrappers
        // (or test helpers) through `ensure_depth_buffer` before
        // this target exists.
        #[cfg(feature = "soft")]
        let mut depth_needed = false;
        for layer in layers {
            // The soft world kernel composites source-over only.
            // Reject a blended world batch here, before the clear,
            // instead of drawing it with the wrong blend. Flat
            // and backdrop batches take the blended scalar path.
            #[cfg(feature = "blend")]
            match layer {
                Layer::World(batch)
                    if !batch.blend_mode().is_source_over() && !batch.vertices().is_empty() =>
                {
                    return Err(Error::UnsupportedBlend);
                }
                #[cfg(feature = "mesh3d")]
                Layer::WorldView(batch, _)
                    if !batch.blend_mode().is_source_over() && !batch.vertices().is_empty() =>
                {
                    return Err(Error::UnsupportedBlend);
                }
                _ => {}
            }
            #[cfg(feature = "mesh3d")]
            if let Some((view, nonempty)) = (*layer).explicit_view()
                && nonempty
            {
                #[cfg(feature = "soft")]
                match layer {
                    Layer::WorldView(..) => {
                        view.validate().map_err(|_| Error::InvalidCamera)?;
                        depth_needed = true;
                    }
                    #[cfg(all(feature = "textures", feature = "mesh3d"))]
                    Layer::TexturedWorldView(batch, _) => {
                        view.validate().map_err(|_| Error::InvalidCamera)?;
                        self.validate_textures(batch)?;
                        depth_needed = true;
                    }
                    _ => return Err(Error::UnsupportedLayer),
                }
                #[cfg(not(feature = "soft"))]
                {
                    let _ = view;
                    return Err(Error::UnsupportedLayer);
                }
            }
            match layer {
                Layer::Flat(_) | Layer::Backdrop(_) | Layer::Empty => {}
                Layer::World(batch) if batch.vertices().is_empty() => {}
                #[cfg(feature = "soft")]
                Layer::World(_) => {
                    scene.camera.validate()?;
                    depth_needed = true;
                }
                #[cfg(not(feature = "soft"))]
                Layer::World(_) => return Err(Error::UnsupportedLayer),
                #[cfg(feature = "mesh3d")]
                Layer::WorldView(..) => {}
                #[cfg(feature = "mesh3d")]
                Layer::IndexedWorld(mesh, instances, _)
                    if instances.is_empty() || mesh.indices().is_empty() => {}
                #[cfg(feature = "mesh3d")]
                Layer::IndexedWorld(_, _instances, view) => {
                    #[cfg(feature = "soft")]
                    {
                        match view {
                            Some(view) => {
                                view.validate().map_err(|_| Error::InvalidCamera)?;
                            }
                            None => scene.camera.validate()?,
                        }
                        for instance in *_instances {
                            instance.validate()?;
                        }
                        depth_needed = true;
                    }
                    #[cfg(not(feature = "soft"))]
                    {
                        let _ = view;
                        return Err(Error::UnsupportedLayer);
                    }
                }
                #[cfg(feature = "textures")]
                Layer::TexturedFlat(batch) | Layer::TexturedWorld(batch) => {
                    if !batch.vertices().is_empty() {
                        #[cfg(feature = "soft")]
                        {
                            if matches!(layer, Layer::TexturedWorld(_)) {
                                scene.camera.validate()?;
                                depth_needed = true;
                            }
                            self.validate_textures(batch)?;
                        }
                        #[cfg(not(feature = "soft"))]
                        return Err(Error::UnsupportedLayer);
                    }
                }
                #[cfg(all(feature = "textures", feature = "mesh3d"))]
                Layer::TexturedWorldView(..) => {}
            }
        }
        #[cfg(feature = "soft")]
        {
            // Depth minima only feed the backdrop fast path. A
            // composition without a backdrop layer never reads
            // it, so the per-block scans stay off there.
            self.track_depth_min = layers
                .iter()
                .any(|layer| matches!(layer, Layer::Backdrop(_)));
        }
        // The composition clear below fills every pixel before
        // any layer draws, so a deferred color is overwritten.
        // Validation returned above, so error paths keep it.
        self.pending_clear = None;
        #[cfg(all(feature = "soft", any(feature = "std", feature = "soft-executor")))]
        let parallel_ahead =
            self.pool.is_some() && composition_parallel_ahead(scene, self.width, self.height);
        #[cfg(all(feature = "soft", any(feature = "std", feature = "soft-executor")))]
        let cleared = depth_needed && self.dispatch_clear(scene.clear, true, parallel_ahead);
        #[cfg(not(all(feature = "soft", any(feature = "std", feature = "soft-executor"))))]
        let cleared = false;
        if !cleared {
            self.clear(scene.clear);
            #[cfg(feature = "soft")]
            if depth_needed {
                self.depth.fill(1.);
                self.depth_min = 1.;
            }
        }
        #[cfg(all(feature = "soft", any(feature = "std", feature = "soft-executor")))]
        if cleared {
            self.depth_min = 1.;
        }
        for layer in layers {
            match layer {
                Layer::Flat(batch) => self.draw_batch_z::<false>(batch),
                Layer::Backdrop(batch) => {
                    #[cfg(feature = "soft")]
                    {
                        // Without a world layer this composition did
                        // not clear the depth buffer, so stale values
                        // from an earlier composition must not test.
                        // The cleared buffer is all far plane, which
                        // the backdrop passes everywhere.
                        if depth_needed {
                            self.draw_backdrop(batch);
                        } else {
                            self.draw_batch_z::<true>(batch);
                        }
                    }
                    #[cfg(not(feature = "soft"))]
                    self.draw_batch_z::<true>(batch);
                }
                #[cfg(feature = "soft")]
                Layer::World(batch) => {
                    let proj = crate::soft::Projection::Camera(scene.camera);
                    self.draw_world_batch(batch, &proj);
                }
                #[cfg(all(feature = "soft", feature = "mesh3d"))]
                Layer::WorldView(batch, view) => {
                    let proj = crate::soft::Projection::View(**view);
                    self.draw_world_batch(batch, &proj);
                }
                #[cfg(all(feature = "soft", feature = "mesh3d"))]
                Layer::IndexedWorld(mesh, instances, view) => {
                    let owned;
                    let proj = match view {
                        Some(view) => crate::soft::Projection::View(**view),
                        None => {
                            owned = scene.camera.view();
                            crate::soft::Projection::View(owned)
                        }
                    };
                    self.draw_indexed_world(mesh, instances, &proj);
                }
                #[cfg(all(feature = "soft", feature = "textures"))]
                Layer::TexturedFlat(batch) => self.draw_textured_flat(batch),
                #[cfg(all(feature = "soft", feature = "textures"))]
                Layer::TexturedWorld(batch) => {
                    let proj = crate::soft::Projection::Camera(scene.camera);
                    self.draw_textured_world(batch, &proj);
                }
                #[cfg(all(feature = "soft", feature = "textures", feature = "mesh3d"))]
                Layer::TexturedWorldView(batch, view) => {
                    let proj = crate::soft::Projection::View(**view);
                    self.draw_textured_world(batch, &proj);
                }
                _ => {}
            }
        }
        Ok(())
    }

    pub(crate) fn draw_triangle_z<const IGNORE_Z: bool>(&mut self, tri: &[Vertex; 3]) {
        // Flattening Z up front reuses the whole clip and coverage
        // path; only backdrop triangles pay the copy.
        let flattened;
        let tri = if IGNORE_Z {
            flattened = tri.map(|mut vertex| {
                // A non-finite Z stays non-finite and draws nothing,
                // as it does through the GPU matrix multiply.
                if vertex.position[2].is_finite() {
                    vertex.position[2] = 0.;
                }
                vertex
            });
            &flattened
        } else {
            tri
        };
        // Z clipping stays within the original bounds. Strict comparisons
        // keep centers on a top-left edge eligible for coverage.
        let (p0, p1, p2) = (tri[0].position, tri[1].position, tri[2].position);
        if !(p0[0].is_finite()
            && p0[1].is_finite()
            && p0[2].is_finite()
            && p1[0].is_finite()
            && p1[1].is_finite()
            && p1[2].is_finite()
            && p2[0].is_finite()
            && p2[1].is_finite()
            && p2[2].is_finite())
        {
            return;
        }
        let min_x = min_f32(p0[0], min_f32(p1[0], p2[0]));
        let min_y = min_f32(p0[1], min_f32(p1[1], p2[1]));
        let min_z = min_f32(p0[2], min_f32(p1[2], p2[2]));
        let max_x = max_f32(p0[0], max_f32(p1[0], p2[0]));
        let max_y = max_f32(p0[1], max_f32(p1[1], p2[1]));
        let max_z = max_f32(p0[2], max_f32(p1[2], p2[2]));
        if max_z < -1. || min_z > 1. {
            return;
        }
        if f64::from(max_x) < 0.5
            || f64::from(min_x) > f64::from(self.width) - 0.5
            || f64::from(max_y) < 0.5
            || f64::from(min_y) > f64::from(self.height) - 0.5
        {
            return;
        }
        let nodes = core::array::from_fn(|i| Node::from_vertex(&tri[i]));
        // The common case keeps every Z in range and rasterizes in
        // place. Only a triangle that crosses a plane pays for clipping,
        // and only against the planes it crosses. A clipped
        // triangle has at most five vertices, so fixed stack arrays keep
        // the draw free of allocations.
        let below = min_z < -1.;
        let above = max_z > 1.;
        if !below && !above {
            self.rasterize(&nodes);
            return;
        }
        let mut first = [Node::default(); 8];
        first[..3].copy_from_slice(&nodes);
        let mut second = [Node::default(); 8];
        if below && above {
            let kept = clip_z(&first[..3], -1., true, &mut second);
            let count = clip_z(&second[..kept], 1., false, &mut first);
            self.rasterize_polygon(&first[..count]);
        } else if below {
            let kept = clip_z(&first[..3], -1., true, &mut second);
            self.rasterize_polygon(&second[..kept]);
        } else {
            let kept = clip_z(&first[..3], 1., false, &mut second);
            self.rasterize_polygon(&second[..kept]);
        }
    }

    fn rasterize_polygon(&mut self, polygon: &[Node]) {
        for i in 1..polygon.len().saturating_sub(1) {
            self.rasterize(&[polygon[0], polygon[i], polygon[i + 1]]);
        }
    }

    #[inline(never)]
    fn rasterize(&mut self, tri: &[Node; 3]) {
        let area = edge(tri[0], tri[1], tri[2].x, tri[2].y);
        if area == 0. {
            return;
        }
        let mut order = [0, 1, 2];
        if area < 0. {
            order.swap(1, 2);
        }
        let area = area.abs();
        let (v0, v1, v2) = (&tri[order[0]], &tri[order[1]], &tri[order[2]]);
        let min_x = min_f64(min_f64(v0.x, v1.x), v2.x);
        let max_x = max_f64(max_f64(v0.x, v1.x), v2.x);
        let min_y = min_f64(min_f64(v0.y, v1.y), v2.y);
        let max_y = max_f64(max_f64(v0.y, v1.y), v2.y);
        let x_start = clamp_floor_u32(min_x, self.width);
        let x_end = clamp_ceil_u32(max_x, self.width);
        let y_start_raw = clamp_floor_u32(min_y, self.height);
        let y_end_raw = clamp_ceil_u32(max_y, self.height);
        let y_start = y_start_raw.max(self.strip_top);
        let y_end = y_end_raw.min(self.strip_bottom);
        if x_start >= x_end || y_start >= y_end {
            return;
        }
        let top_left = [
            is_top_left(*v1, *v2),
            is_top_left(*v2, *v0),
            is_top_left(*v0, *v1),
        ];
        let span_prod = (max_x - min_x + 1.) * (max_y - min_y + 1.);
        let uniform = uniform_opaque(v0, v1, v2, area, span_prod);
        // Integer blend for one shared color. The guard keeps the f64
        // weights within about 2^-38 of the exact barycentric weights,
        // so with the f32 color within 2^-24 of byte / 255 the f64
        // blend lands within 1e-4 byte of the exact rational value the
        // integer path rounds. That value keeps at least 0.5 / 255
        // byte from every half step. The recovered byte must also
        // reproduce the stored f32 color exactly, which excludes
        // colors interpolated during clipping.
        let uniform_color = uniform_color(tri, uniform, area, span_prod);
        // Stepping keeps byte-identical output only under this guard.
        // Rows at least two pixels wide repay the per-row direct
        // initialization at each row start: narrow gradient strips
        // measured about 1.8x faster stepped than scanned, and
        // four-pixel cells no slower. The ratio keeps each direct
        // f64 weight within about 2^-26 of the exact barycentric
        // weight: edge products stay under span_prod, so their few
        // roundings move a weight by about span_prod * 2^-50 before
        // the division by area. The stepped source then drifts from
        // the direct source by under 2^-19 of full scale over the 128
        // steps before each resync, inside the fixed-point blend's
        // half-step fallback band in rasterize_stepped. Stepped edge
        // values stay within span_prod * 2^-40 of the direct values
        // over the same run, so a stepped weight outside that band
        // has the same sign as the direct weight, and pixels inside
        // the band recompute from the direct edge functions. Only
        // triangles thinner than one part in 2^24 of their box, or
        // one pixel wide, keep the per-pixel scan below.
        let span = Span {
            tri: [*v0, *v1, *v2],
            top_left,
            area,
            span_prod,
            x_start,
            x_end,
            y_start_raw,
            y_end_raw,
            uniform_color,
        };
        // A shared blend color can be reordered once per row. Opaque
        // fills, gradients and SIMD stores below still expect RGBA.
        if self.format != PixelFormat::Rgba8Premultiplied {
            if self.format == PixelFormat::Bgra8Premultiplied
                && uniform_color.is_some()
                && thin_eligible(&span, y_end - y_start)
            {
                self.rasterize_thin(&span, None, y_start, y_end);
            } else {
                self.scan_rows(&span, uniform, y_start, y_end);
            }
            return;
        }
        // Span setup is roughly constant per row while the per-pixel
        // scan grows with row width, so narrow triangles keep the
        // scan below. The threshold is a cost gate, not a coverage one.
        if uniform.is_some() && x_end - x_start >= 8 {
            self.rasterize_thin(&span, uniform, y_start, y_end);
            return;
        }
        #[cfg(feature = "soft")]
        if self.try_rasterize_soft(&span) {
            return;
        }
        // Edge-slope row intervals skip bounding-box pixels outside the
        // triangle. corrected_row_span rechecks each boundary with the
        // exact covered() path and rows off by more than its correction
        // bound fall back to the full row, so coverage matches the scan
        // and the stepped path. Huge coordinates quantize slope bounds
        // far beyond a pixel and would fall back row after row, so the
        // thin gates keep them on the full row.
        if uniform.is_none()
            && uniform_color.is_none()
            && area * 16_777_216. >= span_prod
            && x_end - x_start >= 2
        {
            // Corrected row spans repay their boundary probes
            // when most of the box is waste, or when the row is
            // wide enough that skipping the per-pixel edge
            // stepping inside the span covers the probes. The
            // waste estimate also rejects huge coordinates,
            // whose slope bounds would fall back row after row.
            let row_spans = thin_stepped_eligible(&span, y_end - y_start)
                || (x_end - x_start >= 64 && clipped_waste(&span, y_end - y_start).is_some());
            self.rasterize_stepped(&span, y_start, y_end, row_spans);
            return;
        }
        if uniform.is_none() && thin_eligible(&span, y_end - y_start) {
            self.rasterize_thin(&span, uniform, y_start, y_end);
            return;
        }
        self.scan_rows(&span, uniform, y_start, y_end);
    }

    #[inline]
    fn scan_rows(&mut self, span: &Span, uniform: Option<Color>, y_start: u32, y_end: u32) {
        let (v0, v1, v2) = (&span.tri[0], &span.tri[1], &span.tri[2]);
        let uniform_stored = uniform.map(|color| self.format.store_premultiplied(color));
        let mut py = f64::from(y_start) + 0.5;
        for y in y_start..y_end {
            let mut px = f64::from(span.x_start) + 0.5;
            for x in span.x_start..span.x_end {
                let covered = covered_weights(v0, v1, v2, &span.top_left, px, py);
                px += 1.0;
                let Some(weights) = covered else {
                    continue;
                };
                let index = (y - self.y_offset) as usize * self.stride + x as usize * 4;
                if let Some(color) = uniform_stored {
                    self.pixels[index..index + 4].copy_from_slice(&color);
                    continue;
                }
                if let Some(fg) = span.uniform_color {
                    self.blend_uniform_color_at(index, fg);
                    continue;
                }
                self.blend_gradient_at(index, weights, span.area, [v0, v1, v2]);
            }
            py += 1.0;
        }
    }

    #[inline]
    fn blend_uniform_color_at(&mut self, index: usize, fg: Color) {
        if self.format == PixelFormat::Rgba8Premultiplied {
            let pixel = &mut self.pixels[index..index + 4].as_chunks_mut::<4>().0[0];
            blend_over_stored(pixel, fg);
        } else {
            self.blend_uniform_color_converted(index, fg);
        }
    }

    #[inline(never)]
    fn blend_uniform_color_converted(&mut self, index: usize, fg: Color) {
        let pixel = &mut self.pixels[index..index + 4].as_chunks_mut::<4>().0[0];
        match self.format {
            PixelFormat::Bgra8Premultiplied => {
                let mut logical = self.format.load_premultiplied(*pixel);
                blend_over_stored(&mut logical, fg);
                *pixel = self.format.store_premultiplied(logical);
            }
            _ => blend_over_stored_straight(pixel, color01(fg), self.format.swap_rb()),
        }
    }

    #[inline]
    pub(crate) fn blend_gradient_at(
        &mut self,
        index: usize,
        weights: [f64; 3],
        area: f64,
        nodes: [&Node; 3],
    ) {
        if self.format == PixelFormat::Rgba8Premultiplied {
            let pixel = &mut self.pixels[index..index + 4].as_chunks_mut::<4>().0[0];
            blend_gradient_pixel(pixel, weights, area, nodes);
        } else {
            self.blend_gradient_converted(index, weights, area, nodes);
        }
    }

    #[inline(never)]
    fn blend_gradient_converted(
        &mut self,
        index: usize,
        weights: [f64; 3],
        area: f64,
        nodes: [&Node; 3],
    ) {
        let pixel = &mut self.pixels[index..index + 4].as_chunks_mut::<4>().0[0];
        match self.format {
            PixelFormat::Bgra8Premultiplied => {
                let mut logical = self.format.load_premultiplied(*pixel);
                blend_gradient_pixel(&mut logical, weights, area, nodes);
                *pixel = self.format.store_premultiplied(logical);
            }
            _ => {
                let src = src_from_weights(weights, area, nodes);
                blend_over_stored_straight(pixel, src, self.format.swap_rb());
            }
        }
    }

    #[inline(never)]
    fn rasterize_thin(&mut self, span: &Span, uniform: Option<Color>, y_start: u32, y_end: u32) {
        let (v0, v1, v2) = (&span.tri[0], &span.tri[1], &span.tri[2]);
        let edges = EdgeData::new(&span.tri);
        if edges.slopes.iter().any(|slope| !slope.is_finite()) {
            self.scan_rows(span, uniform, y_start, y_end);
            return;
        }
        for y in y_start..y_end {
            let py = f64::from(y) + 0.5;
            let (start, end) = match corrected_row_span(
                &span.tri,
                &span.top_left,
                &edges,
                span.x_start,
                span.x_end,
                py,
            ) {
                RowSpan::Empty => continue,
                RowSpan::Fallback => {
                    self.scan_rows(span, uniform, y, y + 1);
                    continue;
                }
                RowSpan::Span(start, end) => (start, end),
            };
            if let Some(color) = uniform {
                let row_start = (y - self.y_offset) as usize * self.stride + start as usize * 4;
                let row_end = (y - self.y_offset) as usize * self.stride + end as usize * 4;
                self.pixels[row_start..row_end]
                    .as_chunks_mut::<4>()
                    .0
                    .fill(color);
                continue;
            }
            if let Some(fg) = span.uniform_color {
                let base = (y - self.y_offset) as usize * self.stride;
                let row = &mut self.pixels[base + start as usize * 4..base + end as usize * 4];
                let source = self.format.swapped(fg);
                for pixel in row.as_chunks_mut::<4>().0 {
                    blend_over_stored(pixel, source);
                }
                continue;
            }
            for x in start..end {
                let px = f64::from(x) + 0.5;
                if let Some(weights) = covered_weights(v0, v1, v2, &span.top_left, px, py) {
                    let index = (y - self.y_offset) as usize * self.stride + x as usize * 4;
                    self.blend_gradient_at(index, weights, span.area, [v0, v1, v2]);
                }
            }
        }
    }

    #[inline(never)]
    fn rasterize_stepped(&mut self, span: &Span, y_start: u32, y_end: u32, row_spans: bool) {
        // One shared vertex alpha makes the direct source alpha that
        // same value at every pixel, up to the weight-sum rounding
        // the area guard already bounds, so the stepped source can
        // carry premultiplied RGB and skip the per-pixel product.
        // Clipped fan vertices keep a shared alpha exactly, since
        // interpolation between equal values is exact. A shared
        // alpha of one makes source-over the identity, so the
        // opaque variant also skips loading the destination and
        // writes alpha 255 directly.
        let (v0, v1, v2) = (&span.tri[0], &span.tri[1], &span.tri[2]);
        let top_left = &span.top_left;
        let area = span.area;
        let span_prod = span.span_prod;
        let x_start = span.x_start;
        let x_end = span.x_end;
        let nodes = [v0, v1, v2];
        let constant_alpha = v0.color[3] == v1.color[3] && v1.color[3] == v2.color[3];
        let opaque = constant_alpha && v0.color[3] == 1.;
        let step_w = [v1.y - v2.y, v2.y - v0.y, v0.y - v1.y];
        let w_epsilon = span_prod * (1.0 / 1_099_511_627_776.0);
        let step_src = src_from_weights(step_w, area, nodes);
        // Fixed-point source: RGB in Q16 byte units, alpha as a Q24
        // fraction. Rounding the direct source and each of the at
        // most 128 steps before a resync moves RGB by under 65 Q16
        // units (0.001 byte) and alpha by under 65 Q24 units, which
        // moves a blended byte by under 255 * 65 / 2^24 (0.001 byte).
        // Shift truncation adds under 3 Q16 units, so the integer
        // value stays within 0.002 byte of the direct f64 blend.
        // Pixels whose fraction lands within 256 Q16 units of the
        // half step recompute through the direct f64 path, which
        // keeps every stored byte identical to that path. The area
        // guard bounds each barycentric weight at a bounding-box
        // pixel by about 2^24, so extrapolated sources and steps
        // stay under 2^49 in Q16, far inside i64 even outside the
        // triangle; the blend product only runs on covered pixels,
        // where the source is in range. With a constant alpha the
        // stepped RGB is premultiplied by that alpha instead: the
        // direct alpha differs from it only by the weight-sum
        // rounding above, which moves a blended byte by under
        // 255 * 2^-26, and the premultiplied rounding and drift
        // stay inside the same 65 Q16 units, so the half-step band
        // still decides every rounding. The opaque variant drops
        // the destination term entirely: the direct blend differs
        // from the source by that same weight-sum rounding, and
        // its alpha rounds to 255 from within 255 * 2^-26 of it,
        // so the band still decides every byte.
        let alpha = f64::from(v0.color[3]);
        let premultiply = if constant_alpha { alpha } else { 1. };
        let step_q = [
            (step_src[0] * premultiply * 255. * 65536.).round() as i64,
            (step_src[1] * premultiply * 255. * 65536.).round() as i64,
            (step_src[2] * premultiply * 255. * 65536.).round() as i64,
            if constant_alpha {
                0
            } else {
                (step_src[3] * 16777216.).round() as i64
            },
        ];
        let to_q = |src: [f64; 4]| {
            [
                (src[0] * premultiply * 255. * 65536.).round() as i64,
                (src[1] * premultiply * 255. * 65536.).round() as i64,
                (src[2] * premultiply * 255. * 65536.).round() as i64,
                if constant_alpha {
                    (alpha * 16777216.).round() as i64
                } else {
                    (src[3] * 16777216.).round() as i64
                },
            ]
        };
        // A spanned row starts stepping from its corrected interval,
        // whose boundary pixels corrected_row_span rechecked with
        // the exact covered() path, so every pixel in the interval
        // is covered and the edge weights need no stepping there.
        // The first pixel is a direct evaluation and the 128-step
        // resync below still bounds every stepped run, so the
        // stepped values keep the same error band as a run from the
        // box edge. A row whose interval guess falls back steps the
        // full box row with the edge weights, as before.
        let edges = if row_spans {
            let data = EdgeData::new(&span.tri);
            if data.slopes.iter().all(|slope| slope.is_finite()) {
                Some(data)
            } else {
                None
            }
        } else {
            None
        };
        for y in y_start..y_end {
            let py = f64::from(y) + 0.5;
            let (row_start, row_end, spanned) = match &edges {
                Some(data) => {
                    match corrected_row_span(&span.tri, top_left, data, x_start, x_end, py) {
                        RowSpan::Empty => continue,
                        RowSpan::Fallback => (x_start, x_end, false),
                        RowSpan::Span(start, end) => (start, end, true),
                    }
                }
                None => (x_start, x_end, false),
            };
            let px0 = f64::from(row_start) + 0.5;
            let (mut w, src) = direct_at(v0, v1, v2, px0, py, area);
            let mut src_q = to_q(src);
            let mut steps = 0u32;
            let row_base = (y - self.y_offset) as usize * self.stride;
            for x in row_start..row_end {
                if steps >= 128
                    || (!spanned
                        && (w[0].abs() <= w_epsilon
                            || w[1].abs() <= w_epsilon
                            || w[2].abs() <= w_epsilon))
                {
                    let px = f64::from(x) + 0.5;
                    let (direct_w, direct_src) = direct_at(v0, v1, v2, px, py, area);
                    w = direct_w;
                    src_q = to_q(direct_src);
                    steps = 0;
                }
                let inside = spanned
                    || ((w[0] > 0. || (w[0] == 0. && top_left[0]))
                        && (w[1] > 0. || (w[1] == 0. && top_left[1]))
                        && (w[2] > 0. || (w[2] == 0. && top_left[2])));
                if inside {
                    let index = row_base + x as usize * 4;
                    let pixel = &mut self.pixels[index..index + 4].as_chunks_mut::<4>().0[0];
                    let alpha_q = src_q[3];
                    let rest_q = 16777216 - alpha_q;
                    let mut out = [0u8; 4];
                    let mut fallback = false;
                    for channel in 0..3 {
                        let source = if constant_alpha {
                            src_q[channel]
                        } else {
                            (src_q[channel] * alpha_q) >> 24
                        };
                        let value = if opaque {
                            source
                        } else {
                            source + ((i64::from(pixel[channel]) * rest_q) >> 8)
                        };
                        let value = value.clamp(0, 255 << 16);
                        if ((value & 0xffff) - 32768).abs() < 256 {
                            fallback = true;
                        }
                        out[channel] = ((value + 32768) >> 16) as u8;
                    }
                    if opaque {
                        out[3] = 255;
                    } else {
                        let dst_alpha = i64::from(pixel[3]);
                        let value = ((alpha_q * 255) >> 8) + ((dst_alpha * rest_q) >> 8);
                        let value = value.clamp(0, 255 << 16);
                        if ((value & 0xffff) - 32768).abs() < 256 {
                            fallback = true;
                        }
                        out[3] = ((value + 32768) >> 16) as u8;
                    }
                    if fallback {
                        let px = f64::from(x) + 0.5;
                        let (direct_w, src) = direct_at(v0, v1, v2, px, py, area);
                        w = direct_w;
                        src_q = to_q(src);
                        steps = 0;
                        let alpha = src[3];
                        let rest = 1. - alpha;
                        for (channel, &source) in src[..3].iter().enumerate() {
                            let dst = byte_to_f64(pixel[channel]);
                            let blended = (source * alpha + dst * rest).clamp(0., 1.);
                            out[channel] = (blended * 255. + 0.5) as u8;
                        }
                        let dst_alpha = byte_to_f64(pixel[3]);
                        let blended = (alpha + dst_alpha * rest).clamp(0., 1.);
                        out[3] = (blended * 255. + 0.5) as u8;
                    }
                    *pixel = out;
                }
                if !spanned {
                    for i in 0..3 {
                        w[i] += step_w[i];
                    }
                }
                for channel in 0..4 {
                    src_q[channel] += step_q[channel];
                }
                steps += 1;
            }
        }
    }
}

/// Nodes of one vertex triangle in rasterize winding order with
/// their top-left flags and doubled area, for exact per-pixel
/// recomputation outside the rasterizer dispatch.
pub(crate) fn ordered_nodes(tri: &[Vertex; 3]) -> ([Node; 3], [bool; 3], f64) {
    let mut nodes = core::array::from_fn(|i| Node::from_vertex(&tri[i]));
    let area = edge(nodes[0], nodes[1], nodes[2].x, nodes[2].y);
    if area < 0. {
        nodes.swap(1, 2);
    }
    let area = area.abs();
    let top_left = [
        is_top_left(nodes[1], nodes[2]),
        is_top_left(nodes[2], nodes[0]),
        is_top_left(nodes[0], nodes[1]),
    ];
    (nodes, top_left, area)
}

#[inline(never)]
pub(crate) fn direct_at(
    v0: &Node,
    v1: &Node,
    v2: &Node,
    px: f64,
    py: f64,
    area: f64,
) -> ([f64; 3], [f64; 4]) {
    let w = [
        edge(*v1, *v2, px, py),
        edge(*v2, *v0, px, py),
        edge(*v0, *v1, px, py),
    ];
    (w, src_from_weights(w, area, [v0, v1, v2]))
}

#[inline]
pub(crate) fn blend_gradient_pixel(
    pixel: &mut [u8; 4],
    weights: [f64; 3],
    area: f64,
    nodes: [&Node; 3],
) {
    let src = src_from_weights(weights, area, nodes);
    let alpha = src[3];
    let rest = 1. - alpha;
    // Stored destination bytes are premultiplied. Source color
    // scales by its own alpha before the over step, and result
    // alpha accumulates instead of scaling.
    for (channel, &source) in src[..3].iter().enumerate() {
        let dst = byte_to_f64(pixel[channel]);
        let blended = (source * alpha + dst * rest).clamp(0., 1.);
        pixel[channel] = (blended * 255. + 0.5) as u8;
    }
    let dst_alpha = byte_to_f64(pixel[3]);
    let blended = (alpha + dst_alpha * rest).clamp(0., 1.);
    pixel[3] = (blended * 255. + 0.5) as u8;
}

#[inline]
pub(crate) fn src_from_weights(w: [f64; 3], area: f64, nodes: [&Node; 3]) -> [f64; 4] {
    let weights = [w[0] / area, w[1] / area, w[2] / area];
    let mut src = [0.; 4];
    for (weight, node) in weights.iter().zip(nodes) {
        for (channel, value) in src.iter_mut().zip(node.color) {
            *channel += weight * f64::from(value);
        }
    }
    src
}

/// Ordered triangle, top-left flags, area and clamped row bounds
/// for one fill. `uniform_color` selects the per-pixel shortcut,
/// and `span_prod` feeds the waste estimates.
#[derive(Clone, Copy)]
pub(crate) struct Span {
    pub(crate) tri: [Node; 3],
    pub(crate) top_left: [bool; 3],
    pub(crate) area: f64,
    pub(crate) span_prod: f64,
    pub(crate) x_start: u32,
    pub(crate) x_end: u32,
    /// Raw clamped row bounds before the strip intersection
    /// the scalar walk applies. The soft plan builder needs
    /// the unclamped bounds it would compute itself.
    #[allow(dead_code)]
    pub(crate) y_start_raw: u32,
    #[allow(dead_code)]
    pub(crate) y_end_raw: u32,
    pub(crate) uniform_color: Option<Color>,
}

/// The three edges of an ordered triangle with each edge slope `dx/dy`
/// and rise. Horizontal edges keep a zero slope and are handled by
/// their exact constant weight in `corrected_row_span`. Each margin
/// bounds how far a covered pixel center can sit outside that edge's
/// computed row bound. The slope, product and sum roundings move the
/// bound by a few ulps of `|a.x|` and `|slope| * (y_span + 1)`, since
/// a row center sits within `y_span + 1` of either endpoint, and the
/// f64 edge weight can disagree with the exact sign only within a few
/// ulps of the span product, which the rise turns into a displacement
/// of a few ulps of `span_prod / |dy|`. The `2^-44` factor, 512 ulps,
/// keeps both far under the margin, and the epsilon floor covers
/// subnormal-scale absolute errors. Pixel centers and top-left ties
/// need no extra pixel: the use sites shift bounds by the half pixel
/// to center coordinates, and a center exactly on a bound sits inside
/// the margin. A huge or non-finite margin never proves a row
/// empty.
#[derive(Clone, Copy)]
struct EdgeData {
    edges: [(Node, Node); 3],
    slopes: [f64; 3],
    margins: [f64; 3],
    dys: [f64; 3],
}

impl EdgeData {
    fn new(tri: &[Node; 3]) -> Self {
        let edges = [(tri[1], tri[2]), (tri[2], tri[0]), (tri[0], tri[1])];
        let x_span = tri[0].x.max(tri[1].x).max(tri[2].x) - tri[0].x.min(tri[1].x).min(tri[2].x);
        let y_span = tri[0].y.max(tri[1].y).max(tri[2].y) - tri[0].y.min(tri[1].y).min(tri[2].y);
        let span_prod = (x_span + 1.) * (y_span + 1.);
        let mut slopes = [0.; 3];
        let mut margins = [f64::INFINITY; 3];
        let mut dys = [0.; 3];
        for (((slope, margin), stored_dy), &(a, b)) in slopes
            .iter_mut()
            .zip(&mut margins)
            .zip(&mut dys)
            .zip(&edges)
        {
            let dy = b.y - a.y;
            *stored_dy = dy;
            if dy != 0. {
                *slope = (b.x - a.x) / dy;
                *margin = (a.x.abs() + slope.abs() * (y_span + 1.) + span_prod / dy.abs())
                    * (1. / 17_592_186_044_416.)
                    + f64::EPSILON;
            }
        }
        Self {
            edges,
            slopes,
            margins,
            dys,
        }
    }
}

enum RowSpan {
    Empty,
    Fallback,
    Span(u32, u32),
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Node {
    pub(crate) x: f64,
    pub(crate) y: f64,
    pub(crate) z: f64,
    pub(crate) color: [f32; 4],
}

impl Node {
    /// Rasterizer node of one vertex, with straight f32 color channels.
    #[inline]
    fn from_vertex(vertex: &Vertex) -> Self {
        let [x, y, z] = vertex.position;
        Self {
            x: f64::from(x),
            y: f64::from(y),
            z: f64::from(z),
            color: vertex.color.map(|c| f32::from(c) / 255.),
        }
    }
}

// Bounds at the call sites are ordered and finite (0 and a u32 extent, or
// a row start and end), so this matches f64::clamp on every reachable
// value without pulling in clamp's panic formatting.
const BYTE_TO_F64: [f64; 256] = {
    let mut table = [0.0; 256];
    let mut i = 0;
    while i < 256 {
        table[i] = i as f64 / 255.0;
        i += 1;
    }
    table
};

#[inline]
fn byte_to_f64(byte: u8) -> f64 {
    BYTE_TO_F64[byte as usize]
}

/// Min and max for operands already known finite, where the
/// `f32::min`/`max` NaN handling cannot trigger. The sign of a zero
/// result can differ from `f32::min`/`max`; every call site here
/// only compares or casts the result, where zero sign is invisible.
#[inline]
fn min_f32(a: f32, b: f32) -> f32 {
    if b < a { b } else { a }
}

#[inline]
fn max_f32(a: f32, b: f32) -> f32 {
    if b > a { b } else { a }
}

/// Rasterize bounds over node coordinates, which are finite on
/// every path here: inputs pass the finite check in
/// `draw_triangle_z`, and clipped crossings mix endpoints with a
/// factor in `[0, 1]`. Zero-sign differences from `f64::min`/`max`
/// are invisible to the clamp casts that consume the bounds.
#[inline]
fn min_f64(a: f64, b: f64) -> f64 {
    if b < a { b } else { a }
}

#[inline]
fn max_f64(a: f64, b: f64) -> f64 {
    if b > a { b } else { a }
}

#[inline]
fn clamp_f64(value: f64, min: f64, max: f64) -> f64 {
    if value < min {
        min
    } else if value > max {
        max
    } else {
        value
    }
}

/// Floor and ceiling through truncation. `trunc` lowers to a
/// single hardware instruction on the targets this crate runs
/// on, unlike the software `floor`/`ceil` the no-std build
/// routes through `float.rs`. The adjustment is exact for every
/// finite value, and both return the value itself at infinities.
#[inline]
fn trunc_f64(value: f64) -> f64 {
    // Values at or past 2^52 are already integer-valued, and the
    // cast is exact below that, so this matches `trunc` on every
    // finite input the callers pass.
    if value.is_nan() || value.abs() >= 4503599627370496. {
        value
    } else {
        value as i64 as f64
    }
}

#[inline]
fn floor_f64(value: f64) -> f64 {
    let truncated = trunc_f64(value);
    if value < 0. && value != truncated {
        truncated - 1.
    } else {
        truncated
    }
}

#[inline]
fn ceil_f64(value: f64) -> f64 {
    let truncated = trunc_f64(value);
    if value > 0. && value != truncated {
        truncated + 1.
    } else {
        truncated
    }
}

/// `floor(value)` clamped to `0..=max` as an index. Negative
/// values clamp to zero either way, so truncation matches floor
/// after the clamp.
#[inline]
pub(crate) fn clamp_floor_u32(value: f64, max: u32) -> u32 {
    (value as u32).min(max)
}

/// `ceil(value)` clamped to `0..=max` as an index.
#[inline]
pub(crate) fn clamp_ceil_u32(value: f64, max: u32) -> u32 {
    let truncated = value as u32;
    if truncated >= max {
        max
    } else {
        truncated + u32::from(value > f64::from(truncated))
    }
}

/// The slope intersection for a row is only a starting guess. Each
/// boundary pixel is rechecked with `covered`, which is monotone along
/// a row, and a guess more than a few pixels off falls back to the
/// per-pixel scan, so span coverage matches the scan exactly even
/// where slope rounding is large. A horizontal edge weight is the
/// same for every pixel in the row, so excluding it proves the row
/// empty without a scan. A sub-pixel interval whose margin window
/// holds no pixel center proves the row empty the same way, before
/// any boundary guess is computed; an interval at least one pixel
/// wide always holds a center, so it skips that proof. An interval
/// guess that comes out empty or
/// narrow with both ends uncovered is settled the same way: the
/// edge margins bound where a covered center could still sit, so
/// probing that bounded window with `covered` either finds the span
/// or proves the row empty instead of scanning the whole row. Rows
/// whose margins are too large to bound the window keep the scan.
#[inline(never)]
fn corrected_row_span(
    tri: &[Node; 3],
    top_left: &[bool; 3],
    edges: &EdgeData,
    x_start: u32,
    x_end: u32,
    py: f64,
) -> RowSpan {
    let (v0, v1, v2) = (&tri[0], &tri[1], &tri[2]);
    const MAX_CORRECTION: u32 = 8;
    let mut lower = f64::NEG_INFINITY;
    let mut lower_margin = 0.;
    let mut upper = f64::INFINITY;
    let mut upper_margin = 0.;
    let mut bounds = [0.; 3];
    for (i, &(a, b)) in edges.edges.iter().enumerate() {
        let dy = edges.dys[i];
        if dy == 0. {
            let w = edge(a, b, a.x, py);
            if w < 0. || (w == 0. && !top_left[i]) {
                return RowSpan::Empty;
            }
            continue;
        }
        let bound = a.x + edges.slopes[i] * (py - a.y);
        if bound.is_nan() {
            return RowSpan::Fallback;
        }
        bounds[i] = bound;
        if dy < 0. {
            if bound > lower {
                lower = bound;
                lower_margin = edges.margins[i];
            }
        } else if bound < upper {
            upper = bound;
            upper_margin = edges.margins[i];
        }
    }
    if upper - lower < 1.
        && ceil_f64(lower - lower_margin - 0.5) > floor_f64(upper + upper_margin - 0.5)
    {
        return RowSpan::Empty;
    }
    let mut start = x_start;
    let mut end = x_end;
    for i in 0..3 {
        let dy = edges.dys[i];
        if dy == 0. {
            continue;
        }
        let shifted = bounds[i] - 0.5;
        if dy < 0. {
            let edge_start = if top_left[i] {
                ceil_f64(shifted)
            } else {
                floor_f64(shifted) + 1.
            };
            let edge_start = clamp_f64(edge_start, f64::from(x_start), f64::from(x_end)) as u32;
            if edge_start > start {
                start = edge_start;
            }
        } else {
            let edge_end = if top_left[i] {
                floor_f64(shifted) + 1.
            } else {
                ceil_f64(shifted)
            };
            let edge_end = clamp_f64(edge_end, f64::from(x_start), f64::from(x_end)) as u32;
            if edge_end < end {
                end = edge_end;
            }
        }
    }
    let inside = |x: u32| covered(v0, v1, v2, top_left, f64::from(x) + 0.5, py);
    let mut start_covered = start < end && inside(start);
    // A covered center sits at or past `lower - lower_margin` and at
    // or before `upper + upper_margin`, so when the guess is empty,
    // or narrow with both ends uncovered, only the centers in that
    // window can be covered. Small margins keep the window to a few
    // dozen probes; an empty window proves the row empty outright,
    // which also covers intervals lying wholly outside the box.
    if start >= end || (end - start <= 32 && !start_covered && !inside(end - 1)) {
        if lower_margin > 16. || upper_margin > 16. {
            if start >= end {
                return RowSpan::Fallback;
            }
        } else {
            let lo = clamp_f64(
                ceil_f64(lower - lower_margin - 0.5),
                f64::from(x_start),
                f64::from(x_end),
            ) as u32;
            let hi = clamp_f64(
                floor_f64(upper + upper_margin - 0.5) + 1.,
                f64::from(x_start),
                f64::from(x_end),
            ) as u32;
            let mut found = None;
            for x in lo..hi {
                if inside(x) {
                    match found {
                        None => found = Some((x, x + 1)),
                        Some((_, ref mut last)) => *last = x + 1,
                    }
                }
            }
            let Some((first, last)) = found else {
                return RowSpan::Empty;
            };
            start = first;
            start_covered = true;
            end = last;
        }
    }
    let mut steps = 0u32;
    while start > x_start && inside(start - 1) {
        start -= 1;
        start_covered = true;
        steps += 1;
        if steps > MAX_CORRECTION {
            return RowSpan::Fallback;
        }
    }
    while !start_covered {
        start += 1;
        steps += 1;
        if start >= x_end || steps > MAX_CORRECTION {
            return RowSpan::Fallback;
        }
        start_covered = inside(start);
    }
    end = end.max(start + 1);
    while end < x_end && inside(end) {
        end += 1;
        steps += 1;
        if steps > MAX_CORRECTION {
            return RowSpan::Fallback;
        }
    }
    while end > start + 1 && !inside(end - 1) {
        end -= 1;
        steps += 1;
        if steps > MAX_CORRECTION {
            return RowSpan::Fallback;
        }
    }
    RowSpan::Span(start, end)
}

/// Estimated wasted and covered pixels in the clipped box, scaling
/// the unclipped waste fraction to that box. Coordinates past `1e15`
/// quantize slope bounds far beyond a pixel, so they return `None`
/// and keep the full row instead of falling back row after row.
#[inline]
fn clipped_waste(span: &Span, clipped_height: u32) -> Option<(f64, f64)> {
    let span_prod = span.span_prod;
    if !(span_prod > 0. && span_prod.is_finite() && span.area.is_finite()) {
        return None;
    }
    let magnitude = span.tri[0]
        .x
        .abs()
        .max(span.tri[1].x.abs())
        .max(span.tri[2].x.abs())
        .max(span.tri[0].y.abs())
        .max(span.tri[1].y.abs())
        .max(span.tri[2].y.abs());
    if magnitude > 1e15 {
        return None;
    }
    let clipped_width = span.x_end - span.x_start;
    let clipped = f64::from(clipped_width) * f64::from(clipped_height);
    let covered = (span.area * 0.5).min(span_prod);
    let wasted = clipped * (1. - covered / span_prod).clamp(0., 1.);
    Some((wasted, clipped - wasted))
}

/// Waste gate for replacing the per-pixel scan. Slope setup is three
/// divisions per triangle and each row pays a few boundary probes, so
/// the estimate must clear eight scan pixels per row plus a margin.
#[inline]
fn thin_eligible(span: &Span, clipped_height: u32) -> bool {
    clipped_waste(span, clipped_height)
        .is_some_and(|(wasted, _)| wasted > f64::from(clipped_height) * 8. + 64.)
}

/// Waste gate for replacing stepped rows. A stepped uncovered pixel
/// is only a few adds, so the interval must skip far more than the
/// probes cost per row and most of the box must be waste. Fat
/// triangles keep the full stepped rows.
#[inline]
fn thin_stepped_eligible(span: &Span, clipped_height: u32) -> bool {
    clipped_waste(span, clipped_height).is_some_and(|(wasted, covered)| {
        wasted > f64::from(clipped_height) * 32. + 64. && wasted > covered * 4.
    })
}

#[inline(never)]
fn covered(v0: &Node, v1: &Node, v2: &Node, top_left: &[bool; 3], px: f64, py: f64) -> bool {
    covered_weights(v0, v1, v2, top_left, px, py).is_some()
}

/// Edge weights for a covered pixel center, or `None` outside.
/// Evaluates the same edge functions in the same order as a direct
/// per-pixel computation, so coverage and ties match exactly.
#[inline]
pub(crate) fn covered_weights(
    v0: &Node,
    v1: &Node,
    v2: &Node,
    top_left: &[bool; 3],
    px: f64,
    py: f64,
) -> Option<[f64; 3]> {
    // Sequential checks skip the remaining edge products for the
    // outside pixels that dominate bounding-box scans. The positive
    // form keeps NaN weights outside, as the combined test did.
    let w0 = edge(*v1, *v2, px, py);
    if !(w0 > 0. || (w0 == 0. && top_left[0])) {
        return None;
    }
    let w1 = edge(*v2, *v0, px, py);
    if !(w1 > 0. || (w1 == 0. && top_left[1])) {
        return None;
    }
    let w2 = edge(*v0, *v1, px, py);
    if !(w2 > 0. || (w2 == 0. && top_left[2])) {
        return None;
    }
    Some([w0, w1, w2])
}

/// Geometry of a rect pair: six vertices on the four corners of
/// an axis-aligned rectangle, split by either diagonal in either
/// winding, with agreeing colors where the triangles share a
/// corner. The top-left rule in `rasterize` covers a center on the
/// left and top edges and not on the right or bottom, so the
/// covered columns are the centers in `[left, right)` and the rows
/// are the centers in `[top, bottom)` regardless of the diagonal,
/// since the two triangles partition the rectangle. Zero and
/// negative sizes stay on the general path. Validation checks
/// positions and the offscreen cull before the depth checks, so a
/// culled pair, the common case in spread decks, exits before the
/// wider checks with an empty span.
///
/// Eligibility mirrors `uniform_opaque` below. With the same ratio
/// bound, the f64 weights of each triangle sum to one closely
/// enough that the blended byte stays within about `2e-5` of the
/// uniform f64 result. The integer result in the rect fill can sit
/// as little as `0.5 / 255` of a byte from a rounding boundary, so
/// that margin keeps the rounding the same. A pair too thin for
/// the ratio keeps the general path.
///
/// A macro so the solid span keeps the original inline tuple path
/// in the batch loop while the cold gradient span reuses the same
/// checks without a second copy in source. The result carries the
/// span, the four edges and the four corner colors in
/// top-left, top-right, bottom-left, bottom-right order.
macro_rules! rect_pair_geometry {
    ($first:expr, $second:expr, $width:expr, $height:expr, $ignore_z:expr) => {{
        'rect_pair_geometry: {
            let first = $first;
            let second = $second;
            let width = $width;
            let height = $height;
            let [x, y, z] = first[0].position;
            let [right, top, z1] = first[1].position;
            let [right2, bottom, z2] = first[2].position;
            let [x3, y3, z3] = second[0].position;
            let [x4, y4, z4] = second[1].position;
            let [x5, y5, z5] = second[2].position;
            // The canonical emission `Batch::rect` produces keeps
            // the original cheap checks. Anything else pays for
            // corner classification, which rejects most non-rect
            // pairs on the distinct-coordinate counts alone.
            let (left_f, right_f, top_f, bottom_f, corner_colors) = if top == y
                && right2 == right
                && x3 == x
                && y3 == y
                && x4 == right
                && y4 == bottom
                && x5 == x
                && y5 == bottom
                && right > x
                && bottom > y
                && second[0].color == first[0].color
                && second[1].color == first[2].color
            {
                (
                    x,
                    right,
                    y,
                    bottom,
                    [
                        first[0].color,
                        first[1].color,
                        second[2].color,
                        first[2].color,
                    ],
                )
            } else {
                // Cheap certain-reject before classification: a rect
                // pair has at most two distinct x and two distinct y
                // coordinates among its six vertices. Anything else
                // cannot be a rect pair, whatever the colors say.
                let x2 = if right != x {
                    right
                } else if right2 != x {
                    right2
                } else if x3 != x {
                    x3
                } else if x4 != x {
                    x4
                } else {
                    x5
                };
                let y2 = if top != y {
                    top
                } else if bottom != y {
                    bottom
                } else if y3 != y {
                    y3
                } else if y4 != y {
                    y4
                } else {
                    y5
                };
                if !((right2 == x || right2 == x2)
                    && (x3 == x || x3 == x2)
                    && (x4 == x || x4 == x2)
                    && (x5 == x || x5 == x2)
                    && (top == y || top == y2)
                    && (bottom == y || bottom == y2)
                    && (y3 == y || y3 == y2)
                    && (y4 == y || y4 == y2)
                    && (y5 == y || y5 == y2))
                {
                    break 'rect_pair_geometry None;
                }
                let Some(classified) = rect_corners(first, second) else {
                    break 'rect_pair_geometry None;
                };
                classified
            };
            let left = f64::from(left_f);
            let right_edge = f64::from(right_f);
            let top_edge = f64::from(top_f);
            let bottom_edge = f64::from(bottom_f);
            let [top_left, top_right, bottom_left, bottom_right] = corner_colors;
            if right_edge <= 0.5
                || bottom_edge <= 0.5
                || left > f64::from(width) - 0.5
                || top_edge > f64::from(height) - 0.5
            {
                break 'rect_pair_geometry Some((
                    0,
                    0,
                    0,
                    0,
                    left,
                    right_edge,
                    top_edge,
                    bottom_edge,
                    top_left,
                    top_right,
                    bottom_left,
                    bottom_right,
                ));
            }
            let zs = [z, z1, z2, z3, z4, z5];
            if $ignore_z {
                if !zs.iter().all(|z| z.is_finite()) {
                    break 'rect_pair_geometry None;
                }
            } else if zs.iter().any(|z| *z != 0.) {
                break 'rect_pair_geometry None;
            }
            if !left.is_finite()
                || !right_edge.is_finite()
                || !top_edge.is_finite()
                || !bottom_edge.is_finite()
            {
                break 'rect_pair_geometry None;
            }
            let x_span = right_edge - left;
            let y_span = bottom_edge - top_edge;
            if x_span * y_span * 1_048_576. < (x_span + 1.) * (y_span + 1.) {
                break 'rect_pair_geometry None;
            }
            Some((
                clamp_ceil_u32(left - 0.5, width),
                clamp_ceil_u32(right_edge - 0.5, width),
                clamp_ceil_u32(top_edge - 0.5, height),
                clamp_ceil_u32(bottom_edge - 0.5, height),
                left,
                right_edge,
                top_edge,
                bottom_edge,
                top_left,
                top_right,
                bottom_left,
                bottom_right,
            ))
        }
    }};
}

/// Corner classification for a non-canonical rect pair: edges
/// plus corner colors in top-left, top-right, bottom-left,
/// bottom-right order, when the six vertices are the corners of
/// an axis-aligned rectangle split by either diagonal with
/// agreeing colors on shared corners. Kept out of the macro so
/// the generic solid span stays small in downstream metadata.
#[inline(never)]
fn rect_corners(
    first: &[Vertex; 3],
    second: &[Vertex; 3],
) -> Option<(f32, f32, f32, f32, [Color; 4])> {
    let xs = [
        first[0].position[0],
        first[1].position[0],
        first[2].position[0],
        second[0].position[0],
        second[1].position[0],
        second[2].position[0],
    ];
    let ys = [
        first[0].position[1],
        first[1].position[1],
        first[2].position[1],
        second[0].position[1],
        second[1].position[1],
        second[2].position[1],
    ];
    let left = xs.iter().copied().fold(xs[0], f32::min);
    let right = xs.iter().copied().fold(xs[0], f32::max);
    let top = ys.iter().copied().fold(ys[0], f32::min);
    let bottom = ys.iter().copied().fold(ys[0], f32::max);
    if !(left < right && top < bottom) {
        return None;
    }
    let verts = [
        first[0], first[1], first[2], second[0], second[1], second[2],
    ];
    let mut colors: [Option<Color>; 4] = [None; 4];
    let mut triangle_corners = [0u8; 2];
    for (index, vertex) in verts.iter().enumerate() {
        let cx = if vertex.position[0] == left {
            0
        } else if vertex.position[0] == right {
            1
        } else {
            return None;
        };
        let cy = if vertex.position[1] == top {
            0
        } else if vertex.position[1] == bottom {
            2
        } else {
            return None;
        };
        let corner = cx + cy;
        triangle_corners[index / 3] |= 1 << corner;
        match colors[corner] {
            None => colors[corner] = Some(vertex.color),
            Some(color) if color == vertex.color => {}
            Some(_) => return None,
        }
    }
    let shared = triangle_corners[0] & triangle_corners[1];
    if triangle_corners[0].count_ones() != 3
        || triangle_corners[1].count_ones() != 3
        || triangle_corners[0] | triangle_corners[1] != 0b1111
        || (shared != 0b1001 && shared != 0b0110)
    {
        return None;
    }
    // The union check above puts a color in every slot.
    let classified = colors.map(|color| color.unwrap());
    Some((left, right, top, bottom, classified))
}

/// Conservative row-overlap test for a flat or backdrop
/// triangle from its screen-space vertex Y values. Runners
/// that visit every entry per chunk skip the triangles a chunk
/// cannot touch instead of paying their full setup per visit.
/// Non-finite coordinates never skip: the draw paths own the
/// exact handling of those.
#[cfg(all(feature = "soft", any(feature = "std", feature = "soft-executor")))]
pub(crate) fn tri_rows_overlap(ys: [f32; 3], top: u32, bottom: u32, height: u32) -> bool {
    if !ys.iter().all(|y| y.is_finite()) {
        return true;
    }
    let lo = clamp_floor_u32(
        ys.iter()
            .copied()
            .map(f64::from)
            .fold(f64::INFINITY, f64::min),
        height,
    );
    let hi = clamp_ceil_u32(
        ys.iter()
            .copied()
            .map(f64::from)
            .fold(f64::NEG_INFINITY, f64::max),
        height,
    );
    lo < bottom && hi > top
}

/// The solid span of a rect pair. An empty span keeps the first
/// corner color, matching the culled-pair return the geometry
/// checks produced before the color scan.
#[inline]
pub(crate) fn rect_span_z<const IGNORE_Z: bool>(
    first: &[Vertex; 3],
    second: &[Vertex; 3],
    width: u32,
    height: u32,
) -> Option<(u32, u32, u32, u32, Color, bool)> {
    let (
        x_start,
        x_end,
        y_start,
        y_end,
        _,
        _,
        _,
        _,
        top_left,
        top_right,
        bottom_left,
        bottom_right,
    ) = rect_pair_geometry!(first, second, width, height, IGNORE_Z)?;
    let solid = top_left == top_right && top_right == bottom_left && bottom_left == bottom_right;
    // Geometry matched. The flag tells the caller whether the
    // span is already filled solid or still needs the gradient
    // selector, so non-rect pairs pay the geometry checks once.
    Some((x_start, x_end, y_start, y_end, top_left, solid))
}

/// Covered span, gradient-axis edges and edge colors of a gradient
/// rect pair. The edge pair runs along the gradient axis: left and
/// right for a horizontal gradient, top and bottom for a vertical
/// one, which the trailing flag selects.
type GradientRect = (u32, u32, u32, u32, f64, f64, Color, Color, bool);

/// The horizontal-gradient span of a rect pair: one opaque color
/// at both left corners and a different one at both right corners.
/// Pairs spanning over a million times the larger target
/// dimension keep the general path. Past that scale the general
/// path's edge-weight cancellation near the diagonal grows past
/// a pixel, so span coverage and triangle coverage can disagree
/// on individual pixels.
///
/// Non-generic and cold next to the solid span so the batch loop
/// keeps the original inline solid path and this body stays out
/// of the metadata downstream crates carry. The depth choice
/// arrives as a plain bool from the caller's const generic.
/// `fill_gradient_rect_span` carries the rounding guard.
#[inline(never)]
fn rect_gradient_span_z(
    first: &[Vertex; 3],
    second: &[Vertex; 3],
    width: u32,
    height: u32,
    ignore_z: bool,
) -> Option<GradientRect> {
    let (
        x_start,
        x_end,
        y_start,
        y_end,
        left,
        right,
        top,
        bottom,
        top_left,
        top_right,
        bottom_left,
        bottom_right,
    ) = rect_pair_geometry!(first, second, width, height, ignore_z)?;
    let limit = 1_000_000.0 * f64::from(width.max(height));
    if right - left > limit || bottom - top > limit {
        return None;
    }
    if x_start >= x_end || y_start >= y_end {
        return Some((
            x_start, x_end, y_start, y_end, left, right, top_left, top_right, false,
        ));
    }
    let horizontal = top_left == bottom_left
        && top_right == bottom_right
        && top_left != top_right
        && top_left[3] == 255
        && top_right[3] == 255;
    if horizontal {
        return Some((
            x_start, x_end, y_start, y_end, left, right, top_left, top_right, false,
        ));
    }
    let vertical = top_left == top_right
        && bottom_left == bottom_right
        && top_left != bottom_left
        && top_left[3] == 255
        && bottom_left[3] == 255;
    if vertical {
        Some((
            x_start,
            x_end,
            y_start,
            y_end,
            top,
            bottom,
            top_left,
            bottom_left,
            true,
        ))
    } else {
        None
    }
}

/// Whether one `draw_batch_z_loop` step over `first` and `second`
/// consumes both triangles as a rect pair, without filling
/// anything. Mirrors the decision in `Target::rect_pair_step`:
/// an empty rect span, a solid rect, or a gradient rect consumes.
#[cfg(all(feature = "soft", any(feature = "std", feature = "soft-executor")))]
#[inline]
fn rect_pair_consumed<const IGNORE_Z: bool>(
    first: &[Vertex; 3],
    second: &[Vertex; 3],
    width: u32,
    height: u32,
) -> bool {
    let Some((x_start, x_end, y_start, y_end, _color, solid)) =
        rect_span_z::<IGNORE_Z>(first, second, width, height)
    else {
        return false;
    };
    if x_start >= x_end || y_start >= y_end || solid {
        return true;
    }
    rect_gradient_span_z(first, second, width, height, IGNORE_Z).is_some()
}

/// Simulate the `draw_batch_z_loop` consumption of one batch into
/// `steps`: the triangle index each step starts at, in order.
/// The final odd triangle, when the loop draws it singly after
/// the pair loop, is its own step. Returns false on capacity
/// failure and leaves `steps` cleared, so the caller falls back
/// to the scanning loop. Capacity persists in the caller's
/// buffer across draws.
#[cfg(all(feature = "soft", any(feature = "std", feature = "soft-executor")))]
pub(crate) fn batch_z_steps<const IGNORE_Z: bool>(
    batch: &Batch,
    width: u32,
    height: u32,
    steps: &mut Vec<u32>,
) -> bool {
    let triangles = batch.vertices().as_chunks::<3>().0;
    steps.clear();
    if crate::reserve_exact(steps, triangles.len()).is_err() {
        return false;
    }
    let mut index = 0;
    while index + 1 < triangles.len() {
        steps.push(index as u32);
        index += if rect_pair_consumed::<IGNORE_Z>(
            &triangles[index],
            &triangles[index + 1],
            width,
            height,
        ) {
            2
        } else {
            1
        };
    }
    if index < triangles.len() {
        steps.push(index as u32);
    }
    true
}

/// The shared color when every vertex has the same fully opaque color
/// and the triangle is fat enough that filling it directly returns the
/// same bytes as blending. Eligibility needs
/// `(x_span + 1) * (y_span + 1) <= 2^20 * area`. Every factor in an
/// edge product for a loop pixel is at most `span + 1`, so each
/// product is at most that bound. Their handful of correctly rounded
/// f64 steps move each weight and the area by at most about `2^-50`
/// of the bound, which keeps the weight sum within about `2^-27` of
/// one. Together with the `2^-24` relative rounding of the f32 color,
/// the blended byte stays within about `2e-5` of the shared color, far
/// from the half step that would round to a neighbor. A
/// near-degenerate triangle, such as a sliver from clipping, fails
/// the ratio and keeps the general path.
#[inline]
fn uniform_opaque(v0: &Node, v1: &Node, v2: &Node, area: f64, span_prod: f64) -> Option<Color> {
    if v0.color != v1.color || v1.color != v2.color || v0.color[3] != 1. {
        return None;
    }
    if area * 1_048_576. < span_prod {
        return None;
    }
    Some(core::array::from_fn(|i| (v0.color[i] * 255. + 0.5) as u8))
}

#[inline]
fn uniform_color(
    tri: &[Node; 3],
    uniform: Option<Color>,
    area: f64,
    span_prod: f64,
) -> Option<Color> {
    if uniform.is_some() || tri[0].color != tri[1].color || tri[1].color != tri[2].color {
        return None;
    }
    if area * 4096. < span_prod {
        return None;
    }
    let color = core::array::from_fn(|i| (tri[0].color[i] * 255. + 0.5) as u8);
    (core::array::from_fn(|i| f32::from(color[i]) / 255.) == tri[0].color).then_some(color)
}

#[inline]
pub(crate) fn edge_xy(ax: f64, ay: f64, bx: f64, by: f64, px: f64, py: f64) -> f64 {
    (bx - ax) * (py - ay) - (by - ay) * (px - ax)
}

#[inline]
pub(crate) fn top_left_xy(ax: f64, ay: f64, bx: f64, by: f64) -> bool {
    let dy = by - ay;
    dy < 0. || (dy == 0. && bx > ax)
}

/// Raw edge weights at a point, in winding order. Only the soft
/// rasterizer calls this. The scalar path keeps its own fused
/// `covered_weights` check, which short-circuits outside pixels.
#[cfg(feature = "soft")]
pub(crate) fn weights_at(xs: [f64; 3], ys: [f64; 3], px: f64, py: f64) -> [f64; 3] {
    [
        edge_xy(xs[1], ys[1], xs[2], ys[2], px, py),
        edge_xy(xs[2], ys[2], xs[0], ys[0], px, py),
        edge_xy(xs[0], ys[0], xs[1], ys[1], px, py),
    ]
}

#[inline]
fn edge(a: Node, b: Node, px: f64, py: f64) -> f64 {
    edge_xy(a.x, a.y, b.x, b.y, px, py)
}

/// In the positive winding used by the rasterizer, top and left edges
/// are the ones that include boundary centers. The opposite direction
/// excludes them, which keeps shared edges drawn exactly once.
#[inline]
fn is_top_left(a: Node, b: Node) -> bool {
    top_left_xy(a.x, a.y, b.x, b.y)
}

fn clip_z(input: &[Node], plane: f64, above: bool, out: &mut [Node; 8]) -> usize {
    let distance = |node: &Node| {
        if above {
            node.z - plane
        } else {
            plane - node.z
        }
    };
    let mut count = 0;
    for i in 0..input.len() {
        let current = input[i];
        let previous = input[(i + input.len() - 1) % input.len()];
        let (dc, dp) = (distance(&current), distance(&previous));
        if dc >= 0. {
            if dp < 0. {
                out[count] = crossing(previous, current, dp, dc);
                count += 1;
            }
            out[count] = current;
            count += 1;
        } else if dp >= 0. {
            out[count] = crossing(previous, current, dp, dc);
            count += 1;
        }
    }
    count
}

fn crossing(previous: Node, current: Node, dp: f64, dc: f64) -> Node {
    let t = dp / (dp - dc);
    let mix = |a: f64, b: f64| a + t * (b - a);
    Node {
        x: mix(previous.x, current.x),
        y: mix(previous.y, current.y),
        z: mix(previous.z, current.z),
        color: core::array::from_fn(|i| {
            previous.color[i] + (t as f32) * (current.color[i] - previous.color[i])
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Camera, Scene, TestRng, Vertex};

    #[cfg(all(feature = "soft", feature = "textures"))]
    #[test]
    fn coverage_identity_cannot_alias_an_image_with_the_same_byte_count() {
        let mut state = SoftState::new();
        let image = crate::Image::new(1, 1, &[1, 2, 3, 255]).unwrap();
        let handle = state
            .install_texture(
                image.id,
                0,
                2,
                2,
                crate::soft::SoftTextureKind::Coverage,
                vec![0; 4],
            )
            .unwrap();
        assert_eq!(
            state.update_texture(handle, &image),
            Err(Error::InvalidImage)
        );
    }

    #[test]
    fn pixel_bounds_saturate_before_rounding_can_overflow() {
        for max in [0, 1, 800, u32::MAX] {
            let limit = f64::from(max);
            for value in [
                f64::NEG_INFINITY,
                -1.,
                -0.,
                0.,
                f64::EPSILON,
                0.5,
                1.,
                limit - 0.5,
                limit,
                limit + 0.5,
                f64::INFINITY,
                f64::NAN,
            ] {
                assert_eq!(
                    clamp_floor_u32(value, max),
                    value.floor().clamp(0., limit) as u32
                );
                assert_eq!(
                    clamp_ceil_u32(value, max),
                    value.ceil().clamp(0., limit) as u32
                );
            }
        }
    }

    fn target(width: u32, height: u32, clear: Color) -> Offscreen {
        let mut offscreen = Offscreen::new(width, height).unwrap();
        offscreen.clear(clear);
        offscreen
    }

    // Draws the quad as one paired batch on the first target and
    // as two separate single triangles on the second, in order.
    fn paired_and_separate(
        width: u32,
        height: u32,
        clear: Color,
        quad: [Vertex; 4],
    ) -> (Offscreen, Offscreen) {
        let tris = [[quad[0], quad[1], quad[2]], [quad[0], quad[2], quad[3]]];
        let mut paired = target(width, height, clear);
        let mut batch = Batch::default();
        batch.triangles(&tris).unwrap();
        paired.draw_batch(&batch);
        let mut generic = target(width, height, clear);
        for tri in tris {
            let mut single = Batch::default();
            single.triangles(&[tri]).unwrap();
            generic.draw_batch(&single);
        }
        (paired, generic)
    }

    pub(super) fn world_scene<'a>(batch: &'a Batch, clear: Color) -> Composition<'a, 1> {
        Composition {
            clear,
            camera: Camera::default(),
            layers: [Layer::World(batch)],
        }
    }

    #[cfg(feature = "soft")]
    pub(super) fn world_backdrop_scene<'a>(
        world: &'a Batch,
        backdrop: &'a Batch,
        clear: Color,
    ) -> Composition<'a, 2> {
        Composition {
            clear,
            camera: Camera::default(),
            layers: [Layer::World(world), Layer::Backdrop(backdrop)],
        }
    }

    fn test_nodes(tri: &[(f32, f32); 3], colors: &[Color; 3]) -> [Node; 3] {
        core::array::from_fn(|i| {
            let (x, y) = tri[i];
            Node {
                x: f64::from(x),
                y: f64::from(y),
                z: 0.,
                color: colors[i].map(|c| f32::from(c) / 255.),
            }
        })
    }

    struct Oriented {
        tri: [Node; 3],
        area: f64,
        top_left: [bool; 3],
    }

    fn oriented(nodes: [Node; 3]) -> Option<Oriented> {
        let area = edge(nodes[0], nodes[1], nodes[2].x, nodes[2].y);
        if area == 0. {
            return None;
        }
        let mut tri = nodes;
        if area < 0. {
            tri.swap(1, 2);
        }
        let top_left = [
            is_top_left(tri[1], tri[2]),
            is_top_left(tri[2], tri[0]),
            is_top_left(tri[0], tri[1]),
        ];
        Some(Oriented {
            tri,
            area: area.abs(),
            top_left,
        })
    }

    struct PixelBounds {
        x_start: u32,
        x_end: u32,
        y_start: u32,
        y_end: u32,
        min_x: f64,
        max_x: f64,
        min_y: f64,
        max_y: f64,
    }

    fn pixel_bounds(tri: &[Node; 3], width: u32, height: u32) -> PixelBounds {
        let min_x = tri[0].x.min(tri[1].x).min(tri[2].x);
        let max_x = tri[0].x.max(tri[1].x).max(tri[2].x);
        let min_y = tri[0].y.min(tri[1].y).min(tri[2].y);
        let max_y = tri[0].y.max(tri[1].y).max(tri[2].y);
        PixelBounds {
            x_start: clamp_f64(min_x.floor(), 0., f64::from(width)) as u32,
            x_end: clamp_f64(max_x.ceil(), 0., f64::from(width)) as u32,
            y_start: clamp_f64(min_y.floor(), 0., f64::from(height)) as u32,
            y_end: clamp_f64(max_y.ceil(), 0., f64::from(height)) as u32,
            min_x,
            max_x,
            min_y,
            max_y,
        }
    }

    fn filled_pixels(width: u32, height: u32, stored: Color) -> Vec<u8> {
        let mut expected = vec![0u8; width as usize * height as usize * 4];
        for chunk in expected.as_chunks_mut::<4>().0 {
            chunk.copy_from_slice(&stored);
        }
        expected
    }

    fn blend_gradient_pixel(
        expected: &mut [u8],
        index: usize,
        weights: [f64; 3],
        area: f64,
        nodes: [&Node; 3],
    ) {
        let weights = [weights[0] / area, weights[1] / area, weights[2] / area];
        let mut src = [0.; 4];
        for (weight, node) in weights.iter().zip(nodes) {
            for (channel, value) in src.iter_mut().zip(node.color) {
                *channel += weight * f64::from(value);
            }
        }
        let alpha = src[3];
        let rest = 1. - alpha;
        for channel in 0..3 {
            let dst = f64::from(expected[index + channel]) / 255.;
            let blended = (src[channel] * alpha + dst * rest).clamp(0., 1.);
            expected[index + channel] = (blended * 255. + 0.5) as u8;
        }
        let dst_alpha = f64::from(expected[index + 3]) / 255.;
        let blended = (alpha + dst_alpha * rest).clamp(0., 1.);
        expected[index + 3] = (blended * 255. + 0.5) as u8;
    }

    /// Soft color contract check: every byte within one step of
    /// the direct reference (see blend_core). Coverage flips and
    /// depth-order changes move a byte by far more than one, so
    /// this still pins coverage, ordering and ties exactly.
    fn assert_within_one(got: &[u8], want: &[u8], context: &str) {
        assert_eq!(got.len(), want.len(), "{context}");
        for (index, (g, w)) in got.iter().zip(want).enumerate() {
            assert!(
                g.abs_diff(*w) <= 1,
                "{context}: byte {index} got {g} want {w}"
            );
        }
    }

    /// Negative control for the helper above. A two-step delta
    /// in any channel must fail, so the scenes guarded by this
    /// helper cannot pass vacuously if the check ever weakens.
    #[test]
    #[should_panic(expected = "negative control")]
    fn assert_within_one_rejects_a_two_step_delta() {
        assert_within_one(&[12, 20, 30, 255], &[10, 20, 30, 255], "negative control");
    }

    #[test]
    fn assert_within_one_accepts_a_one_step_delta() {
        assert_within_one(&[11, 19, 31, 254], &[10, 20, 30, 255], "positive control");
    }

    /// Regression for the fixed-point row seed. The bounding
    /// box corner of a thin diagonal triangle lies far outside
    /// the triangle, so the extrapolated seed source can
    /// exceed i32 range. Seeding through a saturating i32 cast
    /// rendered the far edge pure red against the scalar
    /// renderer's midpoint color.
    #[cfg(feature = "soft")]
    #[test]
    fn soft_flat_thin_diagonal_seed_stays_within_one() {
        let clear = [9, 16, 33, 255];
        let v = |x, y, color| Vertex::new([x, y, 0.], color);
        let mut batch = Batch::default();
        batch
            .triangle([
                v(0., 1024., [0, 0, 0, 255]),
                v(1024., 0., [0, 0, 0, 255]),
                v(1024., 2., [255, 0, 0, 255]),
            ])
            .unwrap();
        assert_lanes_scalar(&batch, 1024, 1024, clear, "thin diagonal");
    }

    /// Regression for repeated translucent blending. Step
    /// rounding accumulated from a stepped row seed compounds
    /// across source-over draws and broke the one-step bound
    /// at wide widths and low alpha (soft read red 0 where
    /// scalar read 2 after two draws at alpha 1). Translucent
    /// rows now seed and resync from direct evaluation.
    #[cfg(feature = "soft")]
    #[test]
    fn soft_flat_repeated_translucent_draws_stay_within_one() {
        let v = |x, y, color| Vertex::new([x, y, 0.], color);
        let mut batch = Batch::default();
        batch
            .triangle([
                v(0., 0., [0, 0, 0, 1]),
                v(30000., 0., [255, 255, 255, 1]),
                v(30000., 2., [255, 255, 255, 1]),
            ])
            .unwrap();
        let draw = |lanes: u8, skip: bool| {
            let mut offscreen = Offscreen::new(30000, 2).unwrap();
            offscreen.clear([0, 0, 0, 0]);
            {
                let mut target = offscreen.target();
                target.lanes_override = Some(lanes);
                target.skip_simd = skip;
                target.draw_batch_z::<false>(&batch);
                target.draw_batch_z::<false>(&batch);
            }
            offscreen.pixels().to_vec()
        };
        let want = draw(8, true);
        for lanes in [4u8, 8, 16] {
            assert_within_one(&draw(lanes, false), &want, &format!("trans lanes {lanes}"));
        }
    }

    /// A plan-ineligible sliver that the serial path culls or
    /// depth-rejects before tripping its fallback guard must
    /// not downgrade later plans in scratch builds. The sliver
    /// here projects fully off the right edge with a tiny
    /// projected area, so plan classification alone marks it
    /// ineligible while serial rendering returns from the
    /// narrow depth reject without touching the guard. Output
    /// must not depend on the worker count.
    #[cfg(all(feature = "soft", feature = "std", feature = "mesh3d"))]
    #[test]
    fn soft_world_culled_sliver_does_not_trip_the_scratch_guard() {
        fn sphere_mesh() -> crate::Mesh {
            const RINGS: usize = 24;
            const SEGS: usize = 36;
            let mut vertices = Vec::with_capacity((RINGS + 1) * SEGS);
            for ring in 0..=RINGS {
                let phi = std::f64::consts::PI * ring as f64 / RINGS as f64;
                let (sin_phi, cos_phi) = phi.sin_cos();
                for seg in 0..SEGS {
                    let theta = 2. * std::f64::consts::PI * seg as f64 / SEGS as f64;
                    let (sin_theta, cos_theta) = theta.sin_cos();
                    let color = [
                        (128. + 120. * sin_theta) as u8,
                        (128. + 120. * cos_phi) as u8,
                        (128. + 120. * cos_theta) as u8,
                        255,
                    ];
                    vertices.push(Vertex::new(
                        [
                            (2.2 * sin_phi * cos_theta) as f32,
                            (2.2 * cos_phi) as f32,
                            (2.2 * sin_phi * sin_theta) as f32,
                        ],
                        color,
                    ));
                }
            }
            let mut indices = Vec::with_capacity(RINGS * SEGS * 6);
            for ring in 0..RINGS {
                for seg in 0..SEGS {
                    let a = (ring * SEGS + seg) as u32;
                    let b = (ring * SEGS + (seg + 1) % SEGS) as u32;
                    let c = ((ring + 1) * SEGS + seg) as u32;
                    let d = ((ring + 1) * SEGS + seg) as u32;
                    indices.extend_from_slice(&[a, c, b, b, c, d]);
                }
            }
            crate::Mesh::new(&vertices, &indices).unwrap()
        }
        let mut batch = Batch::default();
        batch
            .triangle([
                Vertex::new([100., -1., 0.], [255, 0, 0, 255]),
                Vertex::new([102., 1., 0.], [255, 0, 0, 255]),
                Vertex::new([102., 1.0000001, 0.], [255, 0, 0, 255]),
            ])
            .unwrap();
        batch
            .mesh_instance(&sphere_mesh(), crate::Transform3D::IDENTITY)
            .unwrap();
        let draw = |threads: usize| {
            let mut target = Offscreen::with_threads(512, 384, threads).unwrap();
            target
                .draw_composition(&world_scene(&batch, [9, 16, 33, 255]))
                .unwrap();
            target.pixels().to_vec()
        };
        let one = draw(1);
        assert_eq!(draw(4), one, "threads=4 diverged from serial");
        assert_eq!(draw(8), one, "threads=8 diverged from serial");
    }

    /// A plan-ineligible sliver that an earlier triangle in the
    /// same batch depth-rejects must not trip the scratch guard:
    /// serial rendering rejects it at its turn, after the
    /// occluder has written depth, and keeps later plans on the
    /// kernel. Scratch builds classify against the depth at
    /// batch start, which has no occluder yet, so the band pass
    /// re-evaluates the sliver against the simulated depth at
    /// its turn before downgrading anything. Output bytes must
    /// not depend on the worker count.
    #[cfg(all(feature = "soft", feature = "std"))]
    #[test]
    fn soft_world_same_batch_occluded_sliver_does_not_trip_the_scratch_guard() {
        let mut batch = Batch::default();
        let quad_color: Color = [180, 40, 40, 255];
        let bl = Vertex::new([-3., -2.25, 2.5], quad_color);
        let br = Vertex::new([3., -2.25, 2.5], quad_color);
        let tr = Vertex::new([3., 2.25, 2.5], quad_color);
        let tl = Vertex::new([-3., 2.25, 2.5], quad_color);
        batch.triangle([bl, br, tr]).unwrap();
        batch.triangle([bl, tr, tl]).unwrap();
        // Thin diagonal sliver behind the occluder, one f32 ulp
        // thick at the far corner, so the plan sliver guard
        // rejects it while its bounding rect stays on screen.
        batch
            .triangle([
                Vertex::new([-2., -2., 0.], [0, 255, 0, 255]),
                Vertex::new([2., 2., 0.], [0, 255, 0, 255]),
                Vertex::new([2., 2.0000002, 0.], [0, 255, 0, 255]),
            ])
            .unwrap();
        // Visible gradients in front of the occluder. Their
        // kernel bytes differ from the scalar bytes somewhere,
        // so a spurious guard trip shows up as a byte diff.
        batch
            .triangle([
                Vertex::new([-1.6, -1.3, 3.2], [255, 30, 20, 255]),
                Vertex::new([1.9, -1.0, 3.2], [30, 255, 120, 255]),
                Vertex::new([0.3, 1.7, 3.2], [40, 90, 255, 190]),
            ])
            .unwrap();
        batch
            .triangle([
                Vertex::new([-1.9, 1.5, 3.6], [240, 200, 30, 255]),
                Vertex::new([0.2, 1.9, 3.6], [30, 220, 240, 255]),
                Vertex::new([2.0, 0.4, 3.6], [200, 60, 220, 220]),
            ])
            .unwrap();
        let draw = |threads: usize| {
            let mut target = Offscreen::with_threads(512, 384, threads).unwrap();
            target
                .draw_composition(&world_scene(&batch, [9, 16, 33, 255]))
                .unwrap();
            target.pixels().to_vec()
        };
        let one = draw(1);
        assert_eq!(draw(4), one, "threads=4 diverged from serial");
        assert_eq!(draw(8), one, "threads=8 diverged from serial");
    }

    /// The visible counterpart of the same-batch occluder case:
    /// a plan-ineligible sliver in front of the occluder draws
    /// and trips the serial guard, so later gradients replay
    /// scalar at every thread count. The simulated turn-time
    /// depth must not drop it.
    #[cfg(all(feature = "soft", feature = "std"))]
    #[test]
    fn soft_world_visible_sliver_still_trips_the_scratch_guard() {
        let mut batch = Batch::default();
        let quad_color: Color = [180, 40, 40, 255];
        let bl = Vertex::new([-3., -2.25, 2.5], quad_color);
        let br = Vertex::new([3., -2.25, 2.5], quad_color);
        let tr = Vertex::new([3., 2.25, 2.5], quad_color);
        let tl = Vertex::new([-3., 2.25, 2.5], quad_color);
        batch.triangle([bl, br, tr]).unwrap();
        batch.triangle([bl, tr, tl]).unwrap();
        batch
            .triangle([
                Vertex::new([-2., -2., 3.], [0, 255, 0, 255]),
                Vertex::new([2., 2., 3.], [0, 255, 0, 255]),
                Vertex::new([2., 2.0000002, 3.], [0, 255, 0, 255]),
            ])
            .unwrap();
        batch
            .triangle([
                Vertex::new([-1.6, -1.3, 3.2], [255, 30, 20, 255]),
                Vertex::new([1.9, -1.0, 3.2], [30, 255, 120, 255]),
                Vertex::new([0.3, 1.7, 3.2], [40, 90, 255, 190]),
            ])
            .unwrap();
        batch
            .triangle([
                Vertex::new([-1.9, 1.5, 3.6], [240, 200, 30, 255]),
                Vertex::new([0.2, 1.9, 3.6], [30, 220, 240, 255]),
                Vertex::new([2.0, 0.4, 3.6], [200, 60, 220, 220]),
            ])
            .unwrap();
        let draw = |threads: usize| {
            let mut target = Offscreen::with_threads(512, 384, threads).unwrap();
            target
                .draw_composition(&world_scene(&batch, [9, 16, 33, 255]))
                .unwrap();
            target.pixels().to_vec()
        };
        let one = draw(1);
        assert_eq!(draw(4), one, "threads=4 diverged from serial");
        assert_eq!(draw(8), one, "threads=8 diverged from serial");
    }

    /// Row accumulator state is anchored at the triangle top,
    /// so strips starting mid-triangle step the same state the
    /// serial path carries. Output bytes must not depend on
    /// the worker count.
    #[cfg(all(feature = "soft", feature = "std"))]
    #[test]
    fn soft_flat_output_does_not_depend_on_thread_count() {
        let clear = [9, 16, 33, 255];
        let v = |x, y, color| Vertex::new([x, y, 0.], color);
        let mut batch = Batch::default();
        batch
            .triangle([
                v(0., 0., [60, 107, 206, 255]),
                v(512., 50., [213, 48, 207, 255]),
                v(100., 384., [226, 217, 100, 255]),
            ])
            .unwrap();
        let draw = |threads: usize| {
            let mut target = Offscreen::new(512, 384).unwrap();
            target.set_threads(threads);
            target.clear(clear);
            target.draw_batch(&batch);
            target.pixels().to_vec()
        };
        let one = draw(1);
        assert_eq!(draw(4), one);
        assert_eq!(draw(8), one);
    }

    fn assert_draw_within_one(
        width: u32,
        height: u32,
        tri: [(f32, f32); 3],
        colors: [Color; 3],
        clear: Color,
        expected: &[u8],
    ) {
        let mut batch = Batch::default();
        batch
            .triangle(core::array::from_fn(|i| {
                let (x, y) = tri[i];
                Vertex::new([x, y, 0.], colors[i])
            }))
            .unwrap();
        let mut offscreen = target(width, height, clear);
        offscreen.draw_batch(&batch);
        assert_within_one(offscreen.pixels(), expected, &format!("{tri:?} {colors:?}"));
    }

    fn reference_blend(dst: Color, src: Color) -> Color {
        let alpha = f64::from(src[3] as f32 / 255.);
        let rest = 1. - alpha;
        core::array::from_fn(|channel| {
            if channel == 3 {
                ((alpha + f64::from(dst[3]) / 255. * rest).clamp(0., 1.) * 255.).round() as u8
            } else {
                let source = f64::from(src[channel] as f32 / 255.);
                let dst = f64::from(dst[channel]) / 255.;
                ((source * alpha + dst * rest).clamp(0., 1.) * 255.).round() as u8
            }
        })
    }

    fn rect_covers(x: f32, y: f32, w: f32, h: f32, px: u32, py: u32) -> bool {
        let left = f64::from(x.min(x + w));
        let right = f64::from(x.max(x + w));
        let top = f64::from(y.min(y + h));
        let bottom = f64::from(y.max(y + h));
        let cx = f64::from(px) + 0.5;
        let cy = f64::from(py) + 0.5;
        cx >= left && cx < right && cy >= top && cy < bottom
    }

    fn assert_close(got: Color, want: [i32; 4]) {
        for (have, expected) in got.iter().zip(want) {
            assert!(
                i32::from(*have).abs_diff(expected) <= 1,
                "got {got:?}, expected about {want:?}"
            );
        }
    }

    #[test]
    fn invalid_sizes_fail_before_allocation() {
        assert_eq!(Offscreen::new(0, 4).err(), Some(Error::InvalidSize));
        assert_eq!(Offscreen::new(4, 0).err(), Some(Error::InvalidSize));
        // The byte count overflows usize and also exceeds isize::MAX.
        assert_eq!(
            Offscreen::new(u32::MAX, u32::MAX).err(),
            Some(Error::CapacityOverflow)
        );
        assert_eq!(
            Offscreen::new(u32::MAX, 0x4000_0001).err(),
            Some(Error::CapacityOverflow)
        );
        let mut offscreen = target(2, 2, [1, 2, 3, 4]);
        assert_eq!(offscreen.resize(0, 2), Err(Error::InvalidSize));
        assert_eq!(
            offscreen.resize(u32::MAX, u32::MAX),
            Err(Error::CapacityOverflow)
        );
        assert_eq!((offscreen.width(), offscreen.height()), (2, 2));
        // Clear stores premultiplied bytes, so tiny channels at alpha
        // 4 round to zero while alpha stays exact.
        assert_eq!(offscreen.pixel(1, 1), Some([0, 0, 0, 4]));
        offscreen.resize(1, 3).unwrap();
        assert_eq!((offscreen.width(), offscreen.height()), (1, 3));
        assert_eq!(offscreen.pixels(), &[0; 12]);
        assert_eq!(offscreen.pixel(1, 0), None);
        assert_eq!(offscreen.pixel(0, 3), None);
    }

    #[test]
    fn resize_always_zeroes_and_reuses_capacity_when_it_fits() {
        let mut offscreen = target(4, 4, [9; 4]);
        let ptr = offscreen.pixels().as_ptr();
        // Same size still clears, per the resize contract.
        offscreen.resize(4, 4).unwrap();
        assert_eq!(offscreen.pixels(), &[0; 64]);
        assert_eq!(offscreen.pixels().as_ptr(), ptr);
        // Shrink, then grow back within the kept capacity. No realloc.
        offscreen.clear([7; 4]);
        offscreen.resize(2, 2).unwrap();
        assert_eq!(offscreen.pixels(), &[0; 16]);
        assert_eq!(offscreen.pixels().as_ptr(), ptr);
        offscreen.clear([5; 4]);
        offscreen.resize(8, 2).unwrap();
        assert_eq!(offscreen.pixels().len(), 64);
        assert!(offscreen.pixels().iter().all(|&b| b == 0));
        assert_eq!(offscreen.pixels().as_ptr(), ptr);
        // Equal byte count at different dimensions also reuses storage.
        offscreen.clear([3; 4]);
        offscreen.resize(2, 8).unwrap();
        assert_eq!((offscreen.width(), offscreen.height()), (2, 8));
        assert!(offscreen.pixels().iter().all(|&b| b == 0));
        assert_eq!(offscreen.pixels().as_ptr(), ptr);
        // A failed grow keeps the old size, pixels and storage.
        offscreen.clear([4; 4]);
        assert_eq!(
            offscreen.resize(u32::MAX, u32::MAX),
            Err(Error::CapacityOverflow)
        );
        assert_eq!((offscreen.width(), offscreen.height()), (2, 8));
        assert_eq!(offscreen.pixel(0, 0), Some([0, 0, 0, 4]));
        assert_eq!(offscreen.pixels().as_ptr(), ptr);
    }

    #[test]
    fn random_opaque_rectangles_cover_exactly_the_pixel_centers() {
        let mut rng = TestRng::new(0x0ff5);
        for _ in 0..200 {
            let (w, h) = (1 + rng.below(9), 1 + rng.below(9));
            let mut offscreen = Offscreen::new(w as u32, h as u32).unwrap();
            offscreen.clear([1, 2, 3, 255]);
            let x = rng.below(w + 5) as i32 - 2;
            let y = rng.below(h + 5) as i32 - 2;
            let rw = rng.below(w + 5) as i32 - 2;
            let rh = rng.below(h + 5) as i32 - 2;
            let mut batch = Batch::default();
            batch
                .rect(
                    x as f32,
                    y as f32,
                    rw as f32,
                    rh as f32,
                    [200, 100, 50, 255],
                )
                .unwrap();
            offscreen.draw_batch(&batch);
            let (lo_x, hi_x) = (x.min(x + rw), x.max(x + rw));
            let (lo_y, hi_y) = (y.min(y + rh), y.max(y + rh));
            for py in 0..h as i32 {
                for px in 0..w as i32 {
                    let want = if px >= lo_x && px < hi_x && py >= lo_y && py < hi_y {
                        [200, 100, 50, 255]
                    } else {
                        [1, 2, 3, 255]
                    };
                    assert_eq!(
                        offscreen.pixel(px as u32, py as u32),
                        Some(want),
                        "rect ({x}, {y}, {rw}, {rh}) at ({px}, {py})"
                    );
                    let index = (py as usize * w + px as usize) * 4;
                    assert_eq!(&offscreen.pixels()[index..index + 4], &want);
                }
            }
            assert_eq!(offscreen.pixel(w as u32, 0), None);
            assert_eq!(offscreen.pixel(0, h as u32), None);
        }
    }

    #[test]
    fn random_hostile_triangles_never_panic_or_leak_outside() {
        let coords = [
            -1e30,
            -20.,
            -1.,
            -0.,
            0.,
            0.5,
            3.,
            7.,
            20.,
            1e30,
            f32::MIN_POSITIVE,
            -0.5,
        ];
        let zs = [-2., -1., -0.5, 0., 0.5, 1., 2., f32::NAN, f32::INFINITY];
        let mut rng = TestRng::new(0xdead);
        for _ in 0..200 {
            let mut offscreen = Offscreen::new(8, 6).unwrap();
            offscreen.clear([9, 8, 7, 255]);
            let before = offscreen.pixels().to_vec();
            let mut batch = Batch::default();
            for _ in 0..4 {
                let tri = [*rng.pick(&coords), *rng.pick(&coords), *rng.pick(&coords)].map(|x| {
                    Vertex::new(
                        [x, *rng.pick(&coords), *rng.pick(&zs)],
                        [rng.next() as u8; 4],
                    )
                });
                batch.triangle(tri).unwrap();
            }
            offscreen.draw_batch(&batch);
            assert_eq!(offscreen.pixels().len(), 8 * 6 * 4);
            // A triangle with a non-finite vertex draws nothing at all.
            let mut bad = Offscreen::new(8, 6).unwrap();
            bad.clear([9, 8, 7, 255]);
            let mut hostile = Batch::default();
            for bad_coord in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
                hostile
                    .triangle([
                        Vertex::new([bad_coord, 0., 0.], [255; 4]),
                        Vertex::new([3., 0., 0.], [255; 4]),
                        Vertex::new([0., 3., 0.], [255; 4]),
                    ])
                    .unwrap();
                hostile
                    .triangle([
                        Vertex::new([0., 0., bad_coord], [255; 4]),
                        Vertex::new([3., 0., 0.], [255; 4]),
                        Vertex::new([0., 3., 0.], [255; 4]),
                    ])
                    .unwrap();
            }
            // Fully offscreen geometry also draws nothing.
            hostile
                .triangle([
                    Vertex::new([-30., -30., 0.], [255; 4]),
                    Vertex::new([-10., -30., 0.], [255; 4]),
                    Vertex::new([-30., -10., 0.], [255; 4]),
                ])
                .unwrap();
            bad.draw_batch(&hostile);
            assert_eq!(bad.pixels(), before.as_slice());
        }
    }

    #[test]
    fn rectangles_cover_pixel_centers_in_top_left_coordinates() {
        let mut batch = Batch::default();
        batch.rect(1., 1., 2., 2., [255, 0, 0, 255]).unwrap();
        let mut offscreen = target(4, 4, [0, 0, 255, 255]);
        offscreen.draw_batch(&batch);
        for y in 0..4 {
            for x in 0..4 {
                let want = if (1..3).contains(&x) && (1..3).contains(&y) {
                    [255, 0, 0, 255]
                } else {
                    [0, 0, 255, 255]
                };
                assert_eq!(offscreen.pixel(x, y), Some(want), "at ({x}, {y})");
            }
        }
        // A rectangle that ends between centers covers only the first pixel.
        let mut batch = Batch::default();
        batch.rect(0.25, 0.25, 1., 1., [255; 4]).unwrap();
        let mut offscreen = target(3, 3, [0; 4]);
        offscreen.draw_batch(&batch);
        assert_eq!(offscreen.pixel(0, 0), Some([255; 4]));
        assert_eq!(offscreen.pixel(1, 0), Some([0; 4]));
        assert_eq!(offscreen.pixel(0, 1), Some([0; 4]));
    }

    #[test]
    fn translucent_quad_blends_once_like_the_gpu_fixture() {
        // The GPU checks expect [128, 127, 0] here within one step. The
        // diagonal passes through pixel centers, so a second blend on
        // the shared edge would move the red channel far past that.
        let mut scene = Scene {
            clear: [0, 255, 0, 255],
            ..Scene::default()
        };
        scene
            .background
            .rect(0., 0., 8., 8., [255, 0, 0, 128])
            .unwrap();
        let mut offscreen = Offscreen::new(8, 8).unwrap();
        offscreen
            .draw_composition(&Composition {
                clear: scene.clear,
                camera: Camera::default(),
                layers: [Layer::Flat(&scene.background)],
            })
            .unwrap();
        for pixel in offscreen.pixels().as_chunks::<4>().0 {
            assert_eq!(pixel, &[128, 127, 0, 255]);
        }
    }

    #[test]
    fn source_over_on_a_transparent_destination_keeps_the_source_color() {
        // Input colors are straight RGBA. Storage and export are
        // premultiplied, so red at alpha 128 over a fully transparent
        // clear exports as [128, 0, 0, 128], not the darkened result a
        // straight blend against stored RGB would give.
        let mut red = Batch::default();
        red.rect(0., 0., 2., 2., [255, 0, 0, 128]).unwrap();
        let mut offscreen = target(2, 2, [10, 20, 30, 0]);
        // A zero alpha clear stores no color at all.
        assert_eq!(offscreen.pixel(0, 0), Some([0, 0, 0, 0]));
        offscreen.draw_batch(&red);
        assert_eq!(offscreen.pixel(0, 0), Some([128, 0, 0, 128]));
        assert_eq!(offscreen.pixel(1, 1), Some([128, 0, 0, 128]));
    }

    #[test]
    fn source_over_on_a_translucent_destination_scales_the_destination() {
        // Straight clear [0, 255, 0, 128] stores premultiplied
        // [0, 128, 0, 128]. Red at alpha 128 over it keeps only
        // 127/255 of that stored green and reaches alpha 192.
        let mut red = Batch::default();
        red.rect(0., 0., 2., 2., [255, 0, 0, 128]).unwrap();
        let mut offscreen = target(2, 2, [0, 255, 0, 128]);
        assert_eq!(offscreen.pixel(0, 0), Some([0, 128, 0, 128]));
        offscreen.draw_batch(&red);
        assert_eq!(offscreen.pixel(0, 0), Some([128, 64, 0, 192]));
    }

    #[test]
    fn zero_alpha_source_leaves_every_destination_unchanged() {
        let mut clear_color = Batch::default();
        clear_color.rect(0., 0., 2., 2., [255, 255, 0, 0]).unwrap();
        let mut offscreen = target(2, 2, [0, 0, 255, 128]);
        offscreen.draw_batch(&clear_color);
        assert_eq!(offscreen.pixel(0, 0), Some([0, 0, 128, 128]));
        let mut opaque = target(2, 2, [9, 16, 33, 255]);
        opaque.draw_batch(&clear_color);
        assert_eq!(opaque.pixel(0, 0), Some([9, 16, 33, 255]));
    }

    const ALL_FORMATS: [PixelFormat; 4] = [
        PixelFormat::Rgba8Premultiplied,
        PixelFormat::Bgra8Premultiplied,
        PixelFormat::Rgba8Straight,
        PixelFormat::Bgra8Straight,
    ];

    #[test]
    fn pixel_format_conversions_pin_alpha_boundaries() {
        for format in ALL_FORMATS {
            // Alpha zero stores no color in any variant.
            assert_eq!(format.store_straight([200, 100, 50, 0]), [0, 0, 0, 0]);
            // Opaque colors roundtrip exactly through both forms.
            let opaque: Color = [200, 100, 50, 255];
            assert_eq!(format.load_straight(format.store_straight(opaque)), opaque);
            assert_eq!(
                format.load_premultiplied(format.store_straight(opaque)),
                opaque
            );
            assert_eq!(
                format.load_straight(format.store_premultiplied(opaque)),
                opaque
            );
        }
        // Translucent storage premultiplies or swaps exactly as
        // the variant names say.
        assert_eq!(
            PixelFormat::Rgba8Premultiplied.store_straight([200, 100, 50, 128]),
            [100, 50, 25, 128]
        );
        assert_eq!(
            PixelFormat::Bgra8Premultiplied.store_straight([200, 100, 50, 128]),
            [25, 50, 100, 128]
        );
        assert_eq!(
            PixelFormat::Rgba8Straight.store_straight([200, 100, 50, 128]),
            [200, 100, 50, 128]
        );
        assert_eq!(
            PixelFormat::Bgra8Straight.store_straight([200, 100, 50, 128]),
            [50, 100, 200, 128]
        );
        assert_eq!(
            PixelFormat::Bgra8Premultiplied.load_premultiplied([25, 50, 100, 128]),
            [100, 50, 25, 128]
        );
        assert_eq!(
            PixelFormat::Rgba8Straight.load_premultiplied([200, 100, 50, 128]),
            [100, 50, 25, 128]
        );
        // Straight formats recover their stored color exactly.
        // Premultiplied storage recovers within its rounding
        // step, pinned here at its known values.
        for format in [PixelFormat::Rgba8Straight, PixelFormat::Bgra8Straight] {
            assert_eq!(
                format.load_straight(format.store_straight([200, 100, 50, 128])),
                [200, 100, 50, 128]
            );
        }
        assert_eq!(
            PixelFormat::Rgba8Premultiplied.load_straight([100, 50, 25, 128]),
            [199, 100, 50, 128]
        );
    }

    #[test]
    fn surface_formats_blend_against_stored_bytes() {
        // Half red over straight green at half alpha. Premultiplied
        // storage keeps [128, 64, 0, 192]. Straight storage keeps
        // the unscaled result [170, 85, 0, 192], because the same
        // premultiplied channels divide back by the risen alpha.
        // BGRA variants store the same pixels red and blue swapped.
        let cases: [(PixelFormat, Color); 4] = [
            (PixelFormat::Rgba8Premultiplied, [128, 64, 0, 192]),
            (PixelFormat::Bgra8Premultiplied, [0, 64, 128, 192]),
            (PixelFormat::Rgba8Straight, [170, 85, 0, 192]),
            (PixelFormat::Bgra8Straight, [0, 85, 170, 192]),
        ];
        for (format, want) in cases {
            let stride = 2 * 4 + 3;
            let mut framebuffer = vec![0xABu8; stride + 4];
            let dst = format.store_straight([0, 255, 0, 128]);
            framebuffer[0..4].copy_from_slice(&dst);
            framebuffer[4..8].copy_from_slice(&[9, 9, 9, 9]);
            let mut batch = Batch::default();
            batch.rect(0., 0., 1., 1., [255, 0, 0, 128]).unwrap();
            {
                let mut surface =
                    SurfaceMut::new_with_format(&mut framebuffer, 2, 1, stride, format).unwrap();
                assert_eq!(surface.format(), format);
                surface.draw_batch(&batch);
            }
            assert_eq!(&framebuffer[0..4], &want, "{format:?}");
            assert_eq!(&framebuffer[4..8], &[9, 9, 9, 9], "{format:?}");
            assert!(
                framebuffer[8..].iter().all(|byte| *byte == 0xAB),
                "{format:?}"
            );
        }
    }

    #[test]
    fn transparent_and_opaque_sources_hit_format_boundaries() {
        for format in ALL_FORMATS {
            // A transparent source leaves a valid stored pixel
            // byte for byte, in every format.
            let dst = format.store_straight([30, 40, 90, 128]);
            let mut framebuffer = dst.to_vec();
            let mut clear = Batch::default();
            clear.rect(0., 0., 1., 1., [250, 10, 20, 0]).unwrap();
            SurfaceMut::new_with_format(&mut framebuffer, 1, 1, 4, format)
                .unwrap()
                .draw_batch(&clear);
            assert_eq!(framebuffer.as_slice(), dst.as_slice(), "{format:?}");
            // Over a fully transparent destination, any source
            // lands as its own stored form.
            let mut framebuffer = vec![0u8; 4];
            let mut src = Batch::default();
            src.rect(0., 0., 1., 1., [200, 100, 50, 128]).unwrap();
            SurfaceMut::new_with_format(&mut framebuffer, 1, 1, 4, format)
                .unwrap()
                .draw_batch(&src);
            assert_eq!(
                framebuffer.as_slice(),
                format.store_straight([200, 100, 50, 128]).as_slice(),
                "{format:?}"
            );
            // An opaque source replaces the destination exactly.
            let mut framebuffer = dst.to_vec();
            let mut opaque = Batch::default();
            opaque.rect(0., 0., 1., 1., [200, 100, 50, 255]).unwrap();
            SurfaceMut::new_with_format(&mut framebuffer, 1, 1, 4, format)
                .unwrap()
                .draw_batch(&opaque);
            assert_eq!(
                framebuffer.as_slice(),
                format.store_straight([200, 100, 50, 255]).as_slice(),
                "{format:?}"
            );
        }
        // A transparent source preserves the stored bytes byte
        // for byte in every format, including straight bytes
        // whose alpha is zero. A later nonzero source still
        // blends over them by their premultiplied value.
        for format in [PixelFormat::Rgba8Straight, PixelFormat::Bgra8Straight] {
            let mut framebuffer = [9u8, 8, 7, 0];
            let mut clear = Batch::default();
            clear.rect(0., 0., 1., 1., [250, 10, 20, 0]).unwrap();
            SurfaceMut::new_with_format(&mut framebuffer, 1, 1, 4, format)
                .unwrap()
                .draw_batch(&clear);
            assert_eq!(framebuffer, [9, 8, 7, 0], "{format:?}");
            let mut src = Batch::default();
            src.rect(0., 0., 1., 1., [200, 100, 50, 128]).unwrap();
            SurfaceMut::new_with_format(&mut framebuffer, 1, 1, 4, format)
                .unwrap()
                .draw_batch(&src);
            assert_eq!(
                framebuffer,
                format.store_straight([200, 100, 50, 128]),
                "{format:?}"
            );
        }
    }

    #[test]
    fn offscreen_formats_match_the_default_hash_on_opaque_destinations() {
        fn fnv(bytes: &[u8]) -> u64 {
            let mut hash = 0xcbf2_9ce4_8422_2325u64;
            for &byte in bytes {
                hash ^= u64::from(byte);
                hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
            }
            hash
        }
        let mut batch = Batch::default();
        batch.rect(0., 0., 32., 24., [200, 30, 90, 128]).unwrap();
        batch.rect(8., 4., 20., 16., [10, 220, 60, 200]).unwrap();
        batch.rect(4., 12., 12., 8., [240, 200, 20, 255]).unwrap();
        batch.rect(20., 16., 10., 6., [0, 0, 255, 0]).unwrap();
        let mut expected = Offscreen::new(32, 24).unwrap();
        expected.clear([9, 16, 33, 255]);
        expected.draw_batch(&batch);
        let expected_hash = fnv(expected.pixels());
        for format in ALL_FORMATS {
            let mut target = Offscreen::new_with_format(32, 24, format).unwrap();
            assert_eq!(target.format(), format);
            target.clear([9, 16, 33, 255]);
            target.draw_batch(&batch);
            // Every destination stayed opaque, so recovering
            // premultiplied RGBA from any format is exact and
            // the hash matches the default path bit for bit.
            let recovered: Vec<u8> = target
                .pixels()
                .as_chunks::<4>()
                .0
                .iter()
                .flat_map(|pixel| format.load_premultiplied(*pixel))
                .collect();
            assert_eq!(fnv(&recovered), expected_hash, "{format:?}");
            if format.swap_rb() {
                assert_ne!(target.pixels(), expected.pixels(), "{format:?}");
            }
            // Straight export agrees from every format.
            let mut straight = vec![0u8; expected.pixels().len()];
            target.write_straight(&mut straight).unwrap();
            let mut expected_straight = vec![0u8; expected.pixels().len()];
            expected.write_straight(&mut expected_straight).unwrap();
            assert_eq!(straight, expected_straight, "{format:?}");
        }
    }

    #[test]
    fn bgra_solid_spans_match_per_triangle_coverage_and_preserve_padding() {
        const FORMAT: PixelFormat = PixelFormat::Bgra8Premultiplied;
        const STRIDE: usize = 97 * 4 + 3;
        let mut batch = Batch::default();
        for alpha in [255, 1, 128, 254] {
            let color = [211, 67, 9, alpha];
            batch
                .triangle(
                    [(-2., 0.5), (93.5, 21.), (86., 23.)]
                        .map(|(x, y)| Vertex::new([x, y, 0.], color)),
                )
                .unwrap();
            batch.rect(1.5, 2.5, 90., 20., color).unwrap();
            batch.rect(-1e30, -1e30, 2e30, 2e30, color).unwrap();
        }
        let mut actual = vec![33; STRIDE * 24 + 2];
        let mut expected = actual.clone();
        for tri in batch.vertices().as_chunks::<3>().0 {
            let points = tri.map(|v| (f64::from(v.position[0]), f64::from(v.position[1])));
            for y in 0..24 {
                for x in 0..97 {
                    if reference_covered(&points, x as f64 + 0.5, y as f64 + 0.5) {
                        let i = 1 + y * STRIDE + x * 4;
                        let dst = FORMAT.load_premultiplied(expected[i..i + 4].try_into().unwrap());
                        let blended = reference_blend(dst, tri[0].color);
                        expected[i..i + 4].copy_from_slice(&FORMAT.store_premultiplied(blended));
                    }
                }
            }
        }
        SurfaceMut::new_with_format(&mut actual[1..], 97, 24, STRIDE, FORMAT)
            .unwrap()
            .draw_batch(&batch);
        assert_eq!(actual, expected);
    }

    #[test]
    fn repeated_translucent_draws_match_a_scalar_reference_per_format() {
        // The reference evolves from the stored bytes alone, the
        // way a compositor-side reader sees them: premultiplied
        // formats blend their premultiplied channels, straight
        // formats blend unscaled and divide back by the risen
        // alpha. Fifty layers at low alpha would drift far past
        // one step if either form read the other.
        let sources: [Color; 4] = [
            [255, 0, 0, 128],
            [0, 0, 255, 77],
            [0, 255, 0, 200],
            [100, 150, 200, 33],
        ];
        for format in ALL_FORMATS {
            let mut framebuffer = format.store_straight([10, 20, 30, 40]).to_vec();
            let mut logical: Color = format.load_straight(framebuffer[0..4].try_into().unwrap());
            let mut premult: Color =
                format.load_premultiplied(framebuffer[0..4].try_into().unwrap());
            for step in 0..50 {
                let src = sources[step % sources.len()];
                let mut batch = Batch::default();
                batch.rect(0., 0., 1., 1., src).unwrap();
                SurfaceMut::new_with_format(&mut framebuffer, 1, 1, 4, format)
                    .unwrap()
                    .draw_batch(&batch);
                let alpha = u32::from(src[3]);
                let rest = 255 - alpha;
                if format.premultiplied() {
                    for channel in 0..3 {
                        premult[channel] = ((u32::from(src[channel]) * alpha
                            + u32::from(premult[channel]) * rest
                            + 127)
                            / 255) as u8;
                    }
                    premult[3] = ((alpha * 255 + u32::from(premult[3]) * rest + 127) / 255) as u8;
                } else {
                    let sa = f64::from(src[3]) / 255.;
                    let da = f64::from(logical[3]) / 255.;
                    let out_alpha = sa + da * (1. - sa);
                    for channel in 0..3 {
                        let value = (f64::from(src[channel]) / 255. * sa
                            + f64::from(logical[channel]) / 255. * da * (1. - sa))
                            / out_alpha;
                        logical[channel] = (value.clamp(0., 1.) * 255. + 0.5) as u8;
                    }
                    logical[3] = (out_alpha * 255. + 0.5) as u8;
                }
                let want = if format.premultiplied() {
                    format.store_premultiplied(premult)
                } else {
                    format.store_straight(logical)
                };
                assert_eq!(
                    framebuffer.as_slice(),
                    want.as_slice(),
                    "{format:?} step {step}"
                );
            }
        }
    }

    #[test]
    fn surface_format_clear_and_fill_leave_padding_untouched() {
        let stride = 3 * 4 + 2;
        let len = stride + 3 * 4 + 5;
        for format in ALL_FORMATS {
            let mut framebuffer = vec![0xEEu8; len];
            let mut surface =
                SurfaceMut::new_with_format(&mut framebuffer, 3, 2, stride, format).unwrap();
            surface.clear([200, 100, 50, 128]);
            surface.fill_rgb_rect(1, 0, 1, 2, [10, 20, 30]);
            let clear_stored = format.store_straight([200, 100, 50, 128]);
            let fill_stored = format.store_straight([10, 20, 30, 255]);
            for row in 0..2 {
                let base = row * stride;
                for x in 0..3 {
                    let want = if x == 1 { fill_stored } else { clear_stored };
                    assert_eq!(
                        &framebuffer[base + x * 4..base + x * 4 + 4],
                        &want,
                        "{format:?} at ({x}, {row})"
                    );
                }
                assert_eq!(&framebuffer[base + 12..base + stride], &[0xEE, 0xEE]);
            }
            assert!(framebuffer[stride + 12..].iter().all(|byte| *byte == 0xEE));
        }
    }

    #[cfg(feature = "soft")]
    #[test]
    fn soft_world_layers_store_in_the_surface_format() {
        let mut world = Batch::default();
        world
            .triangle([
                Vertex::new([-10., -10., 0.], [200, 100, 50, 255]),
                Vertex::new([10., -10., 0.], [200, 100, 50, 255]),
                Vertex::new([0., 10., 0.], [200, 100, 50, 255]),
            ])
            .unwrap();
        let scene = world_scene(&world, [9, 16, 33, 255]);
        let mut plain = Offscreen::new(8, 8).unwrap();
        plain.draw_composition(&scene).unwrap();
        assert_eq!(plain.pixel(4, 4), Some([200, 100, 50, 255]));
        for format in ALL_FORMATS {
            let mut target = Offscreen::new_with_format(8, 8, format).unwrap();
            target.draw_composition(&scene).unwrap();
            assert_eq!(
                target.pixel(4, 4),
                Some(format.store_straight([200, 100, 50, 255])),
                "{format:?}"
            );
        }
    }

    #[test]
    fn layered_translucency_accumulates_premultiplied_color_and_alpha() {
        let mut red = Batch::default();
        red.rect(0., 0., 2., 2., [255, 0, 0, 128]).unwrap();
        let mut green = Batch::default();
        green.rect(0., 0., 2., 2., [0, 255, 0, 128]).unwrap();
        let mut offscreen = Offscreen::new(2, 2).unwrap();
        offscreen
            .draw_composition(&Composition {
                clear: [0, 0, 0, 0],
                camera: Camera::default(),
                layers: [Layer::Flat(&red), Layer::Flat(&green)],
            })
            .unwrap();
        assert_eq!(offscreen.pixel(0, 0), Some([64, 128, 0, 192]));
    }

    #[test]
    fn clear_premultiplies_and_opaque_colors_round_trip_exactly() {
        let mut offscreen = target(1, 1, [255, 0, 0, 128]);
        assert_eq!(offscreen.pixel(0, 0), Some([128, 0, 0, 128]));
        offscreen.clear([10, 20, 30, 255]);
        assert_eq!(offscreen.pixel(0, 0), Some([10, 20, 30, 255]));
        offscreen.clear([1, 2, 3, 4]);
        // Premultiplied storage rounds each color channel against the
        // alpha, so tiny colors at tiny alpha export as zero. Alpha
        // itself stays exact.
        assert_eq!(offscreen.pixel(0, 0), Some([0, 0, 0, 4]));
    }

    #[test]
    fn write_straight_converts_premultiplied_storage_without_allocating() {
        let mut offscreen = Offscreen::new(3, 1).unwrap();
        let mut batch = Batch::default();
        batch.rect(0., 0., 1., 1., [200, 100, 50, 0]).unwrap();
        batch.rect(1., 0., 1., 1., [255, 0, 0, 128]).unwrap();
        batch.rect(2., 0., 1., 1., [10, 20, 30, 255]).unwrap();
        offscreen.draw_batch(&batch);
        let mut straight = [9u8; 12];
        assert_eq!(offscreen.write_straight(&mut straight), Ok(()));
        assert_eq!(straight, [0, 0, 0, 0, 255, 0, 0, 128, 10, 20, 30, 255]);
        // A translucent round trip loses at most the premultiplied
        // rounding step in each channel.
        offscreen.clear([200, 100, 50, 128]);
        let mut straight = [0u8; 12];
        offscreen.write_straight(&mut straight).unwrap();
        assert_eq!(&straight[..4], &[199, 100, 50, 128]);
        // A wrong length buffer fails before anything is written.
        let mut short = [7u8; 8];
        assert_eq!(
            offscreen.write_straight(&mut short),
            Err(Error::InvalidSize)
        );
        assert_eq!(short, [7; 8]);
    }

    #[test]
    fn uniform_opaque_keeps_general_blend_for_a_degenerate_clipped_fan() {
        // Clipping this triangle leaves a fan triangle whose area is
        // about 1e-14 at coordinates near 20. Its computed weights at
        // pixel (14, 8) sum to 1.625 rather than one, and the general
        // premultiplied blend below is what that arithmetic produces.
        // A direct fill of the uniform color would differ here, so the
        // fast path must stay off triangles this thin relative to
        // their coordinate spans.
        let vertex = |x, y, z| Vertex::new([x, y, z], [26, 51, 18, 255]);
        let mut batch = Batch::default();
        batch
            .triangle([
                vertex(19., -7., 1.5),
                vertex(10., 24., -1.5),
                vertex(14.5, 8.5, 1.5),
            ])
            .unwrap();
        let mut offscreen = target(20, 10, [58, 109, 85, 55]);
        offscreen.draw_batch(&batch);
        assert_eq!(offscreen.pixel(14, 8), Some([61, 120, 36, 255]));
    }

    fn reference_covered(tri: &[(f64, f64); 3], px: f64, py: f64) -> bool {
        let signed = (tri[1].0 - tri[0].0) * (tri[2].1 - tri[0].1)
            - (tri[1].1 - tri[0].1) * (tri[2].0 - tri[0].0);
        if signed == 0. {
            return false;
        }
        let (a, b, c) = if signed < 0. {
            (tri[0], tri[2], tri[1])
        } else {
            (tri[0], tri[1], tri[2])
        };
        for (from, to) in [(b, c), (c, a), (a, b)] {
            let w = (to.0 - from.0) * (py - from.1) - (to.1 - from.1) * (px - from.0);
            let dy = to.1 - from.1;
            let top_left = dy < 0. || (dy == 0. && to.0 > from.0);
            if !(w > 0. || (w == 0. && top_left)) {
                return false;
            }
        }
        true
    }

    fn assert_public_uniform_matches(width: u32, height: u32, draws: &[([(f32, f32); 3], Color)]) {
        const SENTINEL: Color = [9, 16, 33, 255];
        let mut expected = filled_pixels(width, height, SENTINEL);
        for (tri, color) in draws {
            let tri64 = (*tri).map(|(x, y)| (f64::from(x), f64::from(y)));
            for y in 0..height {
                for x in 0..width {
                    if reference_covered(&tri64, f64::from(x) + 0.5, f64::from(y) + 0.5) {
                        let index = (y as usize * width as usize + x as usize) * 4;
                        expected[index..index + 4].copy_from_slice(color);
                    }
                }
            }
        }
        let mut batch = Batch::default();
        for (tri, color) in draws {
            batch
                .triangle((*tri).map(|(x, y)| Vertex::new([x, y, 0.], *color)))
                .unwrap();
        }
        let mut offscreen = target(width, height, SENTINEL);
        offscreen.draw_batch(&batch);
        assert_eq!(offscreen.pixels(), expected.as_slice(), "{draws:?}");
    }

    fn stepping_eligible(
        width: u32,
        height: u32,
        tri: &[(f32, f32); 3],
        colors: &[Color; 3],
    ) -> bool {
        let nodes = test_nodes(tri, colors);
        let area = edge(nodes[0], nodes[1], nodes[2].x, nodes[2].y);
        let span_prod = (nodes[0].x.max(nodes[1].x).max(nodes[2].x)
            - nodes[0].x.min(nodes[1].x).min(nodes[2].x)
            + 1.)
            * (nodes[0].y.max(nodes[1].y).max(nodes[2].y)
                - nodes[0].y.min(nodes[1].y).min(nodes[2].y)
                + 1.);
        if area == 0.
            || uniform_opaque(&nodes[0], &nodes[1], &nodes[2], area.abs(), span_prod).is_some()
        {
            return false;
        }
        let b = pixel_bounds(&nodes, width, height);
        let _ = height;
        b.x_end - b.x_start >= 2
            && area.abs() * 16_777_216. >= (b.max_x - b.min_x + 1.) * (b.max_y - b.min_y + 1.)
    }

    fn assert_stepped_matches_direct(
        width: u32,
        height: u32,
        tri: [(f32, f32); 3],
        colors: [Color; 3],
    ) {
        const CLEAR: Color = [58, 109, 85, 55];
        let nodes = test_nodes(&tri, &colors);
        let mut expected = filled_pixels(width, height, premultiplied_bytes(CLEAR));
        if let Some(o) = oriented(nodes) {
            let (v0, v1, v2) = (&o.tri[0], &o.tri[1], &o.tri[2]);
            let b = pixel_bounds(&o.tri, width, height);
            for y in b.y_start..b.y_end {
                for x in b.x_start..b.x_end {
                    let weights = covered_weights(
                        v0,
                        v1,
                        v2,
                        &o.top_left,
                        f64::from(x) + 0.5,
                        f64::from(y) + 0.5,
                    );
                    let Some(weights) = weights else { continue };
                    let index = (y as usize * width as usize + x as usize) * 4;
                    blend_gradient_pixel(&mut expected, index, weights, o.area, [v0, v1, v2]);
                }
            }
        }
        assert_draw_within_one(width, height, tri, colors, CLEAR, &expected);
    }

    fn thin_forced(width: u32, height: u32, tri: &[(f32, f32); 3], colors: &[Color; 3]) -> bool {
        let nodes = test_nodes(tri, colors);
        let Some(o) = oriented(nodes) else {
            return false;
        };
        let (v0, v1, v2) = (&o.tri[0], &o.tri[1], &o.tri[2]);
        let b = pixel_bounds(&o.tri, width, height);
        if b.x_start >= b.x_end || b.y_start >= b.y_end {
            return false;
        }
        let span_prod = (b.max_x - b.min_x + 1.) * (b.max_y - b.min_y + 1.);
        let uniform = uniform_opaque(v0, v1, v2, o.area, span_prod);
        if uniform.is_some() && b.x_end - b.x_start >= 8 {
            return false;
        }
        let uniform_color = uniform_color(&o.tri, uniform, o.area, span_prod);
        let span = Span {
            tri: o.tri,
            top_left: o.top_left,
            area: o.area,
            span_prod,
            x_start: b.x_start,
            x_end: b.x_end,
            y_start_raw: b.y_start,
            y_end_raw: b.y_end,
            uniform_color,
        };
        let clipped_height = b.y_end - b.y_start;
        if uniform.is_none()
            && span.uniform_color.is_none()
            && o.area * 16_777_216. >= span_prod
            && b.x_end - b.x_start >= 2
        {
            thin_stepped_eligible(&span, clipped_height)
        } else {
            thin_eligible(&span, clipped_height)
        }
    }

    fn assert_thin_matches_direct(
        width: u32,
        height: u32,
        tri: [(f32, f32); 3],
        colors: [Color; 3],
    ) {
        const CLEAR: Color = [58, 109, 85, 55];
        let nodes = test_nodes(&tri, &colors);
        let mut expected = filled_pixels(width, height, premultiplied_bytes(CLEAR));
        if let Some(o) = oriented(nodes) {
            let (v0, v1, v2) = (&o.tri[0], &o.tri[1], &o.tri[2]);
            let b = pixel_bounds(&o.tri, width, height);
            let (x_start, x_end, y_start, y_end) = (b.x_start, b.x_end, b.y_start, b.y_end);
            let area = o.area;
            let top_left = o.top_left;
            let span_prod = (b.max_x - b.min_x + 1.) * (b.max_y - b.min_y + 1.);
            let uniform = uniform_opaque(v0, v1, v2, area, span_prod);
            let uniform_color = uniform_color(&o.tri, uniform, area, span_prod);
            for y in y_start..y_end {
                for x in x_start..x_end {
                    let px = f64::from(x) + 0.5;
                    let py = f64::from(y) + 0.5;
                    let Some(weights) = covered_weights(v0, v1, v2, &top_left, px, py) else {
                        continue;
                    };
                    let index = (y as usize * width as usize + x as usize) * 4;
                    if let Some(color) = uniform {
                        expected[index..index + 4].copy_from_slice(&color);
                        continue;
                    }
                    if let Some(fg) = uniform_color {
                        let alpha = u32::from(fg[3]);
                        let rest = 255 - alpha;
                        for (dst, &src) in expected[index..index + 3].iter_mut().zip(&fg[..3]) {
                            let bg = u32::from(*dst);
                            *dst = div255_round(u32::from(src) * alpha + bg * rest) as u8;
                        }
                        let bg_alpha = u32::from(expected[index + 3]);
                        expected[index + 3] = ((alpha * 255 + bg_alpha * rest + 127) / 255) as u8;
                        continue;
                    }
                    blend_gradient_pixel(&mut expected, index, weights, area, [v0, v1, v2]);
                }
            }
        }
        assert_draw_within_one(width, height, tri, colors, CLEAR, &expected);
    }

    fn assert_thin_matches_scan(
        width: u32,
        height: u32,
        tri: [(f64, f64); 3],
        colors: [Color; 3],
        uniform: Option<Color>,
        uniform_color: Option<Color>,
    ) {
        const CLEAR: Color = [58, 109, 85, 55];
        let nodes: [Node; 3] = core::array::from_fn(|i| {
            let (x, y) = tri[i];
            Node {
                x,
                y,
                z: 0.,
                color: colors[i].map(|c| f32::from(c) / 255.),
            }
        });
        let Some(o) = oriented(nodes) else { return };
        let b = pixel_bounds(&o.tri, width, height);
        let (x_start, x_end, y_start, y_end) = (b.x_start, b.x_end, b.y_start, b.y_end);
        let span = Span {
            tri: o.tri,
            top_left: o.top_left,
            area: o.area,
            span_prod: (b.max_x - b.min_x + 1.) * (b.max_y - b.min_y + 1.),
            x_start,
            x_end,
            y_start_raw: b.y_start,
            y_end_raw: b.y_end,
            uniform_color,
        };
        let mut thin = target(width, height, CLEAR);
        let mut scan = target(width, height, CLEAR);
        if x_start < x_end && y_start < y_end {
            thin.target().rasterize_thin(&span, uniform, y_start, y_end);
            scan.target().scan_rows(&span, uniform, y_start, y_end);
        }
        assert_within_one(
            thin.pixels(),
            scan.pixels(),
            &format!("{tri:?} {colors:?} {uniform:?} {uniform_color:?}"),
        );
    }

    #[test]
    fn stepped_gradient_matches_direct_scan_on_random_triangles() {
        const HOSTILE: [f32; 12] = [
            0., 1., -1., 80.5, 160., 48.25, 1e4, -1e6, 1e8, -1e12, 1e20, -1e30,
        ];
        let mut rng = TestRng::new(0x592a_0003);
        let mut eligible = 0usize;
        for i in 0..300 {
            let coord = |rng: &mut TestRng| match i % 4 {
                0 => rng.below(400) as f32 * 0.25 - 20.,
                1 => rng.below(1000) as f32 * 0.1 - 20.,
                2 => (rng.next() % 100_000) as f32 / 1000. - 10.,
                _ => *rng.pick(&HOSTILE) + rng.below(1024) as f32 * 0.25,
            };
            let tri: [(f32, f32); 3] = core::array::from_fn(|_| (coord(&mut rng), coord(&mut rng)));
            let mut colors: [Color; 3] =
                core::array::from_fn(|_| core::array::from_fn(|_| rng.next() as u8));
            if colors[0] == colors[1] && colors[1] == colors[2] {
                colors[1][0] = colors[1][0].wrapping_add(1);
            }
            if stepping_eligible(64, 48, &tri, &colors) {
                eligible += 1;
            }
            assert_stepped_matches_direct(64, 48, tri, colors);
        }
        assert!(eligible >= 40, "stepping path forced only {eligible} times");
    }

    #[test]
    fn stepped_gradient_matches_direct_scan_on_long_spans() {
        let cases = [
            (800, 4, [(0., 0.), (800., 0.), (0., 4.)]),
            (800, 4, [(0., 0.), (800., 4.), (800., 0.)]),
            (4096, 2, [(0., 0.), (4096., 0.), (2048., 2.)]),
            (4096, 2, [(0., 2.), (4096., 2.), (0., 0.)]),
            (8192, 1, [(0., 0.), (8192., 0.), (0., 1.)]),
        ];
        let colors: [Color; 3] = [[255, 17, 3, 200], [3, 249, 61, 170], [19, 23, 251, 90]];
        for (width, height, tri) in cases {
            assert!(
                stepping_eligible(width, height, &tri, &colors),
                "long span {width}x{height} does not force stepping"
            );
            assert_stepped_matches_direct(width, height, tri, colors);
        }
    }

    #[test]
    fn stepped_gradient_matches_direct_scan_on_hostile_magnitudes() {
        let cases = [
            (64, 48, [(1e30, -1e30), (-1e30, 1e30), (1e30, 1e30)]),
            (64, 48, [(1e30, 1e30), (-1e30, -1e30), (-1e30, 1e30)]),
            (64, 48, [(1e20, -20.), (-1e20, 68.), (80., 1e20)]),
            (64, 48, [(-1e12, -1e12), (1e12, -1e12), (0., 1e12)]),
        ];
        let colors: [Color; 3] = [[255, 0, 0, 200], [0, 255, 0, 128], [0, 0, 255, 255]];
        for (width, height, tri) in cases {
            assert!(
                stepping_eligible(width, height, &tri, &colors),
                "hostile {tri:?} does not force stepping"
            );
            assert_stepped_matches_direct(width, height, tri, colors);
        }
        // Geometries from the hostile differential fuzz corpus. The
        // per-weight resync band is what keeps these on the direct
        // coverage and source values; a norm-wide band let stepped
        // signs flip at edge crossings here.
        let fuzz_cases = [
            (
                160,
                48,
                [
                    (1e20, 1e20),
                    (-999_999_999_797.75, -999_999_999_942.25),
                    (244.25, 1e20),
                ],
                [
                    [141, 195, 195, 142],
                    [97, 193, 142, 247],
                    [216, 147, 234, 207],
                ],
            ),
            (
                160,
                48,
                [
                    (190.75, 166.75),
                    (100_000_220.25, 1e20),
                    (-999_999_999_931.5, -999_999_999_859.75),
                ],
                [[154, 202, 9, 199], [237, 213, 104, 27], [13, 237, 57, 88]],
            ),
            (
                160,
                48,
                [
                    (-1e30, 180.),
                    (-999_999_999_990.5, -999_999_999_793.75),
                    (278.25, 147.25),
                ],
                [[8, 140, 219, 67], [126, 217, 192, 58], [24, 32, 64, 136]],
            ),
        ];
        for (width, height, tri, colors) in fuzz_cases {
            assert!(
                stepping_eligible(width, height, &tri, &colors),
                "fuzz hostile {tri:?} does not force stepping"
            );
            assert_stepped_matches_direct(width, height, tri, colors);
        }
    }

    #[test]
    fn stepped_gradient_matches_direct_scan_on_narrow_triangles() {
        // Widths from the stepped gate at 2 up to the old gate at
        // 32, including fractional edges that put pixel centers on
        // the shared diagonal of a quad. The opaque set pins the
        // destination-free variant against the translucent clear
        // the helper draws over.
        let color_sets: [[Color; 3]; 3] = [
            [[255, 17, 3, 200], [3, 249, 61, 170], [19, 23, 251, 90]],
            [[255, 17, 3, 160], [3, 249, 61, 160], [19, 23, 251, 160]],
            [[255, 17, 3, 255], [3, 249, 61, 255], [19, 23, 251, 255]],
        ];
        for colors in color_sets {
            for width in [2., 3.5, 5., 6.25, 7.75, 8., 9.25, 12.5, 16., 24.75, 31.5] {
                for tri in [
                    [(0., 0.), (width, 0.), (width, 16.)],
                    [(0., 0.), (width, 16.), (0., 16.)],
                    [(0.5, 0.5), (width, 3.25), (2.75, 16.)],
                    [(width, 0.), (0., 8.5), (width, 16.)],
                ] {
                    assert!(stepping_eligible(64, 48, &tri, &colors), "{tri:?}");
                    assert_stepped_matches_direct(64, 48, tri, colors);
                }
            }
        }
    }

    #[test]
    fn div255_round_matches_the_rounded_quotient_exhaustively() {
        for n in 0..=255 * 255 {
            assert_eq!(div255_round(n), (n + 127) / 255, "{n}");
        }
    }

    #[test]
    fn stepped_gradient_matches_direct_scan_on_degenerate_and_constant_alpha() {
        // Area ratios past the old 4096 guard: these strips used to
        // fall back to the per-pixel scan with three divisions per
        // covered pixel. Constant vertex alpha, including opaque,
        // takes the premultiplied stepped source.
        let constant: [Color; 3] = [[255, 17, 3, 160], [3, 249, 61, 160], [19, 23, 251, 160]];
        let opaque: [Color; 3] = [[255, 17, 3, 255], [3, 249, 61, 255], [19, 23, 251, 255]];
        let cases = [
            (256, 128, [(0., 0.), (256., 128.), (256.02, 128.)], constant),
            (512, 256, [(0., 0.), (512., 256.), (512.05, 256.)], opaque),
            (
                256,
                128,
                [(10., 0.), (246., 128.), (246.08, 128.)],
                constant,
            ),
            (128, 128, [(0., 0.), (128., 0.), (0., 128.)], constant),
            (128, 128, [(0., 0.), (128., 0.), (0., 128.)], opaque),
            (128, 64, [(2., 8.), (118., 44.), (118., 48.)], constant),
        ];
        for (width, height, tri, colors) in cases {
            assert!(
                stepping_eligible(width, height, &tri, &colors),
                "{tri:?} does not force stepping"
            );
            assert_stepped_matches_direct(width, height, tri, colors);
        }
    }

    #[test]
    fn empty_row_span_is_proven_without_scanning() {
        // The strip crosses this row between pixel centers, so the
        // interval guess is empty; the margin window proves the row
        // empty instead of falling back to a full-row scan.
        let tri = [
            Node {
                x: 0.,
                y: 0.,
                z: 0.,
                color: [1., 0., 0., 1.],
            },
            Node {
                x: 256.,
                y: 128.,
                z: 0.,
                color: [0., 1., 0., 1.],
            },
            Node {
                x: 256.08,
                y: 128.,
                z: 0.,
                color: [0., 0., 1., 1.],
            },
        ];
        let top_left = [
            is_top_left(tri[1], tri[2]),
            is_top_left(tri[2], tri[0]),
            is_top_left(tri[0], tri[1]),
        ];
        let edges = EdgeData::new(&tri);
        assert!(matches!(
            corrected_row_span(&tri, &top_left, &edges, 0, 256, 0.5),
            RowSpan::Empty
        ));
    }

    #[test]
    fn subpixel_strips_match_direct_scan_at_every_phase() {
        // Strips a tenth of a pixel wide cross most rows between
        // centers, so the margin window proves those rows empty and
        // the rest blend. Sweeping the phase in hundredths walks the
        // interval across centers and ties on the stepped and
        // uniform-span paths.
        let colors: [Color; 3] = [[255, 0, 0, 200], [0, 255, 0, 200], [0, 0, 255, 200]];
        for phase in 0..100 {
            let offset = phase as f32 * 0.01 - 0.5;
            let tri = [(offset, 0.), (256. + offset, 128.), (256.1 + offset, 128.)];
            assert!(stepping_eligible(256, 128, &tri, &colors), "{tri:?}");
            assert_stepped_matches_direct(256, 128, tri, colors);
            assert_public_uniform_matches(
                256,
                128,
                &[(
                    [(offset, 0.), (256. + offset, 128.), (256.2 + offset, 128.)],
                    [200, 90, 40, 255],
                )],
            );
        }
    }

    #[test]
    fn thin_gradient_matches_direct_scan_on_diagonal_strips() {
        let colors: [Color; 3] = [[255, 17, 3, 200], [3, 249, 61, 170], [19, 23, 251, 90]];
        let cases = [
            (128, 64, [(2., 8.), (118., 44.), (118., 48.)]),
            (128, 64, [(2., 10.), (118., 46.), (6., 14.)]),
            (128, 64, [(2., 56.), (118., 20.), (118., 16.)]),
            (128, 64, [(2., 54.), (118., 18.), (6., 50.)]),
            (128, 64, [(118., 8.), (10., 56.), (6., 56.)]),
            (128, 128, [(58., 2.), (70., 122.), (66., 122.)]),
            (128, 128, [(70., 2.), (58., 122.), (62., 122.)]),
        ];
        for (width, height, tri) in cases {
            // The narrow vertical strips step instead of taking the
            // thin path since the stepped gate dropped to 2.
            assert!(
                thin_forced(width, height, &tri, &colors)
                    || stepping_eligible(width, height, &tri, &colors),
                "{tri:?}"
            );
            assert_thin_matches_direct(width, height, tri, colors);
        }
    }

    #[test]
    fn thin_uniform_translucent_matches_direct_scan_on_large_triangles() {
        let colors: [Color; 3] = [[200, 90, 40, 128]; 3];
        let cases = [
            (96, 64, [(2., 2.), (94., 4.), (4., 60.)]),
            (128, 64, [(2., 8.), (118., 44.), (118., 48.)]),
            (256, 16, [(4., 4.), (252., 8.), (4., 12.)]),
            (64, 96, [(20., 2.), (44., 94.), (30., 94.)]),
            (96, 96, [(4., 92.), (92., 4.), (88., 2.)]),
        ];
        for (width, height, tri) in cases {
            assert!(thin_forced(width, height, &tri, &colors), "{tri:?}");
            assert_thin_matches_direct(width, height, tri, colors);
        }
    }

    #[test]
    fn thin_matches_scan_on_random_and_hostile_triangles() {
        let mut rng = TestRng::new(0x592a_0005);
        for _ in 0..300 {
            let tri = core::array::from_fn(|_| {
                (random_span_coord(&mut rng), random_span_coord(&mut rng))
            });
            let colors: [Color; 3] =
                core::array::from_fn(|_| core::array::from_fn(|_| rng.next() as u8));
            assert_thin_matches_scan(32, 24, tri, colors, None, None);
        }
        for _ in 0..200 {
            let tri = core::array::from_fn(|_| {
                (random_span_coord(&mut rng), random_span_coord(&mut rng))
            });
            assert_thin_matches_scan(
                32,
                24,
                tri,
                [[200, 90, 40, 128]; 3],
                None,
                Some([200, 90, 40, 128]),
            );
        }
        for _ in 0..100 {
            let tri = core::array::from_fn(|_| {
                (random_span_coord(&mut rng), random_span_coord(&mut rng))
            });
            assert_thin_matches_scan(
                32,
                24,
                tri,
                [[200, 90, 40, 255]; 3],
                Some([200, 90, 40, 255]),
                None,
            );
        }
        let colors: [Color; 3] = [[255, 0, 0, 200], [0, 255, 0, 128], [0, 0, 255, 255]];
        for tri in [
            [(-1e30, -1e30), (1e30, -1e30), (0., 1e30)],
            [(1e30, 1e30), (-1e30, -1e30), (-1e30, 1e30)],
            [(2., 10.), (26., 10.25), (2., 10.5)],
            [(0.5, 0.5), (19.5, 0.5), (0.5, 15.5)],
            [(10.5, 10.5), (12.5, 10.5), (10.5, 12.5)],
            [(0., 0.), (1e300, 1e-300), (0., 10.)],
            [(f64::NAN, 0.), (10., 0.), (0., 10.)],
        ] {
            assert_thin_matches_scan(20, 16, tri, colors, None, None);
        }
    }

    #[test]
    fn thin_gradient_matches_direct_scan_on_quarter_step_triangles() {
        let mut rng = TestRng::new(0x592a_0006);
        let mut forced = 0usize;
        for i in 0..300 {
            let at =
                |rng: &mut TestRng, steps: usize, base: f32| rng.below(steps) as f32 * 0.25 + base;
            let (a, b) = match i % 4 {
                0 => (
                    (at(&mut rng, 96, -8.), at(&mut rng, 112, -8.)),
                    (at(&mut rng, 96, 48.), at(&mut rng, 112, 28.)),
                ),
                1 => (
                    (at(&mut rng, 96, -8.), at(&mut rng, 112, 28.)),
                    (at(&mut rng, 96, 48.), at(&mut rng, 112, -8.)),
                ),
                2 => (
                    (at(&mut rng, 128, 16.), at(&mut rng, 80, -8.)),
                    (at(&mut rng, 128, 16.), at(&mut rng, 80, 36.)),
                ),
                _ => (
                    (at(&mut rng, 80, -8.), at(&mut rng, 64, 16.)),
                    (at(&mut rng, 80, 52.), at(&mut rng, 64, 16.)),
                ),
            };
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            let len = (dx * dx + dy * dy).sqrt();
            let off = ((rng.below(13) as i32) - 6) as f32 * 0.5;
            let mid = ((a.0 + b.0) * 0.5, (a.1 + b.1) * 0.5);
            let raw = (mid.0 - dy / len * off, mid.1 + dx / len * off);
            let c = ((raw.0 * 4.).round() * 0.25, (raw.1 * 4.).round() * 0.25);
            let tri = [a, b, c];
            let mut colors: [Color; 3] =
                core::array::from_fn(|_| core::array::from_fn(|_| rng.next() as u8));
            if colors[0] == colors[1] && colors[1] == colors[2] {
                colors[1][0] = colors[1][0].wrapping_add(1);
            }
            if thin_forced(64, 48, &tri, &colors) {
                forced += 1;
            }
            assert_thin_matches_direct(64, 48, tri, colors);
        }
        assert!(forced >= 80, "thin path forced only {forced} times");
    }

    #[test]
    fn integer_uniform_blend_matches_f64_reference_on_varied_destinations() {
        let mut rng = TestRng::new(0x592a_0004);
        let cases: [(f32, f32); 3] = [(2., 2.), (46., 5.), (20., 30.)];
        let clipped: [(f32, f32); 3] = [(-10., -5.), (60., 8.), (20., 40.)];
        for (tri, src) in [
            (cases, [200, 90, 40, 0]),
            (cases, [200, 90, 40, 1]),
            (cases, [200, 90, 40, 128]),
            (cases, [200, 90, 40, 254]),
            (clipped, [17, 231, 99, 128]),
        ] {
            let mut offscreen = Offscreen::new(48, 32).unwrap();
            for pixel in offscreen.buf_mut().as_chunks_mut::<4>().0 {
                *pixel = core::array::from_fn(|_| rng.next() as u8);
            }
            let before = offscreen.pixels().to_vec();
            let mut batch = Batch::default();
            batch
                .triangle(tri.map(|(x, y)| Vertex::new([x, y, 0.], src)))
                .unwrap();
            offscreen.draw_batch(&batch);
            let tri64 = tri.map(|(x, y)| (f64::from(x), f64::from(y)));
            for y in 0..32u32 {
                for x in 0..48u32 {
                    let index = (y as usize * 48 + x as usize) * 4;
                    let dst: Color = before[index..index + 4].try_into().unwrap();
                    let want = if reference_covered(&tri64, f64::from(x) + 0.5, f64::from(y) + 0.5)
                    {
                        reference_blend(dst, src)
                    } else {
                        dst
                    };
                    assert_eq!(
                        &offscreen.pixels()[index..index + 4],
                        &want,
                        "{src:?} at ({x}, {y})"
                    );
                }
            }
        }
    }

    fn random_span_coord(rng: &mut TestRng) -> f64 {
        const HOSTILE: [f64; 10] = [-1e30, -20., -1., 0., 0.5, 3., 7., 20., 1e30, -0.5];
        if rng.below(5) == 0 {
            *rng.pick(&HOSTILE)
        } else {
            rng.below(72) as f64 * 0.5 - 8.
        }
    }

    #[test]
    fn uniform_span_matches_the_per_pixel_scan_on_random_triangles() {
        let mut rng = TestRng::new(0x592a_0001);
        for _ in 0..400 {
            let tri = core::array::from_fn(|_| {
                (random_span_coord(&mut rng), random_span_coord(&mut rng))
            });
            assert_thin_matches_scan(
                20,
                16,
                tri,
                [[200, 100, 50, 255]; 3],
                Some([200, 100, 50, 255]),
                None,
            );
        }
    }

    #[test]
    fn uniform_triangles_match_reference_coverage_on_random_triangles() {
        let mut rng = TestRng::new(0x592a_0002);
        for _ in 0..300 {
            // Quarter steps put pixel centers exactly on edges often,
            // which exercises the top-left tie in both directions.
            let tri = core::array::from_fn(|_| {
                (
                    rng.below(193) as f32 * 0.25 - 10.,
                    rng.below(145) as f32 * 0.25 - 8.,
                )
            });
            assert_public_uniform_matches(28, 20, &[(tri, [200, 100, 50, 255])]);
        }
    }

    #[test]
    fn uniform_span_covers_edges_clipping_and_shared_edges_like_the_scan() {
        let cases: &[[(f32, f32); 3]] = &[
            [(2., 18.), (26., 18.), (26., 2.)],
            [(2., 2.), (26., 2.), (26., 18.)],
            [(4., 3.), (24., 3.), (14., 19.)],
            [(4., 19.), (24., 19.), (14., 3.)],
            [(5., 2.), (25., 10.), (5., 18.)],
            [(23., 2.), (23., 18.), (3., 10.)],
            [(14., 2.), (26., 18.), (2., 18.)],
            [(10.5, 10.5), (12.5, 10.5), (10.5, 12.5)],
            [(10., 10.), (11., 10.), (10., 11.)],
            [(2.5, 2.5), (18.5, 2.5), (2.5, 18.5)],
            [(-10., 5.), (20., 5.), (5., 25.)],
            [(-10., -10.), (35., -5.), (-5., 25.)],
            [(40., 40.), (50., 40.), (40., 50.)],
            [(2., 10.), (26., 10.25), (2., 10.5)],
        ];
        for tri in cases {
            assert_public_uniform_matches(28, 20, &[(*tri, [200, 100, 50, 255])]);
        }
        // Two triangles share the diagonal through pixel centers. The
        // reference applies them in order, so a span that draws the
        // shared edge twice, or not at all, disagrees on the diagonal.
        assert_public_uniform_matches(
            28,
            28,
            &[
                ([(2., 2.), (26., 2.), (26., 26.)], [255, 0, 0, 255]),
                ([(2., 2.), (26., 26.), (2., 26.)], [0, 0, 255, 255]),
            ],
        );
        for tri in [
            [(2., 10.), (26., 10.), (14., 10.0001)],
            [(400., 400.), (420., 400.), (400., 420.)],
            [(-1e30, -1e30), (1e30, -1e30), (0., 1e30)],
            [(-20., -20.), (40., -20.), (-20., 40.)],
            [(0.5, 0.5), (19.5, 0.5), (0.5, 15.5)],
        ] {
            assert_thin_matches_scan(
                20,
                16,
                tri,
                [[200, 100, 50, 255]; 3],
                Some([200, 100, 50, 255]),
                None,
            );
        }
    }

    #[test]
    fn vertex_colors_interpolate_to_the_barycentric_average() {
        let vertex = |x, y, color| Vertex::new([x, y, 0.], color);
        let mut batch = Batch::default();
        batch
            .triangle([
                vertex(0., 0., [255, 0, 0, 255]),
                vertex(9., 0., [0, 255, 0, 255]),
                vertex(0., 9., [0, 0, 255, 255]),
            ])
            .unwrap();
        let mut offscreen = target(9, 9, [9; 4]);
        offscreen.draw_batch(&batch);
        // Center (2.5, 2.5) has weights 4/9, 5/18, 5/18.
        assert_close(offscreen.pixel(2, 2).unwrap(), [113, 71, 71, 255]);
        // Center (0.5, 0.5) sits close to the red vertex.
        assert_close(offscreen.pixel(0, 0).unwrap(), [227, 14, 14, 255]);
        assert_eq!(offscreen.pixel(8, 8), Some([0, 0, 0, 9]));
    }

    #[test]
    fn draw_order_and_layers_follow_the_composition() {
        let mut red = Batch::default();
        red.rect(0., 0., 4., 2., [255, 0, 0, 255]).unwrap();
        let mut blue = Batch::default();
        blue.rect(2., 0., 2., 2., [0, 0, 255, 128]).unwrap();
        let mut offscreen = Offscreen::new(4, 2).unwrap();
        offscreen
            .draw_composition(&Composition {
                clear: [0, 255, 0, 255],
                camera: Camera::default(),
                layers: [Layer::Empty, Layer::Flat(&red), Layer::Flat(&blue)],
            })
            .unwrap();
        assert_eq!(offscreen.pixel(0, 0), Some([255, 0, 0, 255]));
        assert_close(offscreen.pixel(3, 1).unwrap(), [127, 0, 128, 255]);
        // Reversing the layers reverses which color lands on top.
        offscreen
            .draw_composition(&Composition {
                clear: [0, 255, 0, 255],
                camera: Camera::default(),
                layers: [Layer::Flat(&blue), Layer::Flat(&red)],
            })
            .unwrap();
        assert_eq!(offscreen.pixel(3, 1), Some([255, 0, 0, 255]));
    }

    #[test]
    fn backdrop_draws_like_flat_and_ignores_z_offscreen() {
        // A translucent rect (the span path) plus a triangle (the
        // general path), both with Z outside the flat clip range.
        // The backdrop ignores Z, so its pixels match the same
        // geometry at Z zero drawn flat, diagonal included.
        let raised = |z| {
            let mut batch = Batch::default();
            batch.rect(0., 0., 4., 3., [255, 0, 0, 128]).unwrap();
            batch
                .triangle(
                    [[0., 3., z], [4., 3., z], [2., 0., z]]
                        .map(|p| Vertex::new(p, [0, 0, 255, 128])),
                )
                .unwrap();
            for vertex in batch.edit(0..6).unwrap() {
                vertex.position[2] = z;
            }
            batch
        };
        let flat = raised(0.);
        let backdrop = raised(7.);
        let mut want = Offscreen::new(4, 3).unwrap();
        want.draw_composition(&Composition {
            clear: [0, 255, 0, 255],
            camera: Camera::default(),
            layers: [Layer::Flat(&flat)],
        })
        .unwrap();
        let mut got = Offscreen::new(4, 3).unwrap();
        got.draw_composition(&Composition {
            clear: [0, 255, 0, 255],
            camera: Camera::default(),
            layers: [Layer::Backdrop(&backdrop)],
        })
        .unwrap();
        assert_eq!(got.pixels(), want.pixels());
        assert_ne!(got.pixel(0, 0), Some([0, 255, 0, 255]));
    }

    #[test]
    fn nonempty_world_is_rejected_without_touching_pixels() {
        let flat = Batch::default();
        let mut world = Batch::default();
        world
            .triangle([Vertex::new([0., 0., 0.], [255; 4]); 3])
            .unwrap();
        let mut offscreen = target(2, 2, [7, 8, 9, 255]);
        #[cfg(not(feature = "soft"))]
        let before = offscreen.pixels().to_vec();
        let rejected = offscreen.draw_composition(&Composition {
            clear: [255; 4],
            camera: Camera::default(),
            layers: [Layer::Flat(&flat), Layer::World(&world)],
        });
        #[cfg(feature = "soft")]
        {
            // The soft renderer draws world layers. This triangle
            // is degenerate at the screen center, so only the
            // clear lands.
            assert_eq!(rejected, Ok(()));
            assert!(offscreen.pixels().iter().all(|&b| b == 255));
        }
        #[cfg(not(feature = "soft"))]
        {
            assert_eq!(rejected, Err(Error::UnsupportedLayer));
            assert_eq!(offscreen.pixels(), before.as_slice());
        }
        // An empty world layer draws nothing.
        let empty = Batch::default();
        offscreen
            .draw_composition(&world_scene(&empty, [1, 2, 3, 255]))
            .unwrap();
        assert_eq!(offscreen.pixel(0, 0), Some([1, 2, 3, 255]));
    }

    #[test]
    fn triangles_past_the_outermost_centers_draw_nothing() {
        let clear = [7, 8, 9, 255];
        let red = [255, 0, 0, 255];
        // Each rectangle stays strictly past every pixel center on one
        // axis, or wholly beyond one Z plane. The old path reached the
        // same pixels through the clamped loop and the Z clip.
        let mut batch = Batch::default();
        for rect in [
            crate::Rect::new(-3., -1., 2., 5.),
            crate::Rect::new(-1., -1., 1.25, 5.),
            crate::Rect::new(3.6, -1., 2., 5.),
            crate::Rect::new(-1., -3., 6., 2.),
            crate::Rect::new(-1., -1., 6., 1.25),
            crate::Rect::new(-1., 2.6, 6., 2.),
        ] {
            batch
                .rect(
                    rect.origin.x,
                    rect.origin.y,
                    rect.size.width,
                    rect.size.height,
                    red,
                )
                .unwrap();
        }
        for z in [2., -2.] {
            batch
                .triangle([
                    Vertex::new([0., 0., z], red),
                    Vertex::new([4., 0., z], red),
                    Vertex::new([0., 3., z], red),
                ])
                .unwrap();
        }
        let mut offscreen = target(4, 3, clear);
        offscreen.draw_batch(&batch);
        for pixel in offscreen.pixels().as_chunks::<4>().0 {
            assert_eq!(pixel, &clear);
        }
        // A center exactly on the near edge is inside under the top-left
        // rule, so the strict cull keeps these two rectangles whole.
        let mut batch = Batch::default();
        batch.rect(0.5, 0., 1., 3., red).unwrap();
        let mut offscreen = target(4, 3, clear);
        offscreen.draw_batch(&batch);
        assert_eq!(offscreen.pixel(0, 1), Some(red));
        assert_eq!(offscreen.pixel(1, 1), Some(clear));
        assert_eq!(offscreen.pixel(2, 1), Some(clear));
        let mut batch = Batch::default();
        batch.rect(3.5, 0., 4., 3., red).unwrap();
        let mut offscreen = target(4, 3, clear);
        offscreen.draw_batch(&batch);
        assert_eq!(offscreen.pixel(3, 1), Some(red));
        assert_eq!(offscreen.pixel(2, 1), Some(clear));
    }

    #[test]
    fn clipping_covers_bounds_hostile_coordinates_and_the_z_range() {
        let mut batch = Batch::default();
        batch.rect(-2., -2., 3., 3., [255, 0, 0, 255]).unwrap();
        let mut offscreen = target(3, 3, [0; 4]);
        offscreen.draw_batch(&batch);
        assert_eq!(offscreen.pixel(0, 0), Some([255, 0, 0, 255]));
        assert_eq!(offscreen.pixel(1, 0), Some([0; 4]));
        assert_eq!(offscreen.pixel(0, 1), Some([0; 4]));

        let vertex = |x, y, z, color| Vertex::new([x, y, z], color);
        let mut hostile = Batch::default();
        hostile
            .triangle([
                vertex(-1e30, -1e30, 0., [0, 255, 0, 255]),
                vertex(1e30, -1e30, 0., [0, 255, 0, 255]),
                vertex(0., 1e30, 0., [0, 255, 0, 255]),
            ])
            .unwrap();
        hostile
            .triangle([
                vertex(f32::NAN, 0., 0., [255; 4]),
                vertex(3., 0., 0., [255; 4]),
                vertex(0., 3., 0., [255; 4]),
            ])
            .unwrap();
        hostile
            .triangle([
                vertex(f32::INFINITY, 0., 0., [255; 4]),
                vertex(3., 0., 0., [255; 4]),
                vertex(0., 3., 0., [255; 4]),
            ])
            .unwrap();
        // Collinear vertices cover no pixel centers.
        hostile
            .triangle([
                vertex(0., 0., 0., [255; 4]),
                vertex(1., 1., 0., [255; 4]),
                vertex(2., 2., 0., [255; 4]),
            ])
            .unwrap();
        offscreen.draw_batch(&hostile);
        for pixel in offscreen.pixels().as_chunks::<4>().0 {
            assert_eq!(pixel, &[0, 255, 0, 255]);
        }

        // Z outside the flat range clips, as the ortho projection does.
        let mut slanted = Batch::default();
        slanted
            .triangle([
                vertex(0., 0., 0., [255, 0, 0, 255]),
                vertex(4., 0., 2., [255, 0, 0, 255]),
                vertex(0., 2., 0., [255, 0, 0, 255]),
            ])
            .unwrap();
        // A full triangle beyond the Z range draws nothing.
        slanted
            .triangle([
                vertex(0., 0., 2., [255; 4]),
                vertex(2., 0., 2., [255; 4]),
                vertex(0., 2., 2., [255; 4]),
            ])
            .unwrap();
        let mut offscreen = target(2, 2, [0; 4]);
        offscreen.draw_batch(&slanted);
        assert_eq!(offscreen.pixel(0, 0), Some([255, 0, 0, 255]));
        assert_eq!(offscreen.pixel(1, 0), Some([255, 0, 0, 255]));
        assert_eq!(offscreen.pixel(0, 1), Some([255, 0, 0, 255]));
        assert_eq!(offscreen.pixel(1, 1), Some([0; 4]));
    }

    type RgbRect = (i32, i32, u32, u32, [u8; 3]);
    type Box4 = (i32, i32, i32, i32);

    fn fill_via_batch(offscreen: &mut Offscreen, rects: &[RgbRect]) {
        let mut batch = Batch::default();
        batch.reserve_triangles(2 * rects.len()).unwrap();
        for &(x, y, width, height, [red, green, blue]) in rects {
            batch
                .rect(
                    x as f32,
                    y as f32,
                    width as f32,
                    height as f32,
                    [red, green, blue, 255],
                )
                .unwrap();
        }
        offscreen.draw_batch(&batch);
    }

    fn fill_direct(offscreen: &mut Offscreen, rects: &[RgbRect]) {
        for &(x, y, width, height, rgb) in rects {
            offscreen.fill_rgb_rect(x, y, width, height, rgb);
        }
    }

    #[test]
    fn fill_rgb_rect_matches_the_batch_path_for_random_rectangles() {
        let mut rng = TestRng::new(0x0ff5_5eed);
        for _ in 0..200 {
            let width = 1 + rng.below(17);
            let height = 1 + rng.below(13);
            let rects: Vec<RgbRect> = (0..12)
                .map(|_| {
                    (
                        rng.below(width + 18) as i32 - 9,
                        rng.below(height + 18) as i32 - 9,
                        rng.below(width + 8) as u32,
                        rng.below(height + 8) as u32,
                        core::array::from_fn(|_| rng.next() as u8),
                    )
                })
                .collect();
            // Random clears include translucent destinations. Opaque
            // fills overwrite them exactly, as the batch path does.
            let clear = core::array::from_fn(|_| rng.next() as u8);
            let mut via_batch = target(width as u32, height as u32, clear);
            let mut direct = target(width as u32, height as u32, clear);
            fill_via_batch(&mut via_batch, &rects);
            fill_direct(&mut direct, &rects);
            assert_eq!(direct.pixels(), via_batch.pixels(), "{rects:?}");
        }
    }

    /// Fill one rectangle on a 5 by 4 target and check every pixel
    /// against the expected clipped box, far edges exclusive.
    fn assert_clipped_fill(rect: RgbRect, (x1, y1, x2, y2): (i32, i32, i32, i32)) {
        let mut direct = target(5, 4, [10, 20, 30, 128]);
        let before = direct.pixels().to_vec();
        let ptr = direct.pixels().as_ptr();
        fill_direct(&mut direct, &[rect]);
        assert_eq!(direct.pixels().as_ptr(), ptr, "{rect:?}");
        assert_eq!(direct.pixels().len(), before.len(), "{rect:?}");
        for y in 0..4_i32 {
            for x in 0..5_i32 {
                let index = (y as usize * 5 + x as usize) * 4;
                let want = if (x1..x2).contains(&x) && (y1..y2).contains(&y) {
                    [rect.4[0], rect.4[1], rect.4[2], 255]
                } else {
                    before[index..index + 4].try_into().unwrap()
                };
                assert_eq!(
                    direct.pixel(x as u32, y as u32),
                    Some(want),
                    "{rect:?} at ({x}, {y})"
                );
            }
        }
    }

    #[test]
    fn fill_rgb_rect_clips_at_every_edge_and_leaves_the_rest_untouched() {
        let red = [255, 0, 0];
        let empty = (0, 0, 0, 0);
        // Each case gives the rectangle and the clipped box it should
        // land on. Empty boxes end exactly on an edge, start past the
        // far edge, or have zero area.
        let cases: &[(RgbRect, Box4)] = &[
            ((-1, -1, 2, 2, red), (0, 0, 1, 1)),
            ((-1, 0, 2, 1, red), (0, 0, 1, 1)),
            ((0, -1, 1, 2, red), (0, 0, 1, 1)),
            ((4, 0, 3, 1, red), (4, 0, 5, 1)),
            ((0, 3, 1, 3, red), (0, 3, 1, 4)),
            ((-3, 1, 3, 1, red), empty),
            ((1, -2, 1, 2, red), empty),
            ((5, 1, 1, 1, red), empty),
            ((1, 4, 1, 1, red), empty),
            ((0, 0, 0, 4, red), empty),
            ((0, 0, 5, 0, red), empty),
            ((2, 2, 0, 0, red), empty),
            ((-2, -3, 20, 20, red), (0, 0, 5, 4)),
        ];
        for &(rect, want) in cases {
            assert_clipped_fill(rect, want);
        }
        // Origins and sizes at the i32 and u32 limits overflow i32 and
        // u32 when added, so the clip has to widen or saturate.
        let rgb = [1, 2, 3];
        let full = (0, 0, 5, 4);
        let empty = (0, 0, 0, 0);
        let cases: &[(RgbRect, Box4)] = &[
            ((i32::MIN, i32::MIN, u32::MAX, u32::MAX, rgb), full),
            ((i32::MIN, 0, u32::MAX, 1, rgb), (0, 0, 5, 1)),
            ((0, i32::MIN, 1, u32::MAX, rgb), (0, 0, 1, 4)),
            ((0, 0, u32::MAX, u32::MAX, rgb), full),
            ((-1, -1, u32::MAX, u32::MAX, rgb), full),
            ((i32::MIN, i32::MIN, 1, 1, rgb), empty),
            ((i32::MAX, i32::MAX, u32::MAX, u32::MAX, rgb), empty),
            ((i32::MAX, 0, u32::MAX, u32::MAX, rgb), empty),
            ((0, i32::MAX, u32::MAX, u32::MAX, rgb), empty),
            ((i32::MIN, 0, 0, u32::MAX, rgb), empty),
            ((0, i32::MIN, u32::MAX, 0, rgb), empty),
            ((-5, 0, 5, u32::MAX, rgb), empty),
            ((-5, 0, 6, 1, rgb), (0, 0, 1, 1)),
            ((4, 3, u32::MAX, 2, rgb), (4, 3, 5, 4)),
        ];
        for &(rect, want) in cases {
            assert_clipped_fill(rect, want);
        }
    }

    #[test]
    fn fill_rgb_rect_keeps_call_order_against_the_batch_path() {
        // Overlapping opaque rectangles. The last call wins in each
        // overlap, in the same order on both paths.
        let rects: &[RgbRect] = &[
            (0, 0, 4, 4, [255, 0, 0]),
            (2, 0, 4, 4, [0, 255, 0]),
            (1, 1, 4, 2, [0, 0, 255]),
            (3, 3, 4, 4, [255, 255, 0]),
            (-2, -2, 3, 3, [1, 2, 3]),
            (5, 0, 9, 9, [4, 5, 6]),
        ];
        let mut via_batch = target(8, 6, [9, 16, 33, 255]);
        let mut direct = target(8, 6, [9, 16, 33, 255]);
        fill_via_batch(&mut via_batch, rects);
        fill_direct(&mut direct, rects);
        assert_eq!(direct.pixels(), via_batch.pixels());
        assert_eq!(direct.pixel(3, 0), Some([0, 255, 0, 255]));
        assert_eq!(direct.pixel(2, 1), Some([0, 0, 255, 255]));
        assert_eq!(direct.pixel(0, 0), Some([1, 2, 3, 255]));

        // Interleaving with a translucent batch rectangle matches the
        // all-batch sequence in both orders. A direct fill after the
        // translucent draw overwrites it with no blend residue.
        let mut translucent = Batch::default();
        translucent.rect(0., 0., 8., 6., [0, 0, 255, 128]).unwrap();
        let fills: &[RgbRect] = &[(0, 0, 8, 6, [255, 0, 0]), (2, 2, 2, 2, [9, 9, 9])];
        for direct_first in [true, false] {
            let (pre, post): (&[RgbRect], &[RgbRect]) = if direct_first {
                (fills, &[])
            } else {
                (&[], &fills[1..])
            };
            let mut direct = target(8, 6, [9, 16, 33, 255]);
            let mut via_batch = target(8, 6, [9, 16, 33, 255]);
            fill_direct(&mut direct, pre);
            fill_via_batch(&mut via_batch, pre);
            direct.draw_batch(&translucent);
            via_batch.draw_batch(&translucent);
            fill_direct(&mut direct, post);
            fill_via_batch(&mut via_batch, post);
            assert_eq!(direct.pixels(), via_batch.pixels(), "{direct_first}");
            if !direct_first {
                assert_eq!(direct.pixel(2, 2), Some([9, 9, 9, 255]));
            }
        }
    }

    #[test]
    fn rect_span_covers_fractional_centers_and_blends_like_the_general_path() {
        let rects: &[(f32, f32, f32, f32)] = &[
            (0., 0., 1., 1.),
            (2., 2., 1., 1.),
            (0.25, 0.25, 1., 1.),
            (0.5, 0., 1., 3.),
            (0.5, 0.5, 2., 2.),
            (-0.5, -0.5, 1., 1.),
            (0.6, 0.6, 1.3, 1.7),
            (1.1, 0.9, 0.2, 0.2),
            (-0.75, -1.25, 2., 3.),
            (-1., -1., 3., 3.),
            (4., 3., 4., 4.),
            (2., 2., -1., -1.),
            (3., 1., -2., 2.),
            (1., 3., 2., -2.),
            (1., 0., 0., 3.),
            (0., 1., 3., 0.),
            (1., 1., 0., 0.),
            (-5., 0., 3., 2.),
            (0., -5., 2., 3.),
            (9., 0., 2., 2.),
            (0., 9., 2., 2.),
        ];
        for &(x, y, w, h) in rects {
            for &alpha in &[0u8, 1, 127, 128, 254, 255] {
                let src = [200, 100, 50, alpha];
                let mut batch = Batch::default();
                batch.rect(x, y, w, h, src).unwrap();
                let mut offscreen = target(6, 5, [30, 60, 90, 200]);
                let before = offscreen.pixels().to_vec();
                offscreen.draw_batch(&batch);
                for py in 0..5u32 {
                    for px in 0..6u32 {
                        let index = (py as usize * 6 + px as usize) * 4;
                        let dst: Color = before[index..index + 4].try_into().unwrap();
                        let want = if rect_covers(x, y, w, h, px, py) {
                            reference_blend(dst, src)
                        } else {
                            dst
                        };
                        assert_eq!(
                            offscreen.pixel(px, py),
                            Some(want),
                            "rect ({x}, {y}, {w}, {h}) alpha {alpha} at ({px}, {py})"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn random_fractional_rectangles_match_center_coverage_and_blend() {
        let mut rng = TestRng::new(0x5eed_1234);
        for case in 0..200 {
            let (w, h) = (12u32, 10u32);
            let quarter =
                |rng: &mut TestRng, range: usize| ((rng.below(range) as i32) - 12) as f32 * 0.25;
            let (x, y) = (quarter(&mut rng, 60), quarter(&mut rng, 52));
            let (rw, rh) = (quarter(&mut rng, 56), quarter(&mut rng, 48));
            let src = core::array::from_fn(|_| rng.next() as u8);
            let clear = core::array::from_fn(|_| rng.next() as u8);
            let mut batch = Batch::default();
            batch.rect(x, y, rw, rh, src).unwrap();
            let mut offscreen = target(w, h, clear);
            let before = offscreen.pixels().to_vec();
            offscreen.draw_batch(&batch);
            for py in 0..h {
                for px in 0..w {
                    let index = (py as usize * w as usize + px as usize) * 4;
                    let dst: Color = before[index..index + 4].try_into().unwrap();
                    let want = if rect_covers(x, y, rw, rh, px, py) {
                        reference_blend(dst, src)
                    } else {
                        dst
                    };
                    assert_eq!(
                        offscreen.pixel(px, py),
                        Some(want),
                        "case {case} rect ({x}, {y}, {rw}, {rh}) src {src:?} at ({px}, {py})"
                    );
                }
            }
        }
    }

    #[test]
    fn overlapping_rectangles_blend_in_lay_order() {
        let rects: &[(f32, f32, f32, f32, Color)] = &[
            (0., 0., 4., 3., [255, 0, 0, 128]),
            (1., 1., 4., 3., [0, 255, 0, 77]),
            (2., 0., 2., 4., [0, 0, 255, 255]),
            (0.5, 0.5, 3., 2., [200, 100, 50, 200]),
            (3., 3., -2., -1., [10, 20, 30, 0]),
        ];
        for reverse in [false, true] {
            let mut batch = Batch::default();
            let ordered: Vec<_> = if reverse {
                rects.iter().rev().copied().collect()
            } else {
                rects.to_vec()
            };
            for &(x, y, w, h, color) in &ordered {
                batch.rect(x, y, w, h, color).unwrap();
            }
            let mut offscreen = target(5, 4, [10, 20, 30, 128]);
            let before = offscreen.pixels().to_vec();
            offscreen.draw_batch(&batch);
            for py in 0..4u32 {
                for px in 0..5u32 {
                    let index = (py as usize * 5 + px as usize) * 4;
                    let mut want: Color = before[index..index + 4].try_into().unwrap();
                    for &(x, y, w, h, color) in &ordered {
                        if rect_covers(x, y, w, h, px, py) {
                            want = reference_blend(want, color);
                        }
                    }
                    assert_eq!(
                        offscreen.pixel(px, py),
                        Some(want),
                        "reverse {reverse} at ({px}, {py})"
                    );
                }
            }
        }
    }

    #[test]
    fn rect_span_accepts_either_diagonal_of_a_rect_pair() {
        // Either diagonal in either winding spans the same rect.
        // A shared corner with disagreeing colors, a raised
        // vertex or a degenerate size still falls back instead of
        // drawing through a stale pattern.
        let mut batch = Batch::default();
        batch.rect(0.5, 1., 2., 3., [200, 100, 50, 128]).unwrap();
        let tris = batch.vertices().as_chunks::<3>().0;
        assert_eq!(
            rect_span_z::<false>(&tris[0], &tris[1], 6, 5),
            Some((0, 2, 1, 4, [200, 100, 50, 128], true))
        );
        let mut recolored = tris[1];
        recolored[0].color = [0, 0, 0, 128];
        assert!(rect_span_z::<false>(&tris[0], &recolored, 6, 5).is_none());
        let mut raised = tris[0];
        raised[1].position[2] = 0.5;
        assert!(rect_span_z::<false>(&raised, &tris[1], 6, 5).is_none());
        let reversed = [tris[0][0], tris[0][2], tris[0][1]];
        assert_eq!(
            rect_span_z::<false>(&reversed, &tris[1], 6, 5),
            Some((0, 2, 1, 4, [200, 100, 50, 128], true))
        );
        let (a, b, c, d) = (tris[0][0], tris[0][1], tris[0][2], tris[1][2]);
        assert_eq!(
            rect_span_z::<false>(&[a, b, d], &[b, c, d], 6, 5),
            Some((0, 2, 1, 4, [200, 100, 50, 128], true))
        );
        // A mirrored rect is still a rect: its corners classify
        // the same way with left and right exchanged.
        let mut mirrored = Batch::default();
        mirrored.rect(2., 1., -1., 2., [200, 100, 50, 128]).unwrap();
        let pair = mirrored.vertices().as_chunks::<3>().0;
        assert_eq!(
            rect_span_z::<false>(&pair[0], &pair[1], 6, 5),
            Some((1, 2, 1, 3, [200, 100, 50, 128], true))
        );
        for (x, y, w, h) in [(1., 1., 0., 2.), (1., 1., 2., 0.)] {
            let mut other = Batch::default();
            other.rect(x, y, w, h, [200, 100, 50, 128]).unwrap();
            let pair = other.vertices().as_chunks::<3>().0;
            assert!(
                rect_span_z::<false>(&pair[0], &pair[1], 6, 5).is_none(),
                "rect ({x}, {y}, {w}, {h})"
            );
        }
    }

    #[test]
    fn rect_span_culls_pairs_outside_every_edge() {
        // Fully outside pairs return an empty span on every edge, so
        // draw_batch skips both triangles. A right edge at exactly
        // 0.5 still covers no center, while 0.6 covers the first
        // column. The cull runs before the depth checks, so a culled
        // pair keeps the empty span even with nonzero depth.
        let color = [200, 100, 50, 128];
        for (x, y, w, h) in [
            (-5., 1., 2., 2.),
            (10., 1., 2., 2.),
            (1., -5., 2., 2.),
            (1., 10., 2., 2.),
        ] {
            let mut batch = Batch::default();
            batch.rect(x, y, w, h, color).unwrap();
            let pair = batch.vertices().as_chunks::<3>().0;
            assert_eq!(
                rect_span_z::<false>(&pair[0], &pair[1], 6, 5),
                Some((0, 0, 0, 0, color, true)),
                "rect ({x}, {y}, {w}, {h})"
            );
        }
        let mut edge = Batch::default();
        edge.rect(-1., 0., 1.5, 2., color).unwrap();
        let pair = edge.vertices().as_chunks::<3>().0;
        assert_eq!(
            rect_span_z::<false>(&pair[0], &pair[1], 6, 5),
            Some((0, 0, 0, 0, color, true))
        );
        let mut inside = Batch::default();
        inside.rect(-1., 0., 1.6, 2., color).unwrap();
        let pair = inside.vertices().as_chunks::<3>().0;
        assert_eq!(
            rect_span_z::<false>(&pair[0], &pair[1], 6, 5),
            Some((0, 1, 0, 2, color, true))
        );
        let mut raised = Batch::default();
        raised.rect(10., 1., 2., 2., color).unwrap();
        let pair = raised.vertices().as_chunks::<3>().0;
        let (mut first, second) = (pair[0], pair[1]);
        first[0].position[2] = 0.5;
        assert_eq!(
            rect_span_z::<false>(&first, &second, 6, 5),
            Some((0, 0, 0, 0, color, true))
        );
    }

    #[test]
    fn rect_gradient_span_accepts_an_opaque_horizontal_gradient_pair() {
        let vertex = |x, y, color| Vertex::new([x, y, 0.], color);
        let left = [10, 20, 30, 255];
        let right = [200, 100, 50, 255];
        let pair = [
            [
                vertex(0.5, 1., left),
                vertex(4.5, 1., right),
                vertex(4.5, 4., right),
            ],
            [
                vertex(0.5, 1., left),
                vertex(4.5, 4., right),
                vertex(0.5, 4., left),
            ],
        ];
        assert_eq!(
            rect_gradient_span_z(&pair[0], &pair[1], 6, 5, false),
            Some((0, 4, 1, 4, 0.5, 4.5, left, right, false))
        );
        // A translucent horizontal gradient and a mismatched
        // bottom-left corner keep the general path.
        let faded = [left, right].map(|c| [c[0], c[1], c[2], 128]);
        let translucent = [
            [
                vertex(0.5, 1., faded[0]),
                vertex(4.5, 1., faded[1]),
                vertex(4.5, 4., faded[1]),
            ],
            [
                vertex(0.5, 1., faded[0]),
                vertex(4.5, 4., faded[1]),
                vertex(0.5, 4., faded[0]),
            ],
        ];
        assert!(rect_gradient_span_z(&translucent[0], &translucent[1], 6, 5, false).is_none());
        let vertical = [
            [
                vertex(0.5, 1., left),
                vertex(4.5, 1., left),
                vertex(4.5, 4., right),
            ],
            [
                vertex(0.5, 1., left),
                vertex(4.5, 4., right),
                vertex(0.5, 4., right),
            ],
        ];
        assert_eq!(
            rect_gradient_span_z(&vertical[0], &vertical[1], 6, 5, false),
            Some((0, 4, 1, 4, 1.0, 4.0, left, right, true))
        );
        let mut mismatched = pair;
        mismatched[1][2].color = [1, 2, 3, 255];
        assert!(rect_gradient_span_z(&mismatched[0], &mismatched[1], 6, 5, false).is_none());
    }

    #[test]
    fn gradient_rect_with_extreme_coordinates_matches_separate_triangles() {
        // At this scale the general path's edge weights cancel
        // below f64 resolution near the diagonal, so the span
        // selector must refuse the pair and keep general coverage.
        let vertex = |x, y, color| Vertex::new([x, y, 0.], color);
        let left = [10, 20, 30, 255];
        let right = [200, 100, 50, 255];
        let a = vertex(-1e20, -1e20, left);
        let b = vertex(4.5, -1e20, right);
        let c = vertex(4.5, 4., right);
        let d = vertex(-1e20, 4., left);
        let clear = [9, 16, 33, 255];
        let (paired, generic) = paired_and_separate(4, 4, clear, [a, b, c, d]);
        assert_eq!(generic.pixels(), paired.pixels());
        // Transposed case: the gradient runs along y at the same scale.
        let a = vertex(-1e20, -1e20, left);
        let b = vertex(4., -1e20, left);
        let c = vertex(4., 4.5, right);
        let d = vertex(-1e20, 4.5, right);
        let (paired, generic) = paired_and_separate(4, 4, clear, [a, b, c, d]);
        assert_eq!(generic.pixels(), paired.pixels());
    }

    #[test]
    fn vertical_gradient_ambiguous_row_keeps_general_blend_rounding() {
        // The interpolated alpha at pixel (0, 0) is just under 1,
        // so the general blend rounds RGB to 42 where the affine
        // value lands exactly on 42.5. The row must be blended
        // from its original destination, not prefilled.
        let vertex = |x, y, color| Vertex::new([x, y, 0.], color);
        let black = [0, 0, 0, 255];
        let white = [255, 255, 255, 255];
        let a = vertex(0., 0., black);
        let b = vertex(1., 0., black);
        let c = vertex(1., 3., white);
        let d = vertex(0., 3., white);
        let (paired, generic) = paired_and_separate(1, 3, [0, 0, 0, 0], [a, b, c, d]);
        assert_eq!(paired.pixel(0, 0), Some([42, 42, 42, 255]));
        assert_eq!(generic.pixels(), paired.pixels());
    }

    #[test]
    fn horizontal_gradient_matches_general_blend_at_any_width() {
        // Transposed tie case: pixel (0, 0) sits on an exact
        // half-byte affine value with interpolated alpha just
        // under 1 in the general path. The wide case also runs
        // wider than one 512-column block, so every block must
        // land at its own destination offset in the copied rows.
        let vertex = |x, y, color| Vertex::new([x, y, 0.], color);
        let black = [0, 0, 0, 255];
        let white = [255, 255, 255, 255];
        for (width, height) in [(3., 1.), (1024., 2.)] {
            let a = vertex(0., 0., black);
            let b = vertex(width, 0., white);
            let c = vertex(width, height, white);
            let d = vertex(0., height, black);
            let (paired, generic) =
                paired_and_separate(width as u32, height as u32, [0, 0, 0, 0], [a, b, c, d]);
            assert_eq!(generic.pixels(), paired.pixels(), "width={width}");
        }
    }

    #[test]
    fn gradient_rects_match_the_general_path_for_random_rectangles() {
        type RectCase = (f32, f32, f32, f32, Color, Color, bool, usize);
        let mut rng = TestRng::new(0x6a17_5eed);
        for _ in 0..200 {
            let width = 1 + rng.below(17);
            let height = 1 + rng.below(13);
            let clear = core::array::from_fn(|_| rng.next() as u8);
            let rects: Vec<RectCase> = (0..3)
                .map(|_| {
                    let x = (rng.below(width * 4 + 24) as f32 - 12.) * 0.25;
                    let y = (rng.below(height * 4 + 24) as f32 - 12.) * 0.25;
                    let w = (rng.below(32) + 1) as f32 * 0.25;
                    let h = (rng.below(32) + 1) as f32 * 0.25;
                    let left = [rng.next() as u8, rng.next() as u8, rng.next() as u8, 255];
                    let right = [rng.next() as u8, rng.next() as u8, rng.next() as u8, 255];
                    let vertical = rng.below(2) == 1;
                    let variant = rng.below(4);
                    (x, y, w, h, left, right, vertical, variant)
                })
                .collect();
            let vertex = |x, y, color| Vertex::new([x, y, 0.], color);
            let mut paired = target(width as u32, height as u32, clear);
            let mut generic = target(width as u32, height as u32, clear);
            for &(x, y, w, h, left, right, vertical, variant) in &rects {
                let a = vertex(x, y, left);
                let b = vertex(x + w, y, if vertical { left } else { right });
                let c = vertex(x + w, y + h, right);
                let d = vertex(x, y + h, if vertical { right } else { left });
                let pair = match variant {
                    0 => [[a, b, c], [a, c, d]],
                    1 => [[a, c, b], [a, d, c]],
                    2 => [[a, b, d], [b, c, d]],
                    _ => [[a, d, b], [b, d, c]],
                };
                let mut batch = Batch::default();
                batch.triangles(&pair).unwrap();
                paired.draw_batch(&batch);
                for tri in pair {
                    let mut single = Batch::default();
                    single.triangles(&[tri]).unwrap();
                    generic.draw_batch(&single);
                }
            }
            assert_eq!(generic.pixels(), paired.pixels(), "{rects:?}");
        }
    }

    #[test]
    fn off_pattern_pairs_keep_the_general_path() {
        let vertex = |x, y, z, color| Vertex::new([x, y, z], color);
        let red = [255, 0, 0, 255];
        let frame = |verts: [Vertex; 6]| {
            let mut batch = Batch::default();
            batch
                .triangles(&[
                    verts[..3].try_into().unwrap(),
                    verts[3..].try_into().unwrap(),
                ])
                .unwrap();
            batch
        };
        // Depth past the flat range draws nothing on the general path. A
        // span fill that ignored depth would paint the rectangle.
        let mut offscreen = target(4, 4, [0, 0, 255, 255]);
        offscreen.draw_batch(&frame([
            vertex(0., 0., 2., red),
            vertex(3., 0., 2., red),
            vertex(3., 3., 2., red),
            vertex(0., 0., 2., red),
            vertex(3., 3., 2., red),
            vertex(0., 3., 2., red),
        ]));
        for pixel in offscreen.pixels().as_chunks::<4>().0 {
            assert_eq!(pixel, &[0, 0, 255, 255]);
        }
        // The same corners at an in-range depth draw in full.
        let mut offscreen = target(4, 4, [0, 0, 255, 255]);
        offscreen.draw_batch(&frame([
            vertex(0., 0., 0.5, red),
            vertex(3., 0., 0.5, red),
            vertex(3., 3., 0.5, red),
            vertex(0., 0., 0.5, red),
            vertex(3., 3., 0.5, red),
            vertex(0., 3., 0.5, red),
        ]));
        assert_eq!(offscreen.pixel(0, 0), Some(red));
        assert_eq!(offscreen.pixel(2, 2), Some(red));
        assert_eq!(offscreen.pixel(3, 3), Some([0, 0, 255, 255]));
        // A non-finite corner draws nothing.
        let mut offscreen = target(4, 4, [0, 0, 255, 255]);
        offscreen.draw_batch(&frame([
            vertex(f32::INFINITY, 0., 0., red),
            vertex(3., 0., 0., red),
            vertex(3., 3., 0., red),
            vertex(f32::INFINITY, 0., 0., red),
            vertex(3., 3., 0., red),
            vertex(f32::INFINITY, 3., 0., red),
        ]));
        for pixel in offscreen.pixels().as_chunks::<4>().0 {
            assert_eq!(pixel, &[0, 0, 255, 255]);
        }
        // One vertex in another color interpolates on the general path
        // instead of taking the uniform span fill.
        let blue = [0, 0, 255, 255];
        let mut offscreen = target(4, 4, [0, 0, 0, 255]);
        offscreen.draw_batch(&frame([
            vertex(0., 0., 0., red),
            vertex(4., 0., 0., blue),
            vertex(4., 4., 0., blue),
            vertex(0., 0., 0., blue),
            vertex(4., 4., 0., blue),
            vertex(0., 4., 0., blue),
        ]));
        assert_close(offscreen.pixel(0, 0).unwrap(), [223, 0, 32, 255]);
        // Reversed winding of the same triangles keeps the covered span
        // on the general path, which normalizes winding.
        let mut offscreen = target(4, 4, [0, 0, 255, 255]);
        offscreen.draw_batch(&frame([
            vertex(1., 1., 0., red),
            vertex(3., 3., 0., red),
            vertex(3., 1., 0., red),
            vertex(1., 1., 0., red),
            vertex(1., 3., 0., red),
            vertex(3., 3., 0., red),
        ]));
        assert_eq!(offscreen.pixel(1, 1), Some(red));
        assert_eq!(offscreen.pixel(2, 2), Some(red));
        assert_eq!(offscreen.pixel(0, 0), Some([0, 0, 255, 255]));
        assert_eq!(offscreen.pixel(3, 3), Some([0, 0, 255, 255]));
        // The other diagonal is a different pair of triangles. Centers
        // on its outer hypotenuse stay out under the top-left rule.
        let mut offscreen = target(4, 4, [0, 0, 255, 255]);
        offscreen.draw_batch(&frame([
            vertex(1., 1., 0., red),
            vertex(3., 1., 0., red),
            vertex(1., 3., 0., red),
            vertex(1., 1., 0., red),
            vertex(1., 3., 0., red),
            vertex(3., 3., 0., red),
        ]));
        assert_eq!(offscreen.pixel(1, 1), Some(red));
        assert_eq!(offscreen.pixel(1, 2), Some(red));
        assert_eq!(offscreen.pixel(2, 1), Some([0, 0, 255, 255]));
        assert_eq!(offscreen.pixel(2, 2), Some([0, 0, 255, 255]));
    }

    #[test]
    fn rect_pairs_at_batch_ends_and_after_a_triangle_keep_their_place() {
        let vertex = |x, y, color| Vertex::new([x, y, 0.], color);
        let red = [255, 0, 0, 255];
        let blue = [0, 0, 255, 255];
        let clear = [0, 255, 0, 255];
        // One triangle, then a rectangle pair at the end.
        let mut batch = Batch::default();
        batch
            .triangle([
                vertex(0., 0., red),
                vertex(2., 0., red),
                vertex(0., 2., red),
            ])
            .unwrap();
        batch.rect(2., 2., 2., 2., blue).unwrap();
        assert_eq!(batch.vertices().len(), 9);
        let mut offscreen = target(4, 4, clear);
        offscreen.draw_batch(&batch);
        assert_eq!(offscreen.pixel(0, 0), Some(red));
        assert_eq!(offscreen.pixel(1, 0), Some(clear));
        assert_eq!(offscreen.pixel(0, 1), Some(clear));
        assert_eq!(offscreen.pixel(1, 1), Some(clear));
        assert_eq!(offscreen.pixel(2, 2), Some(blue));
        assert_eq!(offscreen.pixel(3, 3), Some(blue));
        assert_eq!(offscreen.pixel(1, 2), Some(clear));
        // A rectangle pair first, then one trailing triangle.
        let mut batch = Batch::default();
        batch.rect(0., 0., 2., 2., red).unwrap();
        batch
            .triangle([
                vertex(2., 2., blue),
                vertex(4., 2., blue),
                vertex(2., 4., blue),
            ])
            .unwrap();
        assert_eq!(batch.vertices().len(), 9);
        let mut offscreen = target(4, 4, clear);
        offscreen.draw_batch(&batch);
        assert_eq!(offscreen.pixel(0, 0), Some(red));
        assert_eq!(offscreen.pixel(1, 1), Some(red));
        assert_eq!(offscreen.pixel(2, 2), Some(blue));
        assert_eq!(offscreen.pixel(3, 2), Some(clear));
        assert_eq!(offscreen.pixel(2, 3), Some(clear));
        assert_eq!(offscreen.pixel(3, 3), Some(clear));
    }

    const SENTINEL: u8 = 0xa5;

    /// The frozen-reference scene, drawn through the shared core.
    /// The hash below was captured from the unmodified base through
    /// the public `Offscreen` API, so a regression shared by the
    /// owned and borrowed paths still fails here.
    fn draw_frozen_scene(target: &mut Target<'_>) {
        target.clear([200, 180, 160, 90]);
        target.fill_rgb_rect(-3, 2, 20, 7, [10, 200, 30]);
        target.fill_rgb_rect(30, 20, 50, 50, [1, 2, 3]);
        let mut b = Batch::default();
        // Translucent and opaque axis-aligned rect pairs (span paths).
        b.rect(2.5, 3.5, 18., 9., [255, 0, 0, 128]).unwrap();
        b.rect(20., 1., 15., 6., [0, 0, 255, 255]).unwrap();
        // Wide uniform opaque triangle (uniform span fill).
        b.triangle([
            Vertex::new([1., 28., 0.], [12, 34, 56, 255]),
            Vertex::new([40., 28., 0.], [12, 34, 56, 255]),
            Vertex::new([20., 14., 0.], [12, 34, 56, 255]),
        ])
        .unwrap();
        // Gradient triangle (stepped path).
        b.triangle([
            Vertex::new([0., 0., 0.], [255, 0, 0, 200]),
            Vertex::new([41., 5., 0.], [0, 255, 0, 120]),
            Vertex::new([8., 29., 0.], [0, 0, 255, 255]),
        ])
        .unwrap();
        // Thin diagonal gradient strip (thin path).
        b.triangle([
            Vertex::new([0., 27., 0.], [255, 255, 0, 160]),
            Vertex::new([41., 2., 0.], [0, 255, 255, 160]),
            Vertex::new([41., 3.25, 0.], [255, 0, 255, 160]),
        ])
        .unwrap();
        // Narrow uniform translucent triangle (per-pixel scan blend).
        b.triangle([
            Vertex::new([36., 10., 0.], [90, 80, 70, 77]),
            Vertex::new([39., 10., 0.], [90, 80, 70, 77]),
            Vertex::new([37., 16., 0.], [90, 80, 70, 77]),
        ])
        .unwrap();
        // Uniform opaque Z-crossing triangle (degenerate clipped fan
        // keeps the general blend) over the gradient.
        b.triangle([
            Vertex::new([-5., -5., -2.], [200, 30, 90, 255]),
            Vertex::new([46., -5., 0.5], [200, 30, 90, 255]),
            Vertex::new([20., 34., 2.], [200, 30, 90, 255]),
        ])
        .unwrap();
        // Z-crossing triangle (clipped fan) and a degenerate triangle.
        b.triangle([
            Vertex::new([5., 18., -2.], [200, 100, 50, 180]),
            Vertex::new([25., 18., 0.5], [50, 200, 100, 180]),
            Vertex::new([15., 27., 2.], [100, 50, 200, 180]),
        ])
        .unwrap();
        b.triangle([
            Vertex::new([0., 0., 0.], [255; 4]),
            Vertex::new([10., 10., 0.], [255; 4]),
            Vertex::new([20., 20., 0.], [255; 4]),
        ])
        .unwrap();
        target.draw_batch_z::<false>(&b);
    }

    fn fnv(bytes: &[u8]) -> u64 {
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        for &byte in bytes {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        hash
    }

    fn visible_rows(
        buffer: &[u8],
        prefix: usize,
        stride: usize,
        width: u32,
        height: u32,
    ) -> Vec<u8> {
        let row = width as usize * 4;
        let mut out = Vec::with_capacity(row * height as usize);
        for y in 0..height as usize {
            let start = prefix + y * stride;
            out.extend_from_slice(&buffer[start..start + row]);
        }
        out
    }

    fn assert_sentinels(
        buffer: &[u8],
        prefix: usize,
        stride: usize,
        width: u32,
        height: u32,
        suffix: usize,
    ) {
        let row = width as usize * 4;
        assert!(
            buffer[..prefix].iter().all(|&b| b == SENTINEL),
            "prefix touched"
        );
        for y in 0..height as usize {
            let pad = prefix + y * stride + row;
            let end = if y + 1 < height as usize {
                prefix + (y + 1) * stride
            } else {
                pad
            };
            assert!(
                buffer[pad..end].iter().all(|&b| b == SENTINEL),
                "row {y} padding touched"
            );
        }
        let extent = prefix + (height as usize - 1) * stride + row;
        assert_eq!(buffer.len(), extent + suffix);
        assert!(
            buffer[extent..].iter().all(|&b| b == SENTINEL),
            "suffix touched"
        );
    }

    #[test]
    fn surface_validation_rejects_bad_geometry_and_preserves_bytes() {
        let mut buffer = vec![SENTINEL; 128];
        assert_eq!(
            SurfaceMut::new(&mut buffer, 0, 4, 16).err(),
            Some(Error::InvalidSize)
        );
        assert_eq!(
            SurfaceMut::new(&mut buffer, 4, 0, 16).err(),
            Some(Error::InvalidSize)
        );
        // Stride below one visible row.
        assert_eq!(
            SurfaceMut::new(&mut buffer, 4, 4, 15).err(),
            Some(Error::InvalidSize)
        );
        // One byte short of the (height - 1) * stride + row extent.
        let extent = 3 * 20 + 16;
        assert_eq!(
            SurfaceMut::new(&mut buffer[..extent - 1], 4, 4, 20).err(),
            Some(Error::InvalidSize)
        );
        // The exact extent needs no padding after the last row, and
        // construction preserves every byte.
        {
            let surface = SurfaceMut::new(&mut buffer[..extent], 4, 4, 20).unwrap();
            assert_eq!(
                (surface.width(), surface.height(), surface.stride()),
                (4, 4, 20)
            );
        }
        assert!(buffer.iter().all(|&b| b == SENTINEL));
        // A single row never reads the stride, however large.
        assert!(SurfaceMut::new(&mut buffer[..4], 1, 1, usize::MAX).is_ok());
        // Extent arithmetic overflow is a capacity error, checked
        // before the slice length is considered.
        assert_eq!(
            checked_surface(usize::MAX, 1, u32::MAX, usize::MAX),
            Err(Error::CapacityOverflow)
        );
        assert_eq!(
            checked_surface(64, 4, 4, usize::MAX),
            Err(Error::CapacityOverflow)
        );
        #[cfg(target_pointer_width = "64")]
        assert_eq!(
            checked_surface(64, u32::MAX, 2, 16),
            Err(Error::InvalidSize),
            "stride below the huge row"
        );
        #[cfg(target_pointer_width = "32")]
        assert_eq!(
            checked_surface(64, u32::MAX, 1, 16),
            Err(Error::CapacityOverflow),
            "row bytes overflow usize"
        );
    }

    #[test]
    fn surface_matches_frozen_base_reference_at_any_stride() {
        let (width, height) = (41, 29);
        let row = width as usize * 4;
        let mut reference = Offscreen::new(width, height).unwrap();
        draw_frozen_scene(&mut reference.target());
        assert_eq!(fnv(reference.pixels()), 0x720f_485f_cc00_7810);
        for (prefix, extra, suffix) in [(0, 0, 7), (0, 1, 0), (1, 3, 5), (3, 13, 1), (5, 64, 9)] {
            let stride = row + extra;
            let extent = (height as usize - 1) * stride + row;
            let mut buffer = vec![SENTINEL; prefix + extent + suffix];
            {
                let mut surface =
                    SurfaceMut::new(&mut buffer[prefix..], width, height, stride).unwrap();
                draw_frozen_scene(&mut surface.target());
            }
            assert_eq!(
                visible_rows(&buffer, prefix, stride, width, height),
                reference.pixels(),
                "prefix {prefix} extra {extra}"
            );
            assert_sentinels(&buffer, prefix, stride, width, height, suffix);
        }
    }

    #[test]
    fn surface_blends_over_existing_contents_inside_a_framebuffer() {
        // A 6 by 4 panel at (3, 2) of a 12 by 9 framebuffer: the
        // borrowed slice runs to the end of the framebuffer, so the
        // right neighbors are padding and the rows below are suffix.
        let (fb_w, fb_h) = (12usize, 9usize);
        let stride = fb_w * 4;
        let mut framebuffer = vec![0u8; fb_w * fb_h * 4];
        for pixel in framebuffer.as_chunks_mut::<4>().0 {
            *pixel = [30, 40, 90, 255];
        }
        for y in 2..6 {
            for x in 3..9 {
                let i = y * stride + x * 4;
                framebuffer[i..i + 4].copy_from_slice(&[50, 25, 0, 128]);
            }
        }
        let before = framebuffer.clone();
        let mut batch = Batch::default();
        batch.rect(1., 1., 4., 2., [255, 0, 0, 128]).unwrap();
        batch.rect(0., 0., 6., 4., [9, 9, 9, 0]).unwrap();
        batch
            .triangle([
                Vertex::new([0., 4., 0.], [0, 255, 0, 90]),
                Vertex::new([6., 4., 0.], [0, 0, 255, 90]),
                Vertex::new([3., 0., 0.], [255, 255, 0, 90]),
            ])
            .unwrap();
        {
            let start = 2 * stride + 3 * 4;
            let mut surface = SurfaceMut::new(&mut framebuffer[start..], 6, 4, stride).unwrap();
            surface.fill_rgb_rect(-2, 3, 5, 4, [7, 8, 9]);
            surface.draw_batch(&batch);
        }
        // Packed reference starting from the same premultiplied
        // contents: clear stores [50, 25, 0, 128] for this color.
        let mut reference = target(6, 4, [100, 50, 0, 128]);
        assert_eq!(reference.pixel(0, 0), Some([50, 25, 0, 128]));
        reference.fill_rgb_rect(-2, 3, 5, 4, [7, 8, 9]);
        reference.draw_batch(&batch);
        assert_eq!(
            visible_rows(&framebuffer, 2 * stride + 3 * 4, stride, 6, 4),
            reference.pixels()
        );
        for y in 0..fb_h {
            for x in 0..fb_w {
                if (3..9).contains(&x) && (2..6).contains(&y) {
                    continue;
                }
                let i = y * stride + x * 4;
                assert_eq!(framebuffer[i..i + 4], before[i..i + 4], "neighbor {x},{y}");
            }
        }
    }

    #[test]
    fn surface_composition_validates_layers_before_clearing() {
        let (width, height, stride) = (8, 5, 8 * 4 + 6);
        let extent = (height as usize - 1) * stride + width as usize * 4;
        let mut buffer = vec![SENTINEL; 2 + extent + 3];
        #[cfg(not(feature = "soft"))]
        let before = buffer.clone();
        let mut world = Batch::default();
        world
            .triangle([Vertex::new([0., 0., 0.], [255; 4]); 3])
            .unwrap();
        let rejected = {
            let mut surface = SurfaceMut::new(&mut buffer[2..], width, height, stride).unwrap();
            surface.draw_composition(&world_scene(&world, [255; 4]))
        };
        #[cfg(feature = "soft")]
        {
            // The soft renderer draws world layers into borrowed
            // memory. Only the clear lands for this degenerate
            // triangle, and padding stays untouched.
            assert_eq!(rejected, Ok(()));
            let want: Vec<u8> = vec![255; width as usize * height as usize * 4];
            assert_eq!(
                visible_rows(&buffer, 2, stride, width, height),
                want.as_slice()
            );
        }
        #[cfg(not(feature = "soft"))]
        {
            assert_eq!(rejected, Err(Error::UnsupportedLayer));
            assert_eq!(buffer, before, "rejected composition touched bytes");
        }

        // Backdrop ignores Z and flat layers draw in order, exactly
        // as the owned target draws them.
        let mut backdrop = Batch::default();
        backdrop.rect(0., 0., 8., 5., [10, 20, 30, 255]).unwrap();
        for vertex in backdrop.edit(0..6).unwrap() {
            vertex.position[2] = 7.;
        }
        let mut flat = Batch::default();
        flat.rect(2., 1., 3., 2., [255, 0, 0, 128]).unwrap();
        let scene = Composition {
            clear: [0, 255, 0, 255],
            camera: Camera::default(),
            layers: [Layer::Backdrop(&backdrop), Layer::Flat(&flat)],
        };
        let mut reference = Offscreen::new(width, height).unwrap();
        reference.draw_composition(&scene).unwrap();
        {
            let mut surface = SurfaceMut::new(&mut buffer[2..], width, height, stride).unwrap();
            surface.draw_composition(&scene).unwrap();
        }
        assert_eq!(
            visible_rows(&buffer, 2, stride, width, height),
            reference.pixels()
        );
        assert_sentinels(&buffer, 2, stride, width, height, 3);
    }

    #[test]
    fn surface_tiny_shapes_match_the_packed_reference() {
        for (width, height) in [(1, 1), (1, 7), (7, 1)] {
            let row = width as usize * 4;
            let stride = row + 5;
            let extent = (height as usize - 1) * stride + row;
            let mut buffer = vec![SENTINEL; 1 + extent + 2];
            let mut batch = Batch::default();
            batch
                .triangle([
                    Vertex::new([-1., -1., 0.], [255, 0, 0, 160]),
                    Vertex::new([width as f32 + 1., 0., 0.], [0, 255, 0, 160]),
                    Vertex::new([0., height as f32 + 1., 0.], [0, 0, 255, 160]),
                ])
                .unwrap();
            let mut reference = Offscreen::new(width, height).unwrap();
            reference.clear([40, 50, 60, 200]);
            reference.fill_rgb_rect(0, 0, 1, 1, [1, 2, 3]);
            reference.draw_batch(&batch);
            {
                let mut surface = SurfaceMut::new(&mut buffer[1..], width, height, stride).unwrap();
                surface.clear([40, 50, 60, 200]);
                surface.fill_rgb_rect(0, 0, 1, 1, [1, 2, 3]);
                surface.draw_batch(&batch);
            }
            assert_eq!(
                visible_rows(&buffer, 1, stride, width, height),
                reference.pixels(),
                "{width}x{height}"
            );
            assert_sentinels(&buffer, 1, stride, width, height, 2);
        }
    }

    #[test]
    fn surface_random_scenes_match_the_packed_surface() {
        // Random premultiplied destinations and random geometry:
        // the strided surface must land byte for byte where the
        // packed surface lands, blending included.
        let (width, height) = (13, 11);
        let row = width as usize * 4;
        let mut rng = TestRng::new(0x5eed);
        for scene in 0..40 {
            let initial: Vec<u8> = (0..row * height as usize)
                .map(|_| rng.next() as u8)
                .collect();
            let mut batch = Batch::default();
            for _ in 0..24 {
                let color = core::array::from_fn(|_| rng.next() as u8);
                let x = rng.int_in(-4, 14) as f32 + 0.25 * rng.below(4) as f32;
                let y = rng.int_in(-4, 12) as f32 + 0.25 * rng.below(4) as f32;
                if rng.below(2) == 0 {
                    batch
                        .rect(x, y, rng.below(10) as f32, rng.below(8) as f32, color)
                        .unwrap();
                } else {
                    let vertex = |rng: &mut TestRng| {
                        Vertex::new(
                            [
                                rng.int_in(-4, 18) as f32,
                                rng.int_in(-4, 16) as f32,
                                rng.int_in(-2, 3) as f32,
                            ],
                            core::array::from_fn(|_| rng.next() as u8),
                        )
                    };
                    batch
                        .triangle([vertex(&mut rng), vertex(&mut rng), vertex(&mut rng)])
                        .unwrap();
                }
            }
            let fill = (
                rng.int_in(-3, 10),
                rng.int_in(-3, 8),
                rng.below(9) as u32,
                rng.below(7) as u32,
                [rng.next() as u8, rng.next() as u8, rng.next() as u8],
            );
            let mut packed = initial.clone();
            {
                let mut surface = SurfaceMut::new(&mut packed, width, height, row).unwrap();
                surface.fill_rgb_rect(fill.0, fill.1, fill.2, fill.3, fill.4);
                surface.draw_batch(&batch);
            }
            let stride = row + 7;
            let extent = (height as usize - 1) * stride + row;
            let mut buffer = vec![SENTINEL; 2 + extent + 4];
            for y in 0..height as usize {
                let start = 2 + y * stride;
                buffer[start..start + row].copy_from_slice(&initial[y * row..(y + 1) * row]);
            }
            {
                let mut surface = SurfaceMut::new(&mut buffer[2..], width, height, stride).unwrap();
                surface.fill_rgb_rect(fill.0, fill.1, fill.2, fill.3, fill.4);
                surface.draw_batch(&batch);
            }
            assert_eq!(
                visible_rows(&buffer, 2, stride, width, height),
                packed,
                "scene {scene}"
            );
            assert_sentinels(&buffer, 2, stride, width, height, 4);
        }
    }

    #[cfg(feature = "soft")]
    fn soft_flat_pixels(
        batch: &Batch,
        width: u32,
        height: u32,
        clear: Color,
        lanes: Option<u8>,
        skip: bool,
    ) -> Vec<u8> {
        let mut offscreen = Offscreen::new(width, height).unwrap();
        offscreen.clear(clear);
        {
            let mut target = offscreen.target();
            target.lanes_override = lanes;
            target.skip_simd = skip;
            target.draw_batch_z::<false>(batch);
        }
        offscreen.pixels().to_vec()
    }

    // Lane overrides and the dispatched path vs the scalar reference.
    #[cfg(feature = "soft")]
    fn assert_lanes_scalar(batch: &Batch, width: u32, height: u32, clear: Color, context: &str) {
        let want = soft_flat_pixels(batch, width, height, clear, None, true);
        for lanes in [4u8, 8, 16] {
            let got = soft_flat_pixels(batch, width, height, clear, Some(lanes), false);
            assert_within_one(&got, &want, &format!("{context} lanes {lanes}"));
        }
        let got = soft_flat_pixels(batch, width, height, clear, None, false);
        assert_within_one(&got, &want, &format!("{context} dispatched"));
    }

    #[cfg(feature = "soft")]
    fn soft_deck(rng: &mut TestRng) -> Batch {
        let mut batch = Batch::default();
        for _ in 0..60 {
            let tri = core::array::from_fn(|_| {
                Vertex::new(
                    [rng.below(140) as f32 - 30., rng.below(110) as f32 - 25., 0.],
                    [
                        rng.next() as u8,
                        rng.next() as u8,
                        rng.next() as u8,
                        [0, 128, 255][rng.below(3)],
                    ],
                )
            });
            batch.triangle(tri).unwrap();
        }
        // Wide translucent gradient, a sliver and a zero-alpha quad.
        let v = |x, y, color| Vertex::new([x, y, 0.], color);
        batch
            .triangle([
                v(2., 4., [255, 0, 0, 200]),
                v(62., 4., [0, 255, 0, 90]),
                v(62., 44., [0, 0, 255, 200]),
            ])
            .unwrap();
        batch
            .triangle([
                v(4., 20., [255; 4]),
                v(60., 20.001, [255; 4]),
                v(32., 20.002, [255; 4]),
            ])
            .unwrap();
        batch.rect(10., 10., 20., 12., [40, 80, 120, 0]).unwrap();
        // Thin diagonal: most of the bounding box is outside.
        batch
            .triangle([
                v(0., 0., [255, 0, 0, 255]),
                v(63., 47., [0, 255, 0, 200]),
                v(63., 46., [0, 0, 255, 128]),
            ])
            .unwrap();
        batch
    }

    #[cfg(feature = "soft")]
    #[test]
    fn soft_flat_matches_scalar_on_a_random_deck() {
        let clear = [9, 16, 33, 255];
        for seed in [1u64, 7, 42, 0x5eed] {
            let mut rng = TestRng::new(seed);
            let batch = soft_deck(&mut rng);
            assert_lanes_scalar(&batch, 64, 48, clear, &format!("seed {seed}"));
        }
    }

    /// Tail blocks at the right edge: interior spans ending at
    /// the target edge run the masked tail kernel (or its scalar
    /// fallback when the block would leave the row), in every
    /// blend mode, at every lane width. The fringe past the span
    /// end draws before the masked block loads the destination,
    /// so a double blend or a kept stale lane shows up here as
    /// more than a one-step delta.
    #[cfg(feature = "soft")]
    #[test]
    fn soft_flat_tail_blocks_match_scalar_at_the_right_edge() {
        let clear = [9, 16, 33, 255];
        let v = |x, y, color| Vertex::new([x, y, 0.], color);
        let mut batch = Batch::default();
        // Opaque span ending flush with the right edge.
        batch
            .triangle([
                v(20., 2., [255, 0, 0, 255]),
                v(64., 2., [0, 255, 0, 255]),
                v(64., 30., [0, 0, 255, 255]),
            ])
            .unwrap();
        // Constant-alpha span overrunning the right edge.
        batch
            .triangle([
                v(18., 34., [255, 255, 0, 128]),
                v(80., 34., [0, 255, 255, 128]),
                v(80., 47., [255, 0, 255, 128]),
            ])
            .unwrap();
        // General-alpha diagonal ending mid-row on every row.
        batch
            .triangle([
                v(2., 6., [255, 0, 0, 64]),
                v(50., 20., [0, 255, 0, 160]),
                v(6., 44., [0, 0, 255, 255]),
            ])
            .unwrap();
        assert_lanes_scalar(&batch, 64, 48, clear, "tail");
    }

    /// Saturated steep gradients: the opaque clamp moved from
    /// the kernel into the rasterizers relies on the stepped
    /// value staying within half a byte of the true source at
    /// every interior lane (see blend_core). These decks put
    /// channels at 0 and 255 with long spans so an unbounded
    /// overshoot would bleed into the neighboring packed
    /// channel and show up here as a multi-step delta.
    #[cfg(feature = "soft")]
    #[test]
    fn soft_saturated_gradient_stays_within_one_step() {
        let clear = [9, 16, 33, 255];
        let mut batch = Batch::default();
        for tri in [
            [
                Vertex::new([0., 0., 0.], [255, 0, 255, 255]),
                Vertex::new([63., 0., 0.], [255, 255, 0, 255]),
                Vertex::new([0., 47., 0.], [0, 255, 255, 255]),
            ],
            [
                Vertex::new([63., 47., 0.], [0, 0, 0, 255]),
                Vertex::new([0., 47., 0.], [255, 255, 255, 255]),
                Vertex::new([63., 0., 0.], [255, 0, 0, 128]),
            ],
            [
                Vertex::new([2., 40., 0.], [255, 255, 255, 200]),
                Vertex::new([61., 44., 0.], [0, 0, 0, 200]),
                Vertex::new([32., 4., 0.], [255, 0, 255, 90]),
            ],
            [
                Vertex::new([0., 24., 0.], [0, 255, 0, 255]),
                Vertex::new([63., 24., 0.], [255, 0, 255, 255]),
                Vertex::new([63., 25., 0.], [0, 0, 255, 255]),
            ],
        ] {
            batch.triangle(tri).unwrap();
        }
        assert_lanes_scalar(&batch, 64, 48, clear, "saturated");
    }

    #[cfg(feature = "soft")]
    #[test]
    fn soft_retained_stream_matches_scalar_and_tracks_edits() {
        let clear = [9, 16, 33, 255];
        let mut rng = TestRng::new(99);
        // General triangles only. A rect pair or a sliver keeps the
        // batch dynamic by design, so the stream deck avoids both.
        let mut batch = Batch::default();
        for _ in 0..40 {
            let tri = core::array::from_fn(|_| {
                Vertex::new(
                    [rng.below(120) as f32 - 20., rng.below(100) as f32 - 15., 0.],
                    [
                        rng.next() as u8,
                        rng.next() as u8,
                        rng.next() as u8,
                        [100, 170, 255][rng.below(3)],
                    ],
                )
            });
            batch.triangle(tri).unwrap();
        }
        batch.retain();
        let mut offscreen = Offscreen::new(64, 48).unwrap();
        offscreen.clear(clear);
        offscreen.draw_batch(&batch);
        let first = offscreen.pixels().to_vec();
        offscreen.clear(clear);
        offscreen.draw_batch(&batch);
        assert_eq!(offscreen.pixels(), first.as_slice(), "retained replay");
        let want = soft_flat_pixels(&batch, 64, 48, clear, None, true);
        assert_within_one(&first, &want, "stream equals scalar");
        // Edit the first vertex color. The snapshot no longer
        // matches, so the next draw rebuilds instead of replaying.
        batch.edit(0..1).unwrap()[0].color = [1, 2, 3, 255];
        offscreen.clear(clear);
        offscreen.draw_batch(&batch);
        let want = soft_flat_pixels(&batch, 64, 48, clear, None, true);
        assert_within_one(offscreen.pixels(), &want, "edit rebuilt");
        assert_ne!(offscreen.pixels(), first.as_slice());
        // Truncate and refill to the same vertex count with
        // different geometry. The refill must not replay the old
        // plan.
        let count = batch.vertices().len() / 3;
        batch.truncate_triangles(count - 1);
        batch
            .triangle([
                Vertex::new([4., 4., 0.], [255, 0, 0, 255]),
                Vertex::new([60., 4., 0.], [0, 255, 0, 255]),
                Vertex::new([32., 44., 0.], [0, 0, 255, 255]),
            ])
            .unwrap();
        assert!(batch.retained());
        offscreen.clear(clear);
        offscreen.draw_batch(&batch);
        let want = soft_flat_pixels(&batch, 64, 48, clear, None, true);
        assert_within_one(offscreen.pixels(), &want, "refill rebuilt");
    }

    #[cfg(feature = "soft")]
    #[test]
    fn soft_retained_batches_alternating_keep_their_streams() {
        let clear = [9, 16, 33, 255];
        let make = |seed: u64| {
            let mut rng = TestRng::new(seed);
            let mut batch = Batch::default();
            for _ in 0..12 {
                let tri = core::array::from_fn(|_| {
                    Vertex::new(
                        [rng.below(100) as f32 - 10., rng.below(80) as f32 - 10., 0.],
                        [
                            rng.next() as u8,
                            rng.next() as u8,
                            rng.next() as u8,
                            [120, 255][rng.below(2)],
                        ],
                    )
                });
                batch.triangle(tri).unwrap();
            }
            batch.retain();
            batch
        };
        let first = make(3);
        let second = make(4);
        let want_first = soft_flat_pixels(&first, 64, 48, clear, None, true);
        let want_second = soft_flat_pixels(&second, 64, 48, clear, None, true);
        let mut offscreen = Offscreen::new(64, 48).unwrap();
        for _ in 0..2 {
            offscreen.clear(clear);
            offscreen.draw_batch(&first);
            assert_within_one(offscreen.pixels(), &want_first, "first stream");
            offscreen.clear(clear);
            offscreen.draw_batch(&second);
            assert_within_one(offscreen.pixels(), &want_second, "second stream");
        }
    }

    /// Snapshot storage of every retained stream in `cache`,
    /// for tests that pin cache contents across draws.
    #[cfg(feature = "soft")]
    fn cache_snapshot_ptrs(
        cache: &core::cell::UnsafeCell<Vec<crate::soft::PlanCache>>,
    ) -> Vec<*const Vertex> {
        // SAFETY: tests read the cache on the owning thread
        // outside any strip job.
        let cache = unsafe { &*cache.get() };
        cache.iter().map(|entry| entry.snapshot.as_ptr()).collect()
    }

    #[cfg(feature = "soft")]
    fn assert_cache_empty(offscreen: &mut Offscreen, context: &str) {
        let target = offscreen.target();
        assert!(
            cache_snapshot_ptrs(target.cache).is_empty(),
            "{context} entry retained"
        );
    }

    #[cfg(feature = "soft")]
    #[test]
    fn alternating_extents_keep_each_extents_retained_stream() {
        // Tile streaming alternates full and edge tile extents
        // through one state. Each extent's retained stream must
        // survive the switch, or every pass rebuilds and
        // reallocates the plans after warmup.
        // General triangles only: a rect pair keeps the batch
        // dynamic by design and never reaches the stream cache.
        let mut batch = Batch::default();
        for tri in [
            [[2., 2.], [60., 8.], [10., 58.]],
            [[50., 50.], [4., 44.], [30., 4.]],
            [[16., 16.], [48., 20.], [24., 48.]],
        ] {
            batch
                .triangle(tri.map(|[x, y]| Vertex::new([x, y, 0.], [200, 30, 60, 200])))
                .unwrap();
        }
        batch.retain();
        let mut state = SoftState::new();
        let draw = |state: &mut SoftState, width: u32, height: u32| {
            let mut buffer = vec![0u8; width as usize * height as usize * 4];
            let mut surface =
                SurfaceMut::new_with_state(state, &mut buffer, width, height, width as usize * 4)
                    .unwrap();
            surface.clear([9, 16, 33, 255]);
            surface.draw_batch(&batch);
            drop(surface);
            buffer
        };
        let full = draw(&mut state, 64, 64);
        let edge = draw(&mut state, 16, 64);
        let snapshots = cache_snapshot_ptrs(&state.cache);
        assert_eq!(snapshots.len(), 2, "one retained stream per extent");
        // Alternating again replays both streams: same entries,
        // same snapshot storage, same pixels.
        assert_eq!(draw(&mut state, 64, 64), full);
        assert_eq!(draw(&mut state, 16, 64), edge);
        let after = cache_snapshot_ptrs(&state.cache);
        assert_eq!(after.len(), 2);
        for ptr in after {
            assert!(
                snapshots.contains(&ptr),
                "extent switch rebuilt a retained stream"
            );
        }
    }

    #[cfg(feature = "soft")]
    fn assert_second_draw_matches(offscreen: &Offscreen, first: &[u8], want: &[u8], context: &str) {
        assert_eq!(offscreen.pixels(), first, "{context} second draw");
        assert_within_one(offscreen.pixels(), want, &format!("{context} second draw"));
    }

    /// A retained flat entry past the 64 MiB ceiling is refused
    /// before its snapshot copy. Both draws take the dynamic path
    /// and stay within one step of the scalar reference.
    #[cfg(feature = "soft")]
    #[test]
    fn soft_oversized_retained_flat_batch_stays_dynamic() {
        let clear = [9, 16, 33, 255];
        let per_tri = 3 * core::mem::size_of::<Vertex>()
            + core::mem::size_of::<Option<crate::soft::FlatEntry>>();
        let triangles = 64 * 1024 * 1024 / per_tri + 1;
        let mut batch = Batch::default();
        for i in 0..triangles {
            let x = (i % 50) as f32;
            let y = (i % 40) as f32;
            batch
                .triangle([
                    Vertex::new([x, y, 0.], [255, 0, 0, 255]),
                    Vertex::new([x + 2., y, 0.], [0, 255, 0, 255]),
                    Vertex::new([x, y + 2., 0.], [0, 0, 255, 255]),
                ])
                .unwrap();
        }
        batch.retain();
        let want = soft_flat_pixels(&batch, 64, 48, clear, None, true);
        let mut offscreen = Offscreen::new(64, 48).unwrap();
        offscreen.clear(clear);
        offscreen.draw_batch(&batch);
        let first = offscreen.pixels().to_vec();
        assert_within_one(&first, &want, "oversized flat first draw");
        assert_cache_empty(&mut offscreen, "oversized flat");
        offscreen.clear(clear);
        offscreen.draw_batch(&batch);
        assert_second_draw_matches(&offscreen, &first, &want, "oversized flat");
    }

    /// Same ceiling on the world stream. The exact size needs the
    /// band index, so refusal lands after the plan build but
    /// before the snapshot copy, and both draws stay dynamic.
    #[cfg(feature = "soft")]
    #[test]
    fn soft_oversized_retained_world_batch_stays_dynamic() {
        let clear = [9, 16, 33, 255];
        let per_tri = 3 * core::mem::size_of::<Vertex>()
            + core::mem::size_of::<Option<crate::soft::WorldEntry>>();
        let triangles = 64 * 1024 * 1024 / per_tri + 1;
        let mut batch = Batch::default();
        for i in 0..triangles {
            let x = (i % 40) as f32 * 0.01 - 0.2;
            let y = (i % 30) as f32 * 0.01 - 0.15;
            batch
                .triangle([
                    Vertex::new([x, y, 1.], [255, 0, 0, 255]),
                    Vertex::new([x + 0.01, y, 1.], [0, 255, 0, 255]),
                    Vertex::new([x, y + 0.01, 1.], [0, 0, 255, 255]),
                ])
                .unwrap();
        }
        batch.retain();
        let scene = world_scene(&batch, clear);
        let want = soft_world_pixels(&scene, 64, 48, None, true);
        let mut offscreen = Offscreen::new(64, 48).unwrap();
        offscreen.draw_composition(&scene).unwrap();
        let first = offscreen.pixels().to_vec();
        assert_within_one(&first, &want, "oversized world first draw");
        assert_cache_empty(&mut offscreen, "oversized world");
        offscreen.draw_composition(&scene).unwrap();
        assert_second_draw_matches(&offscreen, &first, &want, "oversized world");
    }

    #[cfg(feature = "soft")]
    fn soft_world_pixels<const N: usize>(
        scene: &Composition<'_, N>,
        width: u32,
        height: u32,
        lanes: Option<u8>,
        skip: bool,
    ) -> Vec<u8> {
        let mut offscreen = Offscreen::new(width, height).unwrap();
        if composition_needs_depth(scene) {
            crate::soft::ensure_depth_buffer(&mut offscreen.state.depth, width, height).unwrap();
        }
        {
            let mut target = offscreen.target();
            target.lanes_override = lanes;
            target.skip_simd = skip;
            target.draw_composition(scene).unwrap();
        }
        offscreen.pixels().to_vec()
    }

    #[cfg(feature = "soft")]
    #[test]
    fn soft_world_depth_orders_and_ties_match_scalar() {
        let tri = |points: [(f32, f32, f32); 3], color| {
            points.map(|(x, y, z)| Vertex::new([x, y, z], color))
        };
        let near = tri(
            [(-0.5, -0.5, 3.), (0.5, -0.5, 3.), (0., 0.5, 3.)],
            [255, 0, 0, 255],
        );
        let far = tri(
            [(-3., -3., -3.), (3., -3., -3.), (0., 3., -3.)],
            [0, 0, 255, 255],
        );
        for order in [0, 1] {
            let mut batch = Batch::default();
            if order == 0 {
                batch.triangle(far).unwrap();
                batch.triangle(near).unwrap();
            } else {
                batch.triangle(near).unwrap();
                batch.triangle(far).unwrap();
            }
            let scene = world_scene(&batch, [0, 255, 0, 255]);
            for skip in [true, false] {
                let pixels = soft_world_pixels(&scene, 16, 16, None, skip);
                let center = 8 * (16 * 4) + 8 * 4;
                assert_eq!(
                    &pixels[center..center + 4],
                    &[255, 0, 0, 255],
                    "skip {skip}"
                );
                // Inside the far triangle only, past the near
                // triangle on the left.
                let far_only = 12 * (16 * 4) + 3 * 4;
                assert_eq!(
                    &pixels[far_only..far_only + 4],
                    &[0, 0, 255, 255],
                    "skip {skip}"
                );
            }
            let want = soft_world_pixels(&scene, 16, 16, None, true);
            for lanes in [4u8, 8, 16] {
                assert_eq!(soft_world_pixels(&scene, 16, 16, Some(lanes), false), want);
            }
        }
        // Exact depth tie: the second identical triangle loses.
        let mut tied = Batch::default();
        tied.triangle(near).unwrap();
        tied.triangle(tri(
            [(-0.5, -0.5, 3.), (0.5, -0.5, 3.), (0., 0.5, 3.)],
            [0, 255, 0, 255],
        ))
        .unwrap();
        let scene = world_scene(&tied, [0, 0, 255, 255]);
        for skip in [true, false] {
            let pixels = soft_world_pixels(&scene, 16, 16, None, skip);
            let center = 8 * (16 * 4) + 8 * 4;
            assert_eq!(
                &pixels[center..center + 4],
                &[255, 0, 0, 255],
                "tie skip {skip}"
            );
        }
        // Tie at a depth whose f64 value rounds up in f32 (world
        // z=1, eye distance 5). Comparing the unquantized f64
        // candidate against the stored f32 would let the second
        // triangle through.
        let mut tied_up = Batch::default();
        let flat_up = |color| {
            [
                Vertex::new([-1., -1., 1.], color),
                Vertex::new([1., -1., 1.], color),
                Vertex::new([0., 1., 1.], color),
            ]
        };
        tied_up.triangle(flat_up([255, 0, 0, 255])).unwrap();
        tied_up.triangle(flat_up([0, 255, 0, 255])).unwrap();
        let scene = world_scene(&tied_up, [0, 0, 255, 255]);
        for skip in [true, false] {
            let pixels = soft_world_pixels(&scene, 16, 16, None, skip);
            let center = 8 * (16 * 4) + 8 * 4;
            assert_eq!(
                &pixels[center..center + 4],
                &[255, 0, 0, 255],
                "tie-up skip {skip}"
            );
        }
    }

    #[cfg(feature = "soft")]
    #[test]
    fn soft_world_depth_interpolates_affinely_like_vulkan() {
        // Sloped triangle (eye distances 2, 8, 8) over a constant
        // plane at distance 3. At pixel (14, 37) of a 64x48 target
        // the affine screen-space depth of the slope (0.741) sits
        // behind the plane (0.677) while the perspective-correct
        // depth (0.616) sits in front. llvmpipe shows the plane
        // color there, matching Vulkan affine depth interpolation.
        let mut batch = Batch::default();
        let plane = |x: f32, y: f32| Vertex::new([x, y, 3.], [0, 0, 255, 255]);
        batch
            .triangle([plane(-4., -4.), plane(4., -4.), plane(4., 4.)])
            .unwrap();
        batch
            .triangle([plane(-4., -4.), plane(4., 4.), plane(-4., 4.)])
            .unwrap();
        batch
            .triangle([
                Vertex::new([-2., -2., 4.], [255, 0, 0, 255]),
                Vertex::new([2., -2., -2.], [255, 0, 0, 255]),
                Vertex::new([0., 2., -2.], [255, 0, 0, 255]),
            ])
            .unwrap();
        let scene = world_scene(&batch, [0, 255, 0, 255]);
        for skip in [true, false] {
            let pixels = soft_world_pixels(&scene, 64, 48, None, skip);
            let at = 37 * (64 * 4) + 14 * 4;
            assert_eq!(&pixels[at..at + 4], &[0, 0, 255, 255], "skip {skip}");
        }
    }

    #[cfg(feature = "soft")]
    #[test]
    fn soft_world_identical_sloped_triangles_tie_to_the_first() {
        // Two identical sloped triangles. Stepped f32 depth
        // storage once rounded up on some lanes, letting the
        // second triangle through the scalar tie fallback.
        let z = 0.0531f32;
        let points = [
            Vertex::new([-2., -2., 4. - z], [255, 0, 0, 255]),
            Vertex::new([2., -2., -2. + z], [255, 0, 0, 255]),
            Vertex::new([0., 2., -2. - z], [255, 0, 0, 255]),
        ];
        let mut batch = Batch::default();
        batch.triangle(points).unwrap();
        batch
            .triangle(points.map(|v| Vertex::new(v.position, [0, 255, 0, 255])))
            .unwrap();
        let scene = world_scene(&batch, [0, 0, 255, 255]);
        for skip in [true, false] {
            let pixels = soft_world_pixels(&scene, 128, 96, None, skip);
            let green = pixels
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|p| **p == [0, 255, 0, 255])
                .count();
            assert_eq!(green, 0, "second triangle won lanes, skip {skip}");
        }
    }

    /// Identical wide sloped pair across the 512-pixel segment
    /// resync bound. The second triangle must lose everywhere,
    /// including lanes past the bound where segmented stepping
    /// restarts, and the SIMD frame stays within one step of
    /// scalar. Stepped segment accumulators once risked
    /// rounding a candidate past the stored depth there.
    #[cfg(feature = "soft")]
    #[test]
    fn soft_world_segment_tie_holds_across_the_resync_bound() {
        let z = 0.0531f32;
        let points = [
            Vertex::new([-3., -2., 4. - z], [255, 0, 0, 255]),
            Vertex::new([3., -2., -2. + z], [255, 0, 0, 255]),
            Vertex::new([0., 2.5, -2. - z], [255, 0, 0, 255]),
        ];
        let mut batch = Batch::default();
        batch.triangle(points).unwrap();
        batch
            .triangle(points.map(|v| Vertex::new(v.position, [0, 255, 0, 255])))
            .unwrap();
        let scene = world_scene(&batch, [0, 0, 255, 255]);
        let want = soft_world_pixels(&scene, 1024, 260, None, true);
        for lanes in [4u8, 8, 16] {
            let got = soft_world_pixels(&scene, 1024, 260, Some(lanes), false);
            let green = got
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|p| **p == [0, 255, 0, 255])
                .count();
            assert_eq!(
                green, 0,
                "second triangle won past the bound, lanes {lanes}"
            );
            assert_within_one(&got, &want, &format!("segment tie lanes {lanes}"));
        }
    }

    /// Wide triangles take the covered-span reject proof and the
    /// depth-first kernel blocks. A fully occluded wide quad
    /// stays invisible, an identical wide sloped partner still
    /// ties to the first draw, and the SIMD frame stays within
    /// one byte step of the scalar frame on both the dynamic
    /// and the retained-stream routes.
    #[cfg(feature = "soft")]
    #[test]
    fn soft_world_wide_reject_keeps_ties_and_matches_scalar() {
        let quad = |half: f32, z: f32, color| {
            let v = |x: f32, y: f32| Vertex::new([x, y, z], color);
            [
                [v(-half, -half), v(half, -half), v(half, half)],
                [v(-half, -half), v(half, half), v(-half, half)],
            ]
        };
        let mut scenes: Vec<(Batch, bool)> = Vec::new();
        // Near quad spans the view; the far quad behind it loses
        // every fragment in both draw orders.
        for swap in [false, true] {
            let mut batch = Batch::default();
            let near = quad(2., 3.5, [255, 0, 0, 255]);
            let far = quad(2., -1., [0, 0, 255, 255]);
            let (first, second) = if swap { (far, near) } else { (near, far) };
            for tri in [first[0], first[1], second[0], second[1]] {
                batch.triangle(tri).unwrap();
            }
            scenes.push((batch, true));
        }
        // Identical wide sloped pair: the second must lose.
        let z = 0.0531f32;
        let sloped = [
            Vertex::new([-3., -2., 4. - z], [255, 0, 0, 255]),
            Vertex::new([3., -2., -2. + z], [255, 0, 0, 255]),
            Vertex::new([0., 2.5, -2. - z], [255, 0, 0, 255]),
        ];
        let mut tied = Batch::default();
        tied.triangle(sloped).unwrap();
        tied.triangle(sloped.map(|v| Vertex::new(v.position, [0, 255, 0, 255])))
            .unwrap();
        scenes.push((tied, false));
        for (batch, full_cover) in &scenes {
            let scene = world_scene(batch, [0, 0, 255, 255]);
            for skip in [true, false] {
                let pixels = soft_world_pixels(&scene, 400, 260, None, skip);
                if *full_cover {
                    let center = (130 * 400 + 200) * 4;
                    assert_eq!(
                        pixels[center], 255,
                        "wide reject changed the center, skip {skip}"
                    );
                    let blue = pixels
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .filter(|p| **p == [0, 0, 255, 255])
                        .count();
                    assert_eq!(blue, 0, "far color leaked, skip {skip}");
                }
                let green = pixels
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .filter(|p| **p == [0, 255, 0, 255])
                    .count();
                assert_eq!(green, 0, "occluded or tied partner won, skip {skip}");
                if !*full_cover {
                    let red = pixels
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .filter(|p| **p == [255, 0, 0, 255])
                        .count();
                    assert!(red > 0, "wide sloped triangle never drew, skip {skip}");
                }
            }
            let scalar = soft_world_pixels(&scene, 400, 260, None, true);
            let simd = soft_world_pixels(&scene, 400, 260, None, false);
            for (got, want) in simd
                .as_chunks::<4>()
                .0
                .iter()
                .zip(scalar.as_chunks::<4>().0)
            {
                assert_close(
                    *got,
                    [
                        i32::from(want[0]),
                        i32::from(want[1]),
                        i32::from(want[2]),
                        i32::from(want[3]),
                    ],
                );
            }
        }
        // Retained replay takes the stream entry route.
        let mut kept = Batch::default();
        for tri in quad(2., 3.5, [255, 0, 0, 255]) {
            kept.triangle(tri).unwrap();
        }
        for tri in quad(2., -1., [0, 0, 255, 255]) {
            kept.triangle(tri).unwrap();
        }
        kept.retain();
        let scene = world_scene(&kept, [0, 0, 255, 255]);
        let scalar = soft_world_pixels(&scene, 400, 260, None, true);
        let simd = soft_world_pixels(&scene, 400, 260, None, false);
        let center = (130 * 400 + 200) * 4;
        assert_eq!(simd[center], 255, "retained wide reject changed the center");
        for (got, want) in simd
            .as_chunks::<4>()
            .0
            .iter()
            .zip(scalar.as_chunks::<4>().0)
        {
            assert_close(
                *got,
                [
                    i32::from(want[0]),
                    i32::from(want[1]),
                    i32::from(want[2]),
                    i32::from(want[3]),
                ],
            );
        }
    }

    #[cfg(feature = "soft")]
    #[test]
    fn soft_world_matches_scalar_on_a_random_deck() {
        let mut rng = TestRng::new(7);
        let mut batch = Batch::default();
        for _ in 0..40 {
            let tri = core::array::from_fn(|_| {
                Vertex::new(
                    [
                        rng.below(700) as f32 / 100. - 3.5,
                        rng.below(700) as f32 / 100. - 3.5,
                        rng.below(900) as f32 / 100. - 4.5,
                    ],
                    [
                        rng.next() as u8,
                        rng.next() as u8,
                        rng.next() as u8,
                        [90, 180, 255][rng.below(3)],
                    ],
                )
            });
            batch.triangle(tri).unwrap();
        }
        let scene = world_scene(&batch, [9, 16, 33, 255]);
        let want = soft_world_pixels(&scene, 48, 36, None, true);
        for lanes in [4u8, 8, 16] {
            assert_eq!(
                soft_world_pixels(&scene, 48, 36, Some(lanes), false),
                want,
                "lanes {lanes}"
            );
        }
    }

    /// World tail spans at every lane width, including spans
    /// clipped by the right and bottom target edges where the
    /// masked tail block no longer fits and the scalar fringe
    /// owns the remainder. The width sweep shifts each triangle
    /// in subpixel steps so interior spans end at many different
    /// remainders modulo the lane width.
    #[cfg(feature = "soft")]
    #[test]
    fn soft_world_tails_match_scalar_at_target_edges() {
        let mut batch = Batch::default();
        for shift in 0..8 {
            let dx = shift as f32 * 0.11;
            let dy = shift as f32 * 0.07;
            let color = [40 + shift as u8 * 25, 200 - shift as u8 * 18, 90, 230];
            batch
                .triangle([
                    Vertex::new([-1.6 + dx, -1.2 + dy, 1.0], color),
                    Vertex::new([1.9 + dx, -0.9 + dy, 1.0], color),
                    Vertex::new([0.2 + dx, 1.4 + dy, 1.0], color),
                ])
                .unwrap();
        }
        // Spills past the right edge: interior spans end at the
        // target width, so a tail block starting near the edge
        // exceeds the row and the scalar fringe must draw it.
        batch
            .triangle([
                Vertex::new([0.5, -0.4, 0.5], [255, 120, 40, 255]),
                Vertex::new([5.0, -0.2, 0.5], [255, 120, 40, 255]),
                Vertex::new([5.0, 0.9, 0.5], [210, 90, 60, 255]),
            ])
            .unwrap();
        // Spills past the bottom edge with a slanted right side.
        batch
            .triangle([
                Vertex::new([-0.5, 0.2, 1.5], [60, 90, 230, 200]),
                Vertex::new([3.5, 0.6, 1.5], [60, 90, 230, 200]),
                Vertex::new([3.8, 4.5, 1.5], [60, 90, 230, 200]),
            ])
            .unwrap();
        let scene = world_scene(&batch, [9, 16, 33, 255]);
        let want = soft_world_pixels(&scene, 64, 48, None, true);
        for lanes in [4u8, 8, 16] {
            let got = soft_world_pixels(&scene, 64, 48, Some(lanes), false);
            assert_within_one(&got, &want, "world tails");
            // The right-edge column must match the scalar
            // coverage exactly: a tail drawn by the wrong path
            // leaves the clear color or a stale depth there, both
            // far outside the one-step band.
            for y in 0..48u32 {
                let at = (y * 64 * 4 + 63 * 4) as usize;
                assert!(
                    got[at].abs_diff(want[at]) <= 1
                        && got[at + 1].abs_diff(want[at + 1]) <= 1
                        && got[at + 2].abs_diff(want[at + 2]) <= 1
                        && got[at + 3].abs_diff(want[at + 3]) <= 1,
                    "lanes {lanes} right edge row {y}"
                );
            }
        }
    }

    #[cfg(feature = "soft")]
    #[test]
    fn soft_backdrop_fills_only_uncovered_pixels() {
        let mut world = Batch::default();
        world
            .triangle([
                Vertex::new([-2., -2., 3.], [255, 0, 0, 255]),
                Vertex::new([2., -2., 3.], [255, 0, 0, 255]),
                Vertex::new([0., 2., 3.], [255, 0, 0, 255]),
            ])
            .unwrap();
        let mut backdrop = Batch::default();
        backdrop.rect(0., 0., 16., 16., [0, 0, 255, 255]).unwrap();
        let scene = world_backdrop_scene(&world, &backdrop, [0, 255, 0, 255]);
        for skip in [true, false] {
            let pixels = soft_world_pixels(&scene, 16, 16, None, skip);
            let center = 4 * (16 * 4) + 8 * 4;
            assert_eq!(
                &pixels[center..center + 4],
                &[255, 0, 0, 255],
                "skip {skip}"
            );
            assert_eq!(&pixels[0..4], &[0, 0, 255, 255], "skip {skip}");
        }
        // Backdrop first: a translucent world triangle blends over it.
        let mut translucent = Batch::default();
        translucent
            .triangle([
                Vertex::new([-2., -2., 3.], [255, 0, 0, 128]),
                Vertex::new([2., -2., 3.], [255, 0, 0, 128]),
                Vertex::new([0., 2., 3.], [255, 0, 0, 128]),
            ])
            .unwrap();
        let scene = Composition {
            clear: [0, 0, 0, 255],
            camera: Camera::default(),
            layers: [Layer::Backdrop(&backdrop), Layer::World(&translucent)],
        };
        let want = soft_world_pixels(&scene, 16, 16, None, true);
        assert_eq!(soft_world_pixels(&scene, 16, 16, None, false), want);
        let center = 4 * (16 * 4) + 8 * 4;
        assert_eq!(&want[center..center + 4], &[128, 0, 127, 255]);
        // A later backdrop-only composition must not test against
        // depth written by an earlier composition.
        let scene = world_backdrop_scene(&world, &backdrop, [0, 255, 0, 255]);
        let mut persistent = Offscreen::new(16, 16).unwrap();
        persistent.draw_composition(&scene).unwrap();
        persistent
            .draw_composition(&Composition {
                clear: [0, 255, 0, 255],
                camera: Camera::default(),
                layers: [Layer::Backdrop(&backdrop)],
            })
            .unwrap();
        assert!(
            persistent
                .pixels()
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| p == &[0, 0, 255, 255]),
            "stale depth occluded a later backdrop"
        );
        // Tie at the backdrop threshold: a world fragment stored
        // exactly at the far-plane step blocks the backdrop. The
        // scalar path compared f64 against f32 and let it through.
        let mut far = Batch::default();
        far.triangle([
            Vertex::new([-2., -2., -57.938305], [255, 0, 0, 255]),
            Vertex::new([2., -2., -57.938305], [255, 0, 0, 255]),
            Vertex::new([0., 2., -57.938305], [255, 0, 0, 255]),
        ])
        .unwrap();
        let scene = world_backdrop_scene(&far, &backdrop, [0, 255, 0, 255]);
        for skip in [true, false] {
            let pixels = soft_world_pixels(&scene, 16, 16, None, skip);
            let center = 8 * (16 * 4) + 8 * 4;
            assert_eq!(
                &pixels[center..center + 4],
                &[255, 0, 0, 255],
                "threshold tie skip {skip}"
            );
        }
    }

    #[cfg(feature = "soft")]
    #[test]
    fn soft_backdrop_large_tri_matches_scalar() {
        let mut world = Batch::default();
        world
            .triangle([
                Vertex::new([-2., -2., 3.], [255, 0, 0, 255]),
                Vertex::new([2., -2., 3.], [255, 0, 0, 255]),
                Vertex::new([0., 2., 3.], [255, 0, 0, 255]),
            ])
            .unwrap();
        let mut backdrop = Batch::default();
        backdrop
            .triangle([
                Vertex::new([-40., -10., 0.], [10, 200, 30, 255]),
                Vertex::new([140., -10., 0.], [40, 90, 220, 255]),
                Vertex::new([50., 90., 0.], [240, 180, 20, 255]),
            ])
            .unwrap();
        let scene = world_backdrop_scene(&world, &backdrop, [0, 255, 0, 255]);
        let want = soft_world_pixels(&scene, 96, 64, None, true);
        assert_eq!(soft_world_pixels(&scene, 96, 64, None, false), want);
    }

    #[cfg(feature = "soft")]
    #[test]
    fn soft_world_rejects_a_bad_camera_without_touching_pixels() {
        let mut world = Batch::default();
        world
            .triangle([Vertex::new([0., 0., 0.], [255; 4]); 3])
            .unwrap();
        let mut offscreen = target(4, 4, [7, 8, 9, 255]);
        let before = offscreen.pixels().to_vec();
        let bad = Camera {
            distance: -1.,
            pitch_degrees: 0.,
        };
        assert_eq!(
            offscreen.draw_composition(&Composition {
                clear: [255; 4],
                camera: bad,
                layers: [Layer::World(&world)],
            }),
            Err(Error::InvalidCamera)
        );
        assert_eq!(offscreen.pixels(), before.as_slice());
    }

    #[cfg(feature = "soft")]
    #[test]
    fn soft_world_retained_stream_matches_scalar() {
        let mut batch = Batch::default();
        batch
            .triangle([
                Vertex::new([-2., -2., 3.], [255, 0, 0, 255]),
                Vertex::new([2., -2., 3.], [0, 255, 0, 128]),
                Vertex::new([0., 2., 1.], [0, 0, 255, 255]),
            ])
            .unwrap();
        batch
            .triangle([
                Vertex::new([-3., 1., -2.], [255, 255, 0, 200]),
                Vertex::new([3., 1., -2.], [0, 255, 255, 90]),
                Vertex::new([0., -3., -2.], [255, 0, 255, 255]),
            ])
            .unwrap();
        batch.retain();
        let scene = world_scene(&batch, [9, 16, 33, 255]);
        let want = soft_world_pixels(&scene, 32, 24, None, true);
        let mut offscreen = Offscreen::new(32, 24).unwrap();
        for _ in 0..2 {
            offscreen.draw_composition(&scene).unwrap();
            assert_eq!(offscreen.pixels(), want.as_slice());
        }
    }

    #[cfg(all(feature = "soft", feature = "mesh3d"))]
    #[test]
    fn soft_world_view_and_indexed_match_the_camera_path() {
        let verts = [
            Vertex::new([-2., -2., 3.], [255, 0, 0, 255]),
            Vertex::new([2., -2., 3.], [255, 0, 0, 255]),
            Vertex::new([2., 2., 3.], [255, 0, 0, 255]),
            Vertex::new([-2., 2., 3.], [255, 0, 0, 255]),
        ];
        let mesh = crate::Mesh::new(&verts, &[0, 1, 2, 0, 2, 3]).unwrap();
        let view = crate::Transform3D::translation([0., 0., -6.]);
        let instances = [crate::Transform3D::IDENTITY];
        let via_camera = {
            let mut offscreen = Offscreen::new(16, 16).unwrap();
            offscreen
                .draw_composition(&Composition {
                    clear: [0, 0, 255, 255],
                    camera: Camera::default(),
                    layers: [Layer::IndexedWorld(&mesh, &instances, None)],
                })
                .unwrap();
            offscreen.pixels().to_vec()
        };
        let via_view = {
            let mut offscreen = Offscreen::new(16, 16).unwrap();
            offscreen
                .draw_composition(&Composition {
                    clear: [0, 0, 255, 255],
                    camera: Camera::default(),
                    layers: [Layer::IndexedWorld(&mesh, &instances, Some(&view))],
                })
                .unwrap();
            offscreen.pixels().to_vec()
        };
        assert_eq!(via_camera, via_view);
        let center = 4 * (16 * 4) + 8 * 4;
        assert_eq!(&via_camera[center..center + 4], &[255, 0, 0, 255]);
        // An invalid instance transform fails before the clear,
        // like the GPU path, and leaves the pixels untouched.
        let bad = [crate::Transform3D::scale([f32::NAN, 1., 1.])];
        let mut offscreen = target(16, 16, [7, 8, 9, 255]);
        let before = offscreen.pixels().to_vec();
        assert_eq!(
            offscreen.draw_composition(&Composition {
                clear: [255; 4],
                camera: Camera::default(),
                layers: [Layer::IndexedWorld(&mesh, &bad, None)],
            }),
            Err(Error::InvalidGeometry)
        );
        assert_eq!(offscreen.pixels(), before.as_slice());
    }

    #[cfg(all(feature = "soft", feature = "mesh3d"))]
    #[test]
    fn soft_indexed_large_translation_stays_visible() {
        // Instance at x=1e8 with a view that cancels it. The
        // composed matrix keeps the local triangle intact. The
        // materialized f32 world positions used before collapsed
        // all three vertices to one x coordinate.
        let verts = [
            Vertex::new([-1., -1., 0.], [255, 0, 0, 255]),
            Vertex::new([1., -1., 0.], [255, 0, 0, 255]),
            Vertex::new([0., 1., 0.], [255, 0, 0, 255]),
        ];
        let mesh = crate::Mesh::new(&verts, &[0, 1, 2]).unwrap();
        let shifted = crate::Transform3D::translation([100_000_000., 0., 0.]);
        let view =
            Camera::default().view() * crate::Transform3D::translation([-100_000_000., 0., 0.]);
        let mut offscreen = Offscreen::new(64, 48).unwrap();
        offscreen
            .draw_composition(&Composition {
                clear: [0, 0, 255, 255],
                camera: Camera::default(),
                layers: [Layer::IndexedWorld(&mesh, &[shifted], Some(&view))],
            })
            .unwrap();
        let center = 24 * (64 * 4) + 32 * 4;
        assert_eq!(&offscreen.pixels()[center..center + 4], &[255, 0, 0, 255]);
    }
}

#[cfg(all(test, feature = "soft", feature = "std"))]
mod thread_tests {
    use super::*;
    use crate::{Camera, Composition, Layer, Vertex};

    fn deck_batch() -> Batch {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) as u32
        };
        let mut batch = Batch::default();
        for _ in 0..160 {
            let x = (next() % 280) as f32;
            let y = (next() % 180) as f32;
            let w = 20. + (next() % 120) as f32;
            let h = 15. + (next() % 90) as f32;
            let color = [
                (next() % 256) as u8,
                (next() % 256) as u8,
                (next() % 256) as u8,
                [255, 200, 128][(next() % 3) as usize],
            ];
            let v = |dx: f32, dy: f32, z: f32| Vertex::new([x + dx, y + dy, z], color);
            batch
                .triangle([v(0., 0., 0.), v(w, h * 0.2, 0.), v(w * 0.4, h, 0.5)])
                .unwrap();
        }
        // A Z-crossing triangle takes the clipping path.
        let zc = [255u8, 80, 40, 180];
        batch
            .triangle([
                Vertex::new([10., 190., -2.], zc),
                Vertex::new([300., 210., 2.], zc),
                Vertex::new([150., 60., 0.5], zc),
            ])
            .unwrap();
        // Opaque and translucent rects plus a gradient quad deck.
        batch.rect(20., 20., 180., 90., [30, 90, 200, 255]).unwrap();
        batch
            .rect(60., 50., 180., 90., [220, 120, 40, 160])
            .unwrap();
        let g = [
            Vertex::new([0., 120., 0.], [0, 0, 0, 255]),
            Vertex::new([320., 120., 0.], [255, 255, 255, 255]),
            Vertex::new([320., 200., 0.], [255, 255, 255, 255]),
            Vertex::new([0., 200., 0.], [0, 0, 0, 255]),
        ];
        batch.triangle([g[0], g[1], g[2]]).unwrap();
        batch.triangle([g[0], g[2], g[3]]).unwrap();
        batch
    }

    fn world_batch() -> Batch {
        let mut batch = Batch::default();
        let tri = |batch: &mut Batch, z: f32, color: Color| {
            let v = |x: f32, y: f32| Vertex::new([x, y, z], color);
            batch
                .triangle([v(-2., -2.), v(2., -1.), v(0., 2.)])
                .unwrap();
        };
        tri(&mut batch, 1.5, [230, 60, 60, 255]);
        // Exact depth tie with the first triangle. First draw wins.
        tri(&mut batch, 1.5, [60, 230, 60, 255]);
        tri(&mut batch, 0.5, [60, 120, 230, 200]);
        tri(&mut batch, 2.5, [230, 220, 60, 255]);
        batch
    }

    fn render_flat(threads: usize, batch: &Batch) -> Vec<u8> {
        let mut target = Offscreen::with_threads(320, 240, threads).unwrap();
        assert_eq!(
            target.threads(),
            if threads <= 1 { 1 } else { threads.min(64) }
        );
        target.clear([9, 16, 33, 255]);
        target.draw_batch(batch);
        target.draw_batch(batch);
        target.pixels().to_vec()
    }

    #[test]
    fn threaded_flat_and_retained_match_single_thread() {
        for retained in [false, true] {
            let mut batch = deck_batch();
            if retained {
                batch.retain();
            }
            let single = render_flat(1, &batch);
            for threads in [2usize, 3, 4, 8] {
                assert_eq!(
                    render_flat(threads, &batch),
                    single,
                    "threads={threads} retained={retained}"
                );
            }
        }
    }

    #[cfg(all(feature = "soft", feature = "std"))]
    #[test]
    fn deferred_clear_matches_immediate_clear() {
        const A: Color = [200, 30, 40, 255];
        const B: Color = [10, 220, 90, 255];
        // Readback materializes the deferred fill.
        let mut pending = Offscreen::with_threads(320, 240, 8).unwrap();
        pending.clear(A);
        assert_eq!(pending.pixel(0, 0), Some(A));
        assert_eq!(pending.pixel(319, 239), Some(A));
        // A second clear replaces the deferred color.
        pending.clear(B);
        assert_eq!(pending.pixel(5, 5), Some(B));
        // A partial fill materializes first, then draws.
        pending.clear(A);
        pending.fill_rgb_rect(3, 4, 10, 10, [1, 2, 3]);
        assert_eq!(pending.pixel(0, 0), Some(A));
        assert_eq!(pending.pixel(5, 5), Some([1, 2, 3, 255]));
        // Dropping the pool keeps the deferred color readable.
        pending.clear(B);
        pending.set_threads(1);
        assert_eq!(pending.pixel(0, 0), Some(B));
        // Resize supersedes the deferred color with zeros.
        pending.clear(A);
        pending.resize(64, 64).unwrap();
        assert_eq!(pending.pixel(0, 0), Some([0, 0, 0, 0]));
        // A refused composition leaves the deferred clear
        // pending instead of applying or losing it.
        let mut world = Batch::default();
        world
            .triangle([Vertex::new([0., 0., 0.], [255; 4]); 3])
            .unwrap();
        let mut pending = Offscreen::with_threads(320, 240, 8).unwrap();
        pending.clear(A);
        let bad = Camera {
            distance: -1.,
            pitch_degrees: 0.,
        };
        assert_eq!(
            pending.draw_composition(&Composition {
                clear: [255; 4],
                camera: bad,
                layers: [Layer::World(&world)],
            }),
            Err(Error::InvalidCamera)
        );
        assert_eq!(pending.pixel(0, 0), Some(A));
        // A small serial draw over the deferred clear matches
        // the single-thread path byte for byte.
        let mut small = Batch::default();
        small
            .triangle([
                Vertex::new([10., 10., 0.], [255, 0, 0, 128]),
                Vertex::new([60., 10., 0.], [255, 0, 0, 128]),
                Vertex::new([10., 60., 0.], [255, 0, 0, 128]),
            ])
            .unwrap();
        let render = |threads: usize| {
            let mut target = Offscreen::with_threads(320, 240, threads).unwrap();
            target.clear(A);
            target.draw_batch(&small);
            target.pixels().to_vec()
        };
        assert_eq!(render(8), render(1));
    }

    // A medium mixed batch (estimated work between the hot and
    // cold dispatch floors) stays serial while the pool is
    // parked and dispatches right after a completed job, with
    // identical pixels either way.
    #[cfg(all(feature = "soft", feature = "std"))]
    #[test]
    fn cold_pool_keeps_medium_mixed_flat_serial_until_hot() {
        let singles = |count: usize| {
            let mut batch = Batch::default();
            for i in 0..count {
                let x = ((i % 20) * 40) as f32;
                let y = ((i / 20) * 40) as f32;
                batch
                    .triangle([
                        Vertex::new([x, y, 0.], [255, 0, 0, 255]),
                        Vertex::new([x + 40., y, 0.], [0, 255, 0, 255]),
                        Vertex::new([x, y + 40., 0.], [0, 0, 255, 255]),
                    ])
                    .unwrap();
            }
            batch
        };
        // 130 isolated triangles: 208,000 estimated work, past
        // the hot mixed floor and under the cold one.
        let medium = singles(130);
        let clear: Color = [9, 16, 33, 255];
        let mut serial = Offscreen::new(800, 520).unwrap();
        serial.clear(clear);
        serial.draw_batch(&medium);
        let want = serial.pixels().to_vec();

        let mut pooled = Offscreen::with_threads(800, 520, 8).unwrap();
        assert!(
            !pooled.target().dispatch_batch_z::<false>(&medium),
            "parked pool must not dispatch a medium mixed batch"
        );
        pooled.clear(clear);
        pooled.draw_batch(&medium);
        assert_eq!(pooled.pixels(), want.as_slice(), "cold serial draw");
        // A dispatching draw heats the pool; the medium batch
        // then dispatches under the hot floor. Retry a bounded
        // number of times so a preemption across the idle
        // threshold cannot flake the check.
        let big = singles(400);
        let mut dispatched = false;
        for _ in 0..10 {
            pooled.clear(clear);
            pooled.draw_batch(&big);
            pooled.clear(clear);
            if pooled.target().dispatch_batch_z::<false>(&medium) {
                dispatched = true;
                break;
            }
        }
        assert!(dispatched, "hot pool must dispatch a medium mixed batch");
        assert_eq!(pooled.pixels(), want.as_slice(), "hot dispatched draw");
    }

    #[test]
    fn threaded_world_and_backdrop_match_single_thread() {
        let world = world_batch();
        let mut retained_world = world_batch();
        retained_world.retain();
        let backdrop = deck_batch();
        let render = |threads: usize, retained: bool| -> Vec<u8> {
            let mut target = Offscreen::with_threads(320, 240, threads).unwrap();
            for _ in 0..2 {
                target
                    .draw_composition(&Composition {
                        clear: [9, 16, 33, 255],
                        camera: Camera::default(),
                        layers: [
                            Layer::World(if retained { &retained_world } else { &world }),
                            Layer::Backdrop(&backdrop),
                        ],
                    })
                    .unwrap();
            }
            target.pixels().to_vec()
        };
        for retained in [false, true] {
            let single = render(1, retained);
            for threads in [2usize, 4] {
                assert_eq!(
                    render(threads, retained),
                    single,
                    "threads={threads} retained={retained}"
                );
            }
        }
    }

    /// Retained world streams replay through the row-band index
    /// at thread counts above one. Tall overlapping translucent
    /// triangles cross many 16-row bands, so a band visit order
    /// or boundary error changes bytes against the serial
    /// replay, which walks the plain plan list.
    #[test]
    fn threaded_retained_world_bands_match_serial_order() {
        let mut batch = Batch::default();
        for i in 0..40u32 {
            let x = -2.5 + (i % 10) as f32 * 0.55;
            let y0 = -3.0 + (i / 10) as f32 * 0.35;
            let color = [
                (37 * i % 256) as u8,
                (91 * i % 256) as u8,
                (53 * i % 256) as u8,
                [90, 160, 230, 255][(i % 4) as usize],
            ];
            batch
                .triangle([
                    Vertex::new([x, y0, 1.0 + (i % 3) as f32 * 0.4], color),
                    Vertex::new([x + 0.7, y0 + 0.4, 1.0 + (i % 3) as f32 * 0.4], color),
                    Vertex::new([x + 0.2, y0 + 6.0, 1.0 + (i % 3) as f32 * 0.4], color),
                ])
                .unwrap();
        }
        batch.retain();
        let render = |threads: usize| -> Vec<u8> {
            let mut target = Offscreen::with_threads(320, 240, threads).unwrap();
            for _ in 0..2 {
                target
                    .draw_composition(&super::tests::world_scene(&batch, [9, 16, 33, 255]))
                    .unwrap();
            }
            target.pixels().to_vec()
        };
        let single = render(1);
        for threads in [2usize, 4, 8] {
            assert_eq!(render(threads), single, "threads={threads}");
        }
    }

    /// Batches below the dispatch gates stay on the calling
    /// thread at every pool size and must produce byte-identical
    /// output to the single-thread path, for flat and world
    /// layers alike. A large flat batch above the gate rides the
    /// strips and must match too.
    #[test]
    fn gated_small_batches_match_single_thread() {
        let mut small_flat = Batch::default();
        small_flat
            .triangle([
                Vertex::new([20., 30., 0.], [255, 0, 0, 255]),
                Vertex::new([90., 40., 0.], [0, 255, 0, 255]),
                Vertex::new([40., 110., 0.], [0, 0, 255, 255]),
            ])
            .unwrap();
        let flat_pixels = |threads: usize| -> Vec<u8> {
            let mut target = Offscreen::with_threads(320, 240, threads).unwrap();
            target.clear([9, 16, 33, 255]);
            target.draw_batch(&small_flat);
            target.pixels().to_vec()
        };
        let single_flat = flat_pixels(1);
        for threads in [2usize, 8] {
            assert_eq!(flat_pixels(threads), single_flat, "threads={threads}");
        }
        let mut small_world = Batch::default();
        small_world
            .triangle([
                Vertex::new([-0.4, -0.3, 1.], [255, 80, 40, 255]),
                Vertex::new([0.5, -0.2, 1.], [40, 255, 80, 255]),
                Vertex::new([0.0, 0.4, 1.], [80, 40, 255, 255]),
            ])
            .unwrap();
        small_world.retain();
        let world_pixels = |threads: usize| -> Vec<u8> {
            let mut target = Offscreen::with_threads(320, 240, threads).unwrap();
            for _ in 0..2 {
                target
                    .draw_composition(&super::tests::world_scene(&small_world, [9, 16, 33, 255]))
                    .unwrap();
            }
            target.pixels().to_vec()
        };
        let single_world = world_pixels(1);
        for threads in [2usize, 8] {
            assert_eq!(world_pixels(threads), single_world, "threads={threads}");
        }
        // The full deck batch matches as well, whichever side of
        // the gate its sampled estimate lands on.
        let big = deck_batch();
        let big_pixels = |threads: usize| -> Vec<u8> {
            let mut target = Offscreen::with_threads(320, 240, threads).unwrap();
            target.clear([9, 16, 33, 255]);
            target.draw_batch(&big);
            target.pixels().to_vec()
        };
        let single_big = big_pixels(1);
        for threads in [2usize, 8] {
            assert_eq!(big_pixels(threads), single_big, "threads={threads}");
        }
    }

    #[test]
    fn threaded_surface_matches_offscreen() {
        let batch = deck_batch();
        let single = render_flat(1, &batch);
        let (width, height, stride) = (320u32, 240u32, 320usize * 4 + 16);
        let mut buffer = vec![0xABu8; (height as usize - 1) * stride + width as usize * 4];
        for row in 0..height as usize {
            let start = row * stride;
            buffer[start..start + width as usize * 4]
                .copy_from_slice(&single[row * width as usize * 4..(row + 1) * width as usize * 4]);
        }
        // Draw the same two passes over the copied single-thread
        // result would double-blend translucent pixels, so instead
        // compare a fresh threaded surface against a fresh threaded
        // offscreen at equal counts and against single-thread
        // offscreen from an empty buffer.
        let mut surface = SurfaceMut::with_threads(&mut buffer, width, height, stride, 4).unwrap();
        assert_eq!(surface.threads(), 4);
        surface.clear([9, 16, 33, 255]);
        surface.draw_batch(&batch);
        surface.draw_batch(&batch);
        let mut expected = Offscreen::with_threads(width, height, 1).unwrap();
        expected.clear([9, 16, 33, 255]);
        expected.draw_batch(&batch);
        expected.draw_batch(&batch);
        for row in 0..height as usize {
            let start = row * stride;
            assert_eq!(
                &buffer[start..start + width as usize * 4],
                &expected.pixels()[row * width as usize * 4..(row + 1) * width as usize * 4],
                "row {row}"
            );
            if row + 1 < height as usize {
                assert!(
                    buffer[start + width as usize * 4..start + stride]
                        .iter()
                        .all(|&b| b == 0xAB)
                );
            }
        }
    }

    #[test]
    fn set_threads_updates_the_reported_count() {
        let mut target = Offscreen::new(320, 240).unwrap();
        assert_eq!(target.threads(), 1);
        target.set_threads(0);
        assert_eq!(target.threads(), 1);
        target.set_threads(3);
        assert_eq!(target.threads(), 3);
        target.set_threads(3);
        assert_eq!(target.threads(), 3);
        target.set_threads(1);
        assert_eq!(target.threads(), 1);
        target.set_threads(1000);
        assert_eq!(target.threads(), 64);
    }
}

#[cfg(all(test, feature = "soft-executor"))]
mod executor_tests {
    use super::*;
    use crate::{Camera, Composition, Layer, SoftExecutor, Vertex};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

    /// Overlapping translucent triangles plus rect and gradient
    /// decks on an 800 by 520 target, large enough to pass the
    /// dispatch gates. Strip order or chunk ownership mistakes
    /// change bytes against the single-thread render.
    fn deck_batch() -> Batch {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) as u32
        };
        let mut batch = Batch::default();
        for _ in 0..220 {
            let x = (next() % 700) as f32;
            let y = (next() % 440) as f32;
            let w = 20. + (next() % 140) as f32;
            let h = 15. + (next() % 110) as f32;
            let color = [
                (next() % 256) as u8,
                (next() % 256) as u8,
                (next() % 256) as u8,
                [255, 200, 128][(next() % 3) as usize],
            ];
            let v = |dx: f32, dy: f32, z: f32| Vertex::new([x + dx, y + dy, z], color);
            batch
                .triangle([v(0., 0., 0.), v(w, h * 0.2, 0.), v(w * 0.4, h, 0.5)])
                .unwrap();
        }
        batch
            .rect(20., 20., 300., 180., [30, 90, 200, 255])
            .unwrap();
        batch
            .rect(60., 50., 300., 180., [220, 120, 40, 160])
            .unwrap();
        let g = [
            Vertex::new([0., 300., 0.], [0, 0, 0, 255]),
            Vertex::new([800., 300., 0.], [255, 255, 255, 255]),
            Vertex::new([800., 460., 0.], [255, 255, 255, 255]),
            Vertex::new([0., 460., 0.], [0, 0, 0, 255]),
        ];
        batch.triangle([g[0], g[1], g[2]]).unwrap();
        batch.triangle([g[0], g[2], g[3]]).unwrap();
        batch
    }

    fn world_batch() -> Batch {
        let mut batch = Batch::default();
        let tri = |batch: &mut Batch, z: f32, color: Color| {
            let v = |x: f32, y: f32| Vertex::new([x, y, z], color);
            batch
                .triangle([v(-2., -2.), v(2., -1.), v(0., 2.)])
                .unwrap();
        };
        tri(&mut batch, 1.5, [230, 60, 60, 255]);
        // Exact depth tie with the first triangle. First draw wins.
        tri(&mut batch, 1.5, [60, 230, 60, 255]);
        tri(&mut batch, 0.5, [60, 120, 230, 200]);
        tri(&mut batch, 2.5, [230, 220, 60, 255]);
        batch
    }

    fn fnv(pixels: &[u8]) -> u64 {
        pixels.iter().fold(0xcbf2_9ce4_8422_2325u64, |hash, &byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
        })
    }

    /// Fake executor that runs every participant on the calling
    /// thread, in id order. Records job count and the mask of
    /// participant ids it was handed across all jobs.
    #[derive(Clone)]
    struct SerialExecutor {
        threads: usize,
        parked: bool,
        jobs: Arc<AtomicUsize>,
        ids: Arc<AtomicU64>,
    }

    impl SerialExecutor {
        fn new(threads: usize) -> Self {
            Self {
                threads,
                parked: false,
                jobs: Arc::new(AtomicUsize::new(0)),
                ids: Arc::new(AtomicU64::new(0)),
            }
        }
    }

    impl SoftExecutor for SerialExecutor {
        fn threads(&self) -> usize {
            self.threads
        }

        fn execute(&self, participant: &(dyn Fn(usize) + Sync)) {
            self.jobs.fetch_add(1, Ordering::SeqCst);
            for id in 0..self.threads {
                self.ids.fetch_or(1u64 << id, Ordering::SeqCst);
                participant(id);
            }
        }

        fn workers_parked(&self) -> bool {
            self.parked
        }
    }

    /// Fake pool executor: participant zero inline, the rest on
    /// scoped threads spawned per job. Records how many
    /// participant invocations ran off the calling thread.
    #[derive(Clone)]
    struct PoolExecutor {
        threads: usize,
        jobs: Arc<AtomicUsize>,
        ids: Arc<AtomicU64>,
        foreign: Arc<AtomicUsize>,
    }

    impl PoolExecutor {
        fn new(threads: usize) -> Self {
            Self {
                threads,
                jobs: Arc::new(AtomicUsize::new(0)),
                ids: Arc::new(AtomicU64::new(0)),
                foreign: Arc::new(AtomicUsize::new(0)),
            }
        }
    }

    impl SoftExecutor for PoolExecutor {
        fn threads(&self) -> usize {
            self.threads
        }

        fn execute(&self, participant: &(dyn Fn(usize) + Sync)) {
            self.jobs.fetch_add(1, Ordering::SeqCst);
            let caller = std::thread::current().id();
            let run = |id: usize| {
                self.ids.fetch_or(1u64 << id, Ordering::SeqCst);
                if std::thread::current().id() != caller {
                    self.foreign.fetch_add(1, Ordering::SeqCst);
                }
                participant(id);
            };
            std::thread::scope(|scope| {
                for id in 1..self.threads {
                    scope.spawn(move || run(id));
                }
                run(0);
            });
        }
    }

    /// Executor that breaks the invocation contract in one
    /// chosen way. The draw must still land byte-identical:
    /// duplicate and out-of-range ids are ignored and unclaimed
    /// chunks drain on the calling thread.
    struct BrokenExecutor {
        threads: usize,
        behavior: Behavior,
    }

    #[derive(Clone, Copy)]
    enum Behavior {
        Nobody,
        Only(usize),
        DuplicateAndOutOfRange,
    }

    impl SoftExecutor for BrokenExecutor {
        fn threads(&self) -> usize {
            self.threads
        }

        fn execute(&self, participant: &(dyn Fn(usize) + Sync)) {
            match self.behavior {
                Behavior::Nobody => {}
                Behavior::Only(id) => participant(id),
                Behavior::DuplicateAndOutOfRange => {
                    participant(0);
                    participant(0);
                    participant(self.threads + 7);
                    participant(1);
                    participant(1);
                }
            }
        }
    }

    fn render_flat<E: SoftExecutor + 'static>(executor: E, batch: &Batch) -> Vec<u8> {
        let mut target = Offscreen::with_executor(800, 520, executor).unwrap();
        target.clear([9, 16, 33, 255]);
        target.draw_batch(batch);
        target.draw_batch(batch);
        target.pixels().to_vec()
    }

    fn render_serial(batch: &Batch) -> Vec<u8> {
        let mut target = Offscreen::new(800, 520).unwrap();
        target.clear([9, 16, 33, 255]);
        target.draw_batch(batch);
        target.draw_batch(batch);
        target.pixels().to_vec()
    }

    #[test]
    fn serial_and_pool_executors_match_single_thread_hash() {
        for retained in [false, true] {
            let mut batch = deck_batch();
            if retained {
                batch.retain();
            }
            let single = render_serial(&batch);

            let serial = SerialExecutor::new(4);
            let pixels = render_flat(serial.clone(), &batch);
            assert_eq!(pixels, single, "serial executor retained={retained}");
            assert_eq!(fnv(&pixels), fnv(&single));
            assert!(serial.jobs.load(Ordering::SeqCst) > 0, "deck must dispatch");
            assert_eq!(serial.ids.load(Ordering::SeqCst), 0b1111);

            for threads in [2usize, 4, 8] {
                let pool = PoolExecutor::new(threads);
                let pixels = render_flat(pool.clone(), &batch);
                assert_eq!(pixels, single, "pool threads={threads} retained={retained}");
                assert_eq!(fnv(&pixels), fnv(&single));
                assert!(pool.jobs.load(Ordering::SeqCst) > 0, "deck must dispatch");
                assert_eq!(pool.ids.load(Ordering::SeqCst), (1u64 << threads) - 1);
                assert!(
                    pool.foreign.load(Ordering::SeqCst) > 0,
                    "participants must run off the calling thread"
                );
            }
        }
    }

    #[test]
    fn executor_world_and_backdrop_match_single_thread() {
        let world = world_batch();
        let backdrop = deck_batch();
        let render = |target: &mut Offscreen| {
            for _ in 0..2 {
                target
                    .draw_composition(&Composition {
                        clear: [9, 16, 33, 255],
                        camera: Camera::default(),
                        layers: [Layer::World(&world), Layer::Backdrop(&backdrop)],
                    })
                    .unwrap();
            }
            target.pixels().to_vec()
        };
        let single = render(&mut Offscreen::new(800, 520).unwrap());
        let pool = PoolExecutor::new(4);
        let mut pooled = Offscreen::with_executor(800, 520, pool.clone()).unwrap();
        assert_eq!(pooled.threads(), 4);
        let pixels = render(&mut pooled);
        assert_eq!(pixels, single);
        assert_eq!(fnv(&pixels), fnv(&single));
        assert!(pool.jobs.load(Ordering::SeqCst) > 0, "scene must dispatch");
    }

    #[test]
    fn misbehaving_executor_still_produces_identical_pixels() {
        let batch = deck_batch();
        let single = render_serial(&batch);
        for behavior in [
            Behavior::Nobody,
            Behavior::Only(2),
            Behavior::DuplicateAndOutOfRange,
        ] {
            let pixels = render_flat(
                BrokenExecutor {
                    threads: 4,
                    behavior,
                },
                &batch,
            );
            assert_eq!(pixels, single);
            assert_eq!(fnv(&pixels), fnv(&single));
        }
    }

    /// Executor that reports its own drop, to pin install and
    /// replacement ownership.
    struct TrackedExecutor {
        threads: usize,
        dropped: Arc<AtomicBool>,
    }

    impl SoftExecutor for TrackedExecutor {
        fn threads(&self) -> usize {
            self.threads
        }

        fn execute(&self, participant: &(dyn Fn(usize) + Sync)) {
            for id in 0..self.threads {
                participant(id);
            }
        }
    }

    impl Drop for TrackedExecutor {
        fn drop(&mut self) {
            self.dropped.store(true, Ordering::SeqCst);
        }
    }

    #[test]
    fn executor_install_rules_match_set_threads() {
        let batch = deck_batch();
        let single = render_serial(&batch);
        let mut target = Offscreen::new(800, 520).unwrap();
        assert_eq!(target.threads(), 1);

        // Counts of 0 or 1 install nothing and drop the executor.
        for threads in [0usize, 1] {
            let dropped = Arc::new(AtomicBool::new(false));
            target.set_executor(TrackedExecutor {
                threads,
                dropped: Arc::clone(&dropped),
            });
            assert_eq!(target.threads(), 1);
            assert!(dropped.load(Ordering::SeqCst), "threads={threads}");
        }

        // The count snapshots at install and clamps to the pool
        // ceiling.
        target.set_executor(SerialExecutor::new(1000));
        assert_eq!(target.threads(), 64);

        // Installing again replaces and drops the previous
        // executor; the draw stays byte-identical.
        let dropped = Arc::new(AtomicBool::new(false));
        target.set_executor(TrackedExecutor {
            threads: 4,
            dropped: Arc::clone(&dropped),
        });
        assert_eq!(target.threads(), 4);
        assert!(!dropped.load(Ordering::SeqCst));
        target.clear([9, 16, 33, 255]);
        target.draw_batch(&batch);
        target.draw_batch(&batch);
        assert_eq!(target.pixels(), single.as_slice());
        target.set_executor(SerialExecutor::new(1));
        assert_eq!(target.threads(), 1);
        assert!(dropped.load(Ordering::SeqCst));

        // One executor shared through Arc serves several
        // targets, including a borrowed surface state.
        let shared: Arc<dyn SoftExecutor> = Arc::new(PoolExecutor::new(4));
        let mut first = Offscreen::with_executor(800, 520, Arc::clone(&shared)).unwrap();
        let mut second = Offscreen::new(800, 520).unwrap();
        second.set_executor(Arc::clone(&shared));
        for target in [&mut first, &mut second] {
            target.clear([9, 16, 33, 255]);
            target.draw_batch(&batch);
            target.draw_batch(&batch);
            assert_eq!(target.pixels(), single.as_slice());
        }
        let mut state = SoftState::new();
        state.set_executor(Arc::clone(&shared));
        assert_eq!(state.threads(), 4);
        let mut buffer = vec![0u8; 800 * 520 * 4];
        let mut surface =
            SurfaceMut::new_with_state(&mut state, &mut buffer, 800, 520, 800 * 4).unwrap();
        surface.clear([9, 16, 33, 255]);
        surface.draw_batch(&batch);
        surface.draw_batch(&batch);
        drop(surface);
        assert_eq!(buffer, single);
        let mut buffer = vec![0u8; 800 * 520 * 4];
        let mut surface =
            SurfaceMut::with_executor(&mut buffer, 800, 520, 800 * 4, SerialExecutor::new(4))
                .unwrap();
        assert_eq!(surface.threads(), 4);
        surface.clear([9, 16, 33, 255]);
        surface.draw_batch(&batch);
        surface.draw_batch(&batch);
        drop(surface);
        assert_eq!(buffer, single);
    }

    #[cfg(feature = "std")]
    #[test]
    fn executor_and_std_pool_replace_each_other() {
        let batch = deck_batch();
        let single = render_serial(&batch);
        let mut target = Offscreen::with_executor(800, 520, PoolExecutor::new(4)).unwrap();
        assert_eq!(target.threads(), 4);
        // Same count through set_threads still replaces the
        // executor with the std pool instead of keeping it.
        target.set_threads(4);
        assert_eq!(target.threads(), 4);
        target.clear([9, 16, 33, 255]);
        target.draw_batch(&batch);
        target.draw_batch(&batch);
        assert_eq!(target.pixels(), single.as_slice());
        // And back: installing an executor drops the std pool.
        target.set_executor(SerialExecutor::new(3));
        assert_eq!(target.threads(), 3);
        target.clear([9, 16, 33, 255]);
        target.draw_batch(&batch);
        target.draw_batch(&batch);
        assert_eq!(target.pixels(), single.as_slice());
        target.set_threads(1);
        assert_eq!(target.threads(), 1);
    }

    #[test]
    fn parked_executor_keeps_medium_batch_serial() {
        // Isolated triangles: 130 estimate 208,000 work, past
        // the hot mixed floor and under the cold one; 400 pass
        // both. A parked executor must not be woken for the
        // medium batch and must dispatch the large one.
        let singles = |count: usize| {
            let mut batch = Batch::default();
            for i in 0..count {
                let x = ((i % 20) * 40) as f32;
                let y = ((i / 20) * 40) as f32;
                batch
                    .triangle([
                        Vertex::new([x, y, 0.], [255, 0, 0, 255]),
                        Vertex::new([x + 40., y, 0.], [0, 255, 0, 255]),
                        Vertex::new([x, y + 40., 0.], [0, 0, 255, 255]),
                    ])
                    .unwrap();
            }
            batch
        };
        let medium = singles(130);
        let mut serial = Offscreen::new(800, 520).unwrap();
        serial.clear([9, 16, 33, 255]);
        serial.draw_batch(&medium);
        let want = serial.pixels().to_vec();

        let mut parked = SerialExecutor::new(8);
        parked.parked = true;
        let mut target = Offscreen::with_executor(800, 520, parked.clone()).unwrap();
        target.clear([9, 16, 33, 255]);
        target.draw_batch(&medium);
        assert_eq!(target.pixels(), want.as_slice());
        assert_eq!(
            parked.jobs.load(Ordering::SeqCst),
            0,
            "parked executor woken"
        );
        target.clear([9, 16, 33, 255]);
        target.draw_batch(&singles(400));
        assert!(
            parked.jobs.load(Ordering::SeqCst) > 0,
            "large batch must dispatch"
        );
    }
}
