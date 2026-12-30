//! Compile-time pixel formats for an owned CPU surface, behind
//! the `pixel` feature. Callers who never enable it compile none
//! of this, and the [`Offscreen`](super::Offscreen) and
//! [`SurfaceMut`](super::SurfaceMut) paths stay byte and
//! instruction identical.
//!
//! [`Surface`] is generic over a [`Pixel`] type. The default,
//! [`Rgba8`], is the premultiplied RGBA8 storage Risco has
//! always used, and its draws delegate to the same rasterizer
//! `Offscreen` uses, soft SIMD kernels and retained plans
//! included, so `Surface` and `Offscreen` produce identical
//! bytes for the same clear and batch sequence. The other byte
//! types delegate the same way in their [`PixelFormat`] layout.
//! [`Rgba16`] and [`Rgba32F`] store wider channels and draw
//! through a generic scan that reuses the exact coverage,
//! top-left and Z-clip rules of the unmasked scan, converting
//! each fragment into the pixel working space before blending.
//! A consumer type implements [`Pixel`] the same way and
//! instantiates only the generic scan and its own conversions:
//! nothing is dispatched dynamically and no format the caller
//! never names is compiled into their binary.
//!
//! Every format draws the full CPU surface contract
//! [`Offscreen`](super::Offscreen) draws: flat batches, masked
//! and blended batches, and compositions with backdrop, world,
//! indexed and textured layers under the same feature gates.
//! With the `soft` feature the built-in formats keep a
//! [`SoftState`](super::SoftState) between draws, so depth,
//! texture slots and the strip pool persist exactly as they do
//! on `Offscreen`, and strip threads or a caller executor split
//! the generic scan over row strips with output identical to
//! the single-thread path. A consumer format gets the same
//! composition, texture and thread behavior by naming
//! `SoftState` as its [`Pixel::State`], or by embedding one in
//! its own state and exposing it through [`DrawState`]; a
//! stateless format draws flat and backdrop layers and rejects
//! world and textured layers as a target without `soft` does.

use alloc::vec::Vec;

use crate::{Batch, Color, Composition, DrawResult, Error, Vertex, try_vec_filled};

use super::{Node, PixelFormat, SurfaceMut, clip_z, covered_weights, edge, is_top_left};
use super::{clamp_ceil_u32, clamp_floor_u32, src_from_weights};

#[cfg(feature = "mask")]
use super::AlphaMask;
/// Backdrop far-plane depth test value, mirroring
/// `crate::BACKDROP_DEPTH` where that constant compiles.
#[cfg(any(feature = "vulkan-host", feature = "window", feature = "soft"))]
use crate::BACKDROP_DEPTH;
#[cfg(all(not(feature = "std"), not(test)))]
use crate::float::Float as _;
#[cfg(not(any(feature = "vulkan-host", feature = "window", feature = "soft")))]
const BACKDROP_DEPTH: f32 = 65534. / 65535.;
#[cfg(feature = "soft")]
use super::SoftState;

mod scene;

/// Drawing state a built-in format surface keeps between
/// draws: the retained plans, depth buffer, texture slots and
/// strip pool of the rasterizer, or nothing without the
/// `soft` feature.
#[cfg(feature = "soft")]
type ByteState = SoftState;
#[cfg(not(feature = "soft"))]
type ByteState = ();

/// State a [`Surface`] keeps between draws for one pixel
/// format, named by [`Pixel::State`].
///
/// The composition, texture and strip-thread behavior of a
/// surface reads its depth buffer, texture slots and worker
/// pool from a [`SoftState`](super::SoftState) this trait
/// exposes. The built-in formats name `SoftState` itself
/// under the `soft` feature. A consumer format with its own
/// state embeds a `SoftState` and returns it here to draw
/// world and textured layers and to split draws over strips;
/// the default `None` keeps the format stateless, drawing
/// flat and backdrop layers only. Without the `soft` feature
/// the trait is a marker and every format is stateless, as
/// [`Offscreen`](super::Offscreen) is without `soft`.
pub trait DrawState: Default {
    /// The soft rasterizer state behind this state, when it
    /// carries one.
    #[cfg(feature = "soft")]
    fn soft(&self) -> Option<&SoftState> {
        None
    }

    /// The soft rasterizer state behind this state, when it
    /// carries one.
    #[cfg(feature = "soft")]
    fn soft_mut(&mut self) -> Option<&mut SoftState> {
        None
    }
}

impl DrawState for () {}

#[cfg(feature = "soft")]
impl DrawState for SoftState {
    fn soft(&self) -> Option<&SoftState> {
        Some(self)
    }

    fn soft_mut(&mut self) -> Option<&mut SoftState> {
        Some(self)
    }
}

/// One stored pixel of a [`Surface`], chosen at compile time.
///
/// The trait separates storage from the working space fragments
/// blend in. Working channels are premultiplied `[f32; 4]` in
/// `[0, 1]`: red, green, blue and alpha, with color already
/// scaled by alpha, in the color space the format stores.
/// Encoded formats work in sRGB-encoded values, matching every
/// other Risco surface; [`Rgba32F`] works in linear light, so
/// its [`Pixel::from_encoded_straight`] decodes the encoded
/// vertex colors before they premultiply. A format with no
/// alpha channel, such as a print CMYK pixel, reports
/// [`Pixel::HAS_ALPHA`] as false and returns alpha one from
/// [`Pixel::to_premultiplied`], so source-over composites
/// against an opaque backdrop.
///
/// Implement `CHANNELS`, `State`, [`Pixel::from_premultiplied`]
/// and [`Pixel::to_premultiplied`] for a custom format. The
/// remaining methods default to a correct generic path: the
/// scan in this module, source-over through
/// [`Pixel::blend_over`], compositions with backdrop, world,
/// indexed and textured layers, and, with the `blend` and
/// `mask` features, the separable blend modes and coverage
/// masks the byte surfaces support. Name
/// [`SoftState`](super::SoftState) as `State` under the
/// `soft` feature for world and textured layers, texture
/// slots and strip threads; `()` keeps the format stateless.
/// Override a `draw` or `clear` method only to supply a
/// specialized kernel for the format, as [`Rgba8`] does; an
/// override must keep the semantics the matching [`Surface`]
/// method describes, including coverage, interpolation, Z
/// clipping, depth and the batch blend mode. Pixels are
/// `Send` so strip workers can write disjoint rows of one
/// surface; a format holding a raw pointer asserts that
/// itself.
pub trait Pixel: Copy + Send {
    /// Stored channels per pixel, alpha included when present.
    const CHANNELS: usize;

    /// Whether storage carries an alpha channel. Formats
    /// without one composite against an opaque backdrop.
    const HAS_ALPHA: bool = true;

    /// State the surface keeps between draws for this format.
    /// The built-in formats keep the rasterizer state their
    /// draws reuse under the `soft` feature and `()` without
    /// it. A consumer format names `SoftState` for the full
    /// composition, texture and strip behavior, embeds one in
    /// its own [`DrawState`], or uses `()` to stay stateless.
    /// Only the named format's state is ever sized into a
    /// surface.
    type State: DrawState;

    /// Store one premultiplied working-space pixel. Channels
    /// clamp to `[0, 1]` and a NaN channel stores as zero, so
    /// any finite or non-finite input has a defined store.
    fn from_premultiplied(premult: [f32; 4]) -> Self;

    /// Recover the premultiplied working-space pixel from
    /// storage. A format whose storage rounds, such as the
    /// byte formats, recovers the rounded value.
    fn to_premultiplied(self) -> [f32; 4];

    /// Convert one straight sRGB-encoded color, as vertex and
    /// clear colors arrive, into straight channels in this
    /// format's working space. Alpha passes through unchanged.
    /// Encoded formats keep the identity; a linear format
    /// decodes each color channel.
    fn from_encoded_straight(straight: [f32; 4]) -> [f32; 4] {
        straight
    }

    /// Store one straight encoded [`Color`], as clear colors
    /// arrive. The default converts through the working space;
    /// alpha zero stores the empty pixel
    /// `from_premultiplied([0.; 4])`.
    fn from_straight(color: Color) -> Self {
        let straight = color.map(|channel| f32::from(channel) / 255.);
        let working = Self::from_encoded_straight(straight);
        let alpha = working[3];
        Self::from_premultiplied([
            working[0] * alpha,
            working[1] * alpha,
            working[2] * alpha,
            alpha,
        ])
    }

    /// Straight sRGB-encoded bytes of one stored pixel, as
    /// [`Surface::write_straight`] writes. The default
    /// recovers the straight working-space channels and
    /// rounds them to bytes, which is exact for opaque
    /// pixels of an encoded format; alpha zero writes
    /// `[0, 0, 0, 0]`. A linear format overrides it to encode
    /// back to sRGB, and the byte formats override it with
    /// the exact stored-byte conversion.
    fn write_straight_pixel(pixel: Self) -> Color {
        let straight = straight_of(pixel);
        if straight[3] <= 0. {
            return [0; 4];
        }
        straight.map(|channel| {
            if channel.is_nan() {
                0
            } else {
                (channel.clamp(0., 1.) * 255. + 0.5) as u8
            }
        })
    }

    /// Composite one premultiplied working-space source over
    /// this pixel, with `coverage` in `[0, 1]` scaling the
    /// source alpha once, as a coverage mask or an antialiased
    /// edge would. The default is Porter-Duff source-over in
    /// the working space. A coverage or source alpha of zero
    /// leaves the stored pixel unchanged, so a transparent
    /// fragment never rewrites a straight or alpha-less
    /// destination. Override it when the storage blends in its
    /// own channel space instead of through the working space.
    fn blend_over(&mut self, src_premult: [f32; 4], coverage: f32) {
        let coverage = coverage.clamp(0., 1.);
        let alpha = src_premult[3].clamp(0., 1.) * coverage;
        if alpha.is_nan() || alpha <= 0. {
            return;
        }
        let dst = self.to_premultiplied();
        let rest = 1. - alpha;
        *self = Self::from_premultiplied([
            src_premult[0] * coverage + dst[0] * rest,
            src_premult[1] * coverage + dst[1] * rest,
            src_premult[2] * coverage + dst[2] * rest,
            alpha + dst[3].clamp(0., 1.) * rest,
        ]);
    }

    /// Composite one premultiplied working-space source at
    /// full coverage over a run of pixels, as a proven
    /// interior span of a uniform triangle does. The default
    /// blends each pixel through [`Pixel::blend_over`]; the
    /// wider built-in formats override it with a portable
    /// SIMD kernel under the `soft` feature. An override must
    /// land exactly the pixels the default lands, including
    /// the transparent-source identity, so output never
    /// depends on span length.
    fn blend_span(pixels: &mut [Self], src_premult: [f32; 4]) {
        for pixel in pixels {
            pixel.blend_over(src_premult, 1.);
        }
    }

    /// Fill `pixels`, a packed `width` by `height` surface,
    /// with one straight color. The default fills with
    /// [`Pixel::from_straight`], splitting the fill over the
    /// strip pool when the state carries one; the byte
    /// formats override it with the rasterizer clear their
    /// storage already uses.
    fn clear(pixels: &mut [Self], width: u32, height: u32, color: Color, state: &mut Self::State) {
        if scene::dispatch_clear::<Self>(pixels, width, height, color, state) {
            return;
        }
        pixels.fill(Self::from_straight(color));
    }

    /// Draw one flat batch into a packed `width` by `height`
    /// surface, with the semantics [`Surface::draw_batch`]
    /// describes. The default is the generic scan, splitting
    /// over the strip pool when the state carries one; the
    /// byte formats override it with the rasterizer their
    /// storage already uses, SIMD kernels included.
    fn draw_batch(
        pixels: &mut [Self],
        width: u32,
        height: u32,
        batch: &Batch,
        state: &mut Self::State,
    ) {
        #[cfg(feature = "blend")]
        if !batch.blend_mode().is_source_over() {
            let mode = batch.blend_mode();
            draw_generic(
                pixels,
                width,
                height,
                [0, 0, width, height],
                0,
                batch,
                &Blended(&mode),
                |_, _| 1.,
                GenericOpts::FLAT,
                None,
            );
            return;
        }
        if scene::dispatch_flat::<Self>(pixels, width, height, batch, false, state) {
            return;
        }
        draw_generic(
            pixels,
            width,
            height,
            [0, 0, width, height],
            0,
            batch,
            &SourceOver,
            |_, _| 1.,
            GenericOpts::FLAT,
            None,
        );
    }

    /// Draw one composition into a packed `width` by
    /// `height` surface, with the semantics
    /// [`Surface::draw_composition`] describes. The default
    /// clears and draws each layer through the generic scan,
    /// reading depth, texture slots and the strip pool from
    /// the state; the byte formats override it with the
    /// rasterizer their storage already uses.
    fn draw_composition<const N: usize>(
        pixels: &mut [Self],
        width: u32,
        height: u32,
        scene: &Composition<'_, N>,
        state: &mut Self::State,
    ) -> DrawResult {
        scene::draw_composition_generic::<Self, N>(pixels, width, height, scene, state)
    }

    /// Draw one flat batch under a compile-time blend function,
    /// overriding the batch mode for this draw. Requires the
    /// `blend` feature. The default composites per pixel in
    /// the working space through [`crate::composite`], so a
    /// linear format blends in linear light and an encoded
    /// format matches the byte surfaces; a transparent
    /// fragment leaves the stored pixel unchanged.
    #[cfg(feature = "blend")]
    fn draw_batch_with_blend<B: crate::Blend>(
        pixels: &mut [Self],
        width: u32,
        height: u32,
        blend: &B,
        batch: &Batch,
        _state: &mut Self::State,
    ) {
        draw_generic(
            pixels,
            width,
            height,
            [0, 0, width, height],
            0,
            batch,
            &Blended(blend),
            |_, _| 1.,
            GenericOpts::PLAIN,
            None,
        );
    }

    /// Draw one flat batch through a coverage mask, the mask
    /// value at each destination pixel scaling the fragment
    /// alpha once per triangle before blending. Requires the
    /// `mask` feature. The default scan reads the same mask
    /// coverage the byte surfaces read, so a mask value of 255
    /// draws as unmasked and 0, including every pixel outside
    /// the mask, draws nothing. With the `blend` feature a
    /// non-source-over batch keeps its mode under the mask.
    #[cfg(feature = "mask")]
    fn draw_batch_masked(
        pixels: &mut [Self],
        width: u32,
        height: u32,
        batch: &Batch,
        mask: AlphaMask<'_>,
        _state: &mut Self::State,
    ) {
        let Some(bounds) = mask.bounds(width, height) else {
            return;
        };
        #[cfg(feature = "blend")]
        if !batch.blend_mode().is_source_over() {
            let mode = batch.blend_mode();
            draw_generic(
                pixels,
                width,
                height,
                bounds,
                0,
                batch,
                &Blended(&mode),
                |x, y| mask.coverage(x, y) as f32,
                GenericOpts::PLAIN,
                None,
            );
            return;
        }
        draw_generic(
            pixels,
            width,
            height,
            bounds,
            0,
            batch,
            &SourceOver,
            |x, y| mask.coverage(x, y) as f32,
            GenericOpts::PLAIN,
            None,
        );
    }
}

/// An owned CPU surface storing pixels of one compile-time
/// format. The default format is [`Rgba8`], the premultiplied
/// RGBA8 storage [`Offscreen`](super::Offscreen) uses, and a
/// default surface produces identical bytes to an `Offscreen`
/// for the same clear and batch sequence.
///
/// Rows run from the top of the image, packed with no padding.
/// Input colors are straight sRGB-encoded RGBA, as [`Color`]
/// defines, whatever the storage format; the format describes
/// storage and its working space only. The surface draws the
/// full CPU contract `Offscreen` draws: flat batches,
/// compositions with backdrop, world, indexed and textured
/// layers, texture slots, strip threads and executors, under
/// the same feature gates. Drawing allocates nothing after
/// warmup on the generic scan; a format whose state carries
/// the rasterizer state allocates its depth buffer, texture
/// copies and retained plans on first use and then persists
/// them, matching `Offscreen`.
pub struct Surface<P: Pixel = Rgba8> {
    width: u32,
    height: u32,
    pixels: Vec<P>,
    state: P::State,
}

impl<P: Pixel> Surface<P> {
    /// Create a surface holding the empty pixel
    /// `P::from_premultiplied([0.; 4])` everywhere: transparent
    /// black for the RGBA formats, unprinted white for an
    /// alpha-less print format. Zero sizes return
    /// [`Error::InvalidSize`], as does a pixel type with no
    /// storage or no channels, whose byte count could not
    /// bound the allocation. Sizes whose pixel or byte count
    /// overflows return [`Error::CapacityOverflow`] before any
    /// allocation is attempted.
    pub fn new(width: u32, height: u32) -> DrawResult<Self> {
        if width == 0 || height == 0 || size_of::<P>() == 0 || P::CHANNELS == 0 {
            return Err(Error::InvalidSize);
        }
        let count = (width as usize)
            .checked_mul(height as usize)
            .ok_or(Error::CapacityOverflow)?;
        let bytes = count
            .checked_mul(size_of::<P>())
            .ok_or(Error::CapacityOverflow)?;
        if bytes > isize::MAX as usize {
            return Err(Error::CapacityOverflow);
        }
        let pixels = try_vec_filled(count, P::from_premultiplied([0.; 4]))?;
        Ok(Self {
            width,
            height,
            pixels,
            state: P::State::default(),
        })
    }

    /// Image width in pixels.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Image height in pixels.
    pub fn height(&self) -> u32 {
        self.height
    }

    /// The stored pixels, top row first, packed with no
    /// padding, in the format `P` stores them.
    pub fn pixels(&self) -> &[P] {
        &self.pixels
    }

    /// The stored pixels for direct writing. The existing
    /// contents are the destination of later draws, read back
    /// through [`Pixel::to_premultiplied`], so a caller can
    /// seed the surface instead of clearing it.
    pub fn pixels_mut(&mut self) -> &mut [P] {
        &mut self.pixels
    }

    /// One stored pixel by coordinates with the origin at the
    /// top left.
    pub fn pixel(&self, x: u32, y: u32) -> Option<P> {
        if x >= self.width || y >= self.height {
            return None;
        }
        self.pixels
            .get(y as usize * self.width as usize + x as usize)
            .copied()
    }

    /// Fill every pixel with one straight color, converted to
    /// the surface format.
    pub fn clear(&mut self, color: Color) {
        P::clear(
            &mut self.pixels,
            self.width,
            self.height,
            color,
            &mut self.state,
        );
    }

    /// Draw one batch with the flat semantics
    /// [`Offscreen::draw_batch`](super::Offscreen::draw_batch)
    /// describes: pixel-space coordinates with positive Y down,
    /// coverage by pixel center under the top-left rule,
    /// straight vertex colors interpolating across each
    /// triangle, Z clipping against [-1, 1], and non-finite
    /// triangles drawing nothing. Compositing is source-over in
    /// the format working space, or the batch blend mode with
    /// the `blend` feature. The default [`Rgba8`] surface draws
    /// through the same rasterizer as `Offscreen`, SIMD kernels
    /// included, and lands identical bytes; wider and consumer
    /// formats draw through the generic scan, which
    /// covers exactly the same pixels and rounds once at the
    /// store.
    pub fn draw_batch(&mut self, batch: &Batch) {
        P::draw_batch(
            &mut self.pixels,
            self.width,
            self.height,
            batch,
            &mut self.state,
        );
    }

    /// Draw one batch with a compile-time blend function, as
    /// [`Offscreen::draw_batch_with_blend`](super::Offscreen::draw_batch_with_blend)
    /// describes, compositing in the format working space.
    /// Requires the `blend` feature.
    #[cfg(feature = "blend")]
    pub fn draw_batch_with_blend<B: crate::Blend>(&mut self, blend: &B, batch: &Batch) {
        P::draw_batch_with_blend(
            &mut self.pixels,
            self.width,
            self.height,
            blend,
            batch,
            &mut self.state,
        );
    }

    /// Draw one batch through an `AlphaMask`, as
    /// [`Offscreen::draw_batch_masked`](super::Offscreen::draw_batch_masked)
    /// describes, with the mask value scaling the fragment
    /// alpha in the format working space. Requires the `mask`
    /// feature.
    #[cfg(feature = "mask")]
    pub fn draw_batch_masked(&mut self, batch: &Batch, mask: AlphaMask<'_>) {
        P::draw_batch_masked(
            &mut self.pixels,
            self.width,
            self.height,
            batch,
            mask,
            &mut self.state,
        );
    }

    /// Create a surface that draws across `threads` raster
    /// strips, as
    /// [`Offscreen::with_threads`](super::Offscreen::with_threads)
    /// describes. Requires the `soft` and `std` features. A
    /// format whose state carries no rasterizer state stays
    /// single-threaded and reports one thread.
    #[cfg(all(feature = "soft", feature = "std"))]
    pub fn with_threads(width: u32, height: u32, threads: usize) -> DrawResult<Self> {
        let mut surface = Self::new(width, height)?;
        surface.set_threads(threads);
        Ok(surface)
    }

    /// Set how many row strips later draws split across,
    /// counting the calling thread, as
    /// [`Offscreen::set_threads`](super::Offscreen::set_threads)
    /// describes. Requires the `soft` and `std` features. A
    /// format whose state carries no rasterizer state stays
    /// single-threaded. Output pixels do not depend on the
    /// count, for every format.
    #[cfg(all(feature = "soft", feature = "std"))]
    pub fn set_threads(&mut self, threads: usize) {
        if let Some(soft) = self.state.soft_mut() {
            soft.set_threads(threads);
        }
    }

    /// Create a surface that draws across the strips of a
    /// caller-supplied executor, as
    /// [`Offscreen::with_executor`](super::Offscreen::with_executor)
    /// describes. Requires the `soft-executor` feature.
    #[cfg(feature = "soft-executor")]
    pub fn with_executor<E: crate::SoftExecutor + 'static>(
        width: u32,
        height: u32,
        executor: E,
    ) -> DrawResult<Self> {
        let mut surface = Self::new(width, height)?;
        surface.set_executor(executor);
        Ok(surface)
    }

    /// Split later draws across a caller-supplied executor
    /// instead of the `std` worker pool, as
    /// [`Offscreen::set_executor`](super::Offscreen::set_executor)
    /// describes. Requires the `soft-executor` feature. A
    /// format whose state carries no rasterizer state stays
    /// single-threaded and drops the executor.
    #[cfg(feature = "soft-executor")]
    pub fn set_executor<E: crate::SoftExecutor + 'static>(&mut self, executor: E) {
        if let Some(soft) = self.state.soft_mut() {
            soft.set_executor(executor);
        }
    }

    /// Strip count later draws split across, counting the
    /// calling thread. Always at least 1. Requires the
    /// `soft` feature with `std` or `soft-executor`.
    #[cfg(all(feature = "soft", any(feature = "std", feature = "soft-executor")))]
    pub fn threads(&self) -> usize {
        self.state.soft().map_or(1, |soft| soft.threads())
    }

    /// Copy an image into a CPU texture slot owned by this
    /// surface and return its handle for textured layers, as
    /// [`Offscreen::create_texture`](super::Offscreen::create_texture)
    /// describes. Requires the `soft` and `textures`
    /// features. A format whose state carries no rasterizer
    /// state has no texture store and returns
    /// [`Error::UnsupportedLayer`].
    #[cfg(all(feature = "soft", feature = "textures"))]
    pub fn create_texture(&mut self, image: &crate::Image) -> DrawResult<crate::Texture> {
        self.state
            .soft_mut()
            .ok_or(Error::UnsupportedLayer)?
            .create_texture(image)
    }

    /// Copy a vector font coverage atlas into a CPU texture
    /// slot owned by this surface, as
    /// [`Offscreen::create_font_texture`](super::Offscreen::create_font_texture)
    /// describes. Requires the `soft`, `textures` and
    /// `vector-font` features.
    #[cfg(all(
        feature = "soft",
        feature = "textures",
        feature = "vector-font",
        any(target_os = "linux", target_os = "windows")
    ))]
    pub fn create_font_texture(&mut self, font: &crate::VectorFont) -> DrawResult<crate::Texture> {
        self.state
            .soft_mut()
            .ok_or(Error::UnsupportedLayer)?
            .create_font_texture(font)
    }

    /// Refresh a CPU texture slot from its source image, as
    /// [`Offscreen::update_texture`](super::Offscreen::update_texture)
    /// describes. Requires the `soft` and `textures`
    /// features.
    #[cfg(all(feature = "soft", feature = "textures"))]
    pub fn update_texture(&mut self, texture: crate::Texture, image: &crate::Image) -> DrawResult {
        self.state
            .soft_mut()
            .ok_or(Error::UnsupportedLayer)?
            .update_texture(texture, image)
    }

    /// Free a CPU texture slot, as
    /// [`Offscreen::destroy_texture`](super::Offscreen::destroy_texture)
    /// describes. Requires the `soft` and `textures`
    /// features.
    #[cfg(all(feature = "soft", feature = "textures"))]
    pub fn destroy_texture(&mut self, texture: crate::Texture) -> DrawResult {
        self.state
            .soft_mut()
            .ok_or(Error::UnsupportedLayer)?
            .destroy_texture(texture)
    }

    /// Clear to the composition color, then draw each layer
    /// in array order, as
    /// [`Offscreen::draw_composition`](super::Offscreen::draw_composition)
    /// describes: flat and backdrop layers in pixel space,
    /// and, with the `soft` feature, world, view and indexed
    /// layers with perspective-correct color, affine NDC
    /// depth and a strict LESS depth test against a buffer
    /// cleared to 1, plus textured layers with the
    /// `textures` feature sampling slots from
    /// [`Surface::create_texture`]. Compositing runs in the
    /// format working space, so a linear format blends world
    /// and textured fragments in linear light and a wider
    /// format keeps its store precision through every layer.
    /// Validation, error and untouched-on-error rules match
    /// `Offscreen` under the same features; a format whose
    /// state carries no rasterizer state rejects nonempty
    /// world and textured layers as a target without `soft`
    /// does. The default [`Rgba8`] surface delegates to the
    /// same rasterizer as `Offscreen` and lands identical
    /// bytes. Strip threads split flat, backdrop, world and
    /// indexed layers over row strips with output identical
    /// to the single-thread path; textured layers draw on
    /// the calling thread, as they do on `Offscreen`.
    pub fn draw_composition<const N: usize>(&mut self, scene: &Composition<'_, N>) -> DrawResult {
        P::draw_composition(
            &mut self.pixels,
            self.width,
            self.height,
            scene,
            &mut self.state,
        )
    }

    /// Fill an axis-aligned integer rectangle with one
    /// opaque RGB color, with the clipping
    /// [`Offscreen::fill_rgb_rect`](super::Offscreen::fill_rgb_rect)
    /// describes. Covered pixels become the opaque color in
    /// the surface format exactly; the fill replaces the
    /// destination and allocates nothing.
    pub fn fill_rgb_rect(&mut self, x: i32, y: i32, width: u32, height: u32, rgb: [u8; 3]) {
        let x0 = i64::from(x).clamp(0, i64::from(self.width)) as u32;
        let y0 = i64::from(y).clamp(0, i64::from(self.height)) as u32;
        let x1 = (i64::from(x) + i64::from(width)).clamp(0, i64::from(self.width)) as u32;
        let y1 = (i64::from(y) + i64::from(height)).clamp(0, i64::from(self.height)) as u32;
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let stored = P::from_straight([rgb[0], rgb[1], rgb[2], 255]);
        let stride = self.width as usize;
        for row in y0..y1 {
            let start = row as usize * stride + x0 as usize;
            self.pixels[start..start + (x1 - x0) as usize].fill(stored);
        }
    }

    /// Convert the stored pixels to straight sRGB-encoded
    /// RGBA bytes in a caller supplied buffer, as
    /// [`Offscreen::write_straight`](super::Offscreen::write_straight)
    /// describes. The buffer length must equal width times
    /// height times four, or the call returns
    /// [`Error::InvalidSize`] and writes nothing. A linear
    /// format encodes its linear channels back to sRGB; an
    /// alpha-less format writes alpha 255. This allocates
    /// nothing.
    pub fn write_straight(&self, out: &mut [u8]) -> DrawResult {
        let expected = self
            .pixels
            .len()
            .checked_mul(4)
            .ok_or(Error::CapacityOverflow)?;
        if out.len() != expected {
            return Err(Error::InvalidSize);
        }
        for (dst, src) in out
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(self.pixels.iter())
        {
            *dst = P::write_straight_pixel(*src);
        }
        Ok(())
    }

    /// Replace the size and clear to the empty pixel,
    /// including at the same size, as
    /// [`Offscreen::resize`](super::Offscreen::resize)
    /// describes. Storage is reused when its capacity
    /// already fits; growth reserves fallibly before
    /// anything changes, so on failure the previous size
    /// and pixels stay in place. Texture slots and the
    /// strip pool persist; retained plans for the old size
    /// drop.
    pub fn resize(&mut self, width: u32, height: u32) -> DrawResult {
        if width == 0 || height == 0 {
            return Err(Error::InvalidSize);
        }
        let count = (width as usize)
            .checked_mul(height as usize)
            .ok_or(Error::CapacityOverflow)?;
        let bytes = count
            .checked_mul(size_of::<P>())
            .ok_or(Error::CapacityOverflow)?;
        if bytes > isize::MAX as usize {
            return Err(Error::CapacityOverflow);
        }
        if count > self.pixels.capacity() {
            let additional = count - self.pixels.len();
            crate::reserve_exact(&mut self.pixels, additional)?;
        }
        self.pixels.clear();
        self.pixels.resize(count, P::from_premultiplied([0.; 4]));
        self.width = width;
        self.height = height;
        #[cfg(feature = "soft")]
        if let Some(soft) = self.state.soft_mut() {
            let _ = core::mem::take(soft.cache.get_mut());
        }
        Ok(())
    }
}

/// How the generic scan composites one fragment: source-over
/// through [`Pixel::blend_over`], or a separable blend function
/// evaluated on straight working-space channels.
trait Composite {
    /// Source-over composites take the proven interior span
    /// path; a separable blend function reads the backdrop
    /// per pixel and stays on the exact scan.
    const SOURCE_OVER: bool;
    fn composite(&self, backdrop: [f32; 4], source: [f32; 4]) -> Option<[f32; 4]>;
}

struct SourceOver;

impl Composite for SourceOver {
    const SOURCE_OVER: bool = true;
    fn composite(&self, _backdrop: [f32; 4], _source: [f32; 4]) -> Option<[f32; 4]> {
        None
    }
}

#[cfg(feature = "blend")]
struct Blended<'a, B>(&'a B);

#[cfg(feature = "blend")]
impl<B: crate::Blend> Composite for Blended<'_, B> {
    const SOURCE_OVER: bool = false;
    fn composite(&self, backdrop: [f32; 4], source: [f32; 4]) -> Option<[f32; 4]> {
        Some(crate::composite(self.0, backdrop, source))
    }
}

/// Straight working-space channels of one stored pixel,
/// recovered without a storage roundtrip. An empty backdrop
/// has no straight color and reads as transparent black.
fn straight_of<P: Pixel>(pixel: P) -> [f32; 4] {
    let premult = pixel.to_premultiplied();
    let alpha = premult[3].clamp(0., 1.);
    if alpha.is_nan() || alpha <= 0. {
        return [0.; 4];
    }
    [
        (premult[0] / alpha).clamp(0., 1.),
        (premult[1] / alpha).clamp(0., 1.),
        (premult[2] / alpha).clamp(0., 1.),
        alpha,
    ]
}

/// Composite one straight working-space fragment over one
/// stored pixel. A transparent fragment writes nothing,
/// matching the byte blend path.
fn blend_fragment<P: Pixel, C: Composite>(
    pixel: &mut P,
    straight: [f32; 4],
    cover: f32,
    composite: &C,
) {
    match composite.composite(straight_of(*pixel), {
        let mut source = straight;
        source[3] *= cover;
        source
    }) {
        Some(premult) => {
            if straight[3] * cover > 0. {
                *pixel = P::from_premultiplied(premult);
            }
        }
        None => {
            let alpha = straight[3];
            pixel.blend_over(
                [
                    straight[0] * alpha,
                    straight[1] * alpha,
                    straight[2] * alpha,
                    alpha,
                ],
                cover,
            );
        }
    }
}

/// Scan options the caller picks once per batch. `interior`
/// allows the proven covered-span path, which needs coverage
/// one everywhere and no backdrop depth test; masked and
/// blended draws clear it. `ignore_z` flattens vertex Z for
/// backdrop layers, as the byte scan does.
#[derive(Clone, Copy)]
struct GenericOpts {
    ignore_z: bool,
    interior: bool,
}

impl GenericOpts {
    const FLAT: Self = Self {
        ignore_z: false,
        interior: true,
    };
    #[cfg(feature = "blend")]
    const PLAIN: Self = Self {
        ignore_z: false,
        interior: false,
    };
    const BACKDROP: Self = Self {
        ignore_z: true,
        interior: true,
    };
}

/// The generic scan. Coverage, Z clipping and interpolation
/// reuse the nodes, edge weights and top-left rule of the
/// unmasked scan, so a generic format covers exactly the
/// pixels the byte rasterizer covers; only the per-pixel
/// conversion and store differ. The bounding box clamps to
/// the surface and to `bounds`, the mask overlap or strip
/// rows when masked or dispatched. `pixels` holds rows from
/// `y_offset` to the strip bottom, and `depth`, when given,
/// holds the same rows for the backdrop far-plane test.
/// Nothing allocates.
#[allow(clippy::too_many_arguments)]
fn draw_generic<P: Pixel, C: Composite>(
    pixels: &mut [P],
    width: u32,
    height: u32,
    bounds: [u32; 4],
    y_offset: u32,
    batch: &Batch,
    composite: &C,
    coverage: impl Fn(u32, u32) -> f32,
    opts: GenericOpts,
    mut depth: Option<&mut [f32]>,
) {
    for tri in batch.vertices().as_chunks::<3>().0 {
        draw_triangle_generic(
            pixels,
            width,
            height,
            bounds,
            y_offset,
            tri,
            composite,
            &coverage,
            opts,
            depth.as_deref_mut(),
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_triangle_generic<P: Pixel, C: Composite>(
    pixels: &mut [P],
    width: u32,
    height: u32,
    bounds: [u32; 4],
    y_offset: u32,
    tri: &[Vertex; 3],
    composite: &C,
    coverage: &impl Fn(u32, u32) -> f32,
    opts: GenericOpts,
    depth: Option<&mut [f32]>,
) {
    // Backdrop triangles flatten Z up front, reusing the
    // whole clip and coverage path; a non-finite Z stays
    // non-finite and draws nothing, as through the GPU
    // matrix multiply.
    let flattened;
    let tri = if opts.ignore_z {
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
    // The finiteness and Z-range culls match the byte scan;
    // only the rasterizer differs.
    let (p0, p1, p2) = (tri[0].position, tri[1].position, tri[2].position);
    if !(p0.iter().chain(&p1).chain(&p2).all(|c| c.is_finite())) {
        return;
    }
    let min_z = p0[2].min(p1[2]).min(p2[2]);
    let max_z = p0[2].max(p1[2]).max(p2[2]);
    if max_z < -1. || min_z > 1. {
        return;
    }
    let nodes = core::array::from_fn(|i| Node::from_vertex(&tri[i]));
    let below = min_z < -1.;
    let above = max_z > 1.;
    if !below && !above {
        rasterize_generic(
            pixels, width, height, bounds, y_offset, &nodes, composite, coverage, opts, depth,
        );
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
    let mut depth = depth;
    for i in 1..polygon.len().saturating_sub(1) {
        rasterize_generic(
            pixels,
            width,
            height,
            bounds,
            y_offset,
            &[polygon[0], polygon[i], polygon[i + 1]],
            composite,
            coverage,
            opts,
            depth.as_deref_mut(),
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn rasterize_generic<P: Pixel, C: Composite>(
    pixels: &mut [P],
    width: u32,
    height: u32,
    bounds: [u32; 4],
    y_offset: u32,
    tri: &[Node; 3],
    composite: &C,
    coverage: &impl Fn(u32, u32) -> f32,
    opts: GenericOpts,
    depth: Option<&mut [f32]>,
) {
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
    let x_start = clamp_floor_u32(v0.x.min(v1.x).min(v2.x), width).max(bounds[0]);
    let x_end = clamp_ceil_u32(v0.x.max(v1.x).max(v2.x), width).min(bounds[2]);
    let y_start = clamp_floor_u32(v0.y.min(v1.y).min(v2.y), height).max(bounds[1]);
    let y_end = clamp_ceil_u32(v0.y.max(v1.y).max(v2.y), height).min(bounds[3]);
    if x_start >= x_end || y_start >= y_end {
        return;
    }
    let top_left = [
        is_top_left(*v1, *v2),
        is_top_left(*v2, *v0),
        is_top_left(*v0, *v1),
    ];
    // A uniform triangle converts its one straight color
    // once; interior spans then blend a constant source.
    let uniform = (v0.color == v1.color && v1.color == v2.color).then(|| {
        let straight = P::from_encoded_straight(v0.color);
        let alpha = straight[3];
        [
            straight[0] * alpha,
            straight[1] * alpha,
            straight[2] * alpha,
            alpha,
        ]
    });
    let interior = opts.interior && C::SOURCE_OVER && depth.is_none();
    for y in y_start..y_end {
        let py = f64::from(y) + 0.5;
        let row = (y - y_offset) as usize * width as usize;
        if interior
            && let Some((lo, hi)) = covered_span(v0, v1, v2, &top_left, py, x_start, x_end)
            && hi - lo >= 8
        {
            match uniform {
                Some(src) => {
                    P::blend_span(&mut pixels[row + lo as usize..row + hi as usize], src);
                }
                None => {
                    // Gradient interior: coverage is proven,
                    // so only the source steps across the
                    // span, resyncing from direct weights
                    // every 128 pixels to bound drift far
                    // under one store step.
                    let step = src_step_x([v0, v1, v2], area);
                    let mut src = [0.; 4];
                    for (i, x) in (lo..hi).enumerate() {
                        if i % 128 == 0 {
                            let weights =
                                covered_weights(v0, v1, v2, &top_left, f64::from(x) + 0.5, py)
                                    .unwrap_or([0.; 3]);
                            src = src_from_weights(weights, area, [v0, v1, v2]);
                        }
                        let straight = P::from_encoded_straight(src.map(|channel| channel as f32));
                        blend_fragment(&mut pixels[row + x as usize], straight, 1., composite);
                        for channel in 0..4 {
                            src[channel] += step[channel];
                        }
                    }
                }
            }
            continue;
        }
        for x in x_start..x_end {
            if let Some(depth) = &depth
                && depth[row + x as usize] <= BACKDROP_DEPTH
            {
                continue;
            }
            let Some(weights) = covered_weights(v0, v1, v2, &top_left, f64::from(x) + 0.5, py)
            else {
                continue;
            };
            let cover = coverage(x, y);
            if cover.is_nan() || cover <= 0. {
                continue;
            }
            let straight = match uniform {
                Some(src) if C::SOURCE_OVER => {
                    // Recover the straight color the uniform
                    // premultiplied source came from only on
                    // the blended path, which reads straight
                    // channels; source-over blends the
                    // premultiplied source directly below.
                    let _ = src;
                    P::from_encoded_straight(v0.color)
                }
                _ => {
                    let src = src_from_weights(weights, area, [v0, v1, v2]);
                    P::from_encoded_straight(src.map(|channel| channel as f32))
                }
            };
            let Some(pixel) = pixels.get_mut(row + x as usize) else {
                continue;
            };
            blend_fragment(pixel, straight, cover, composite);
        }
    }
}

/// Per-pixel x step of the interpolated straight source.
/// Edge weights step by the negated edge dy, so the source
/// step is the same barycentric sum the direct evaluation
/// divides by area.
fn src_step_x(nodes: [&Node; 3], area: f64) -> [f64; 4] {
    let dw = [
        -(nodes[2].y - nodes[1].y),
        -(nodes[0].y - nodes[2].y),
        -(nodes[1].y - nodes[0].y),
    ];
    let mut step = [0.; 4];
    for (weight, node) in dw.iter().zip(nodes) {
        for (channel, value) in step.iter_mut().zip(node.color) {
            *channel += weight / area * f64::from(value);
        }
    }
    step
}

/// Covered pixel interval of one row, or `None` when the
/// row keeps the per-pixel scan. Each edge weight is linear
/// in x, so the covered set is one interval; division
/// estimates it and exact covered-weight probes adjust the
/// ends, which proves every pixel inside covered. A walk
/// past the cap means the estimate was too poor to trust
/// the shortcut and the row scans exactly instead.
fn covered_span(
    v0: &Node,
    v1: &Node,
    v2: &Node,
    top_left: &[bool; 3],
    py: f64,
    x_start: u32,
    x_end: u32,
) -> Option<(u32, u32)> {
    let nodes = [v0, v1, v2];
    let dw = [-(v2.y - v1.y), -(v0.y - v2.y), -(v1.y - v0.y)];
    let mut lo = f64::from(x_start);
    let mut hi = f64::from(x_end);
    for i in 0..3 {
        let (a, b) = (nodes[(i + 1) % 3], nodes[(i + 2) % 3]);
        let w = edge(*a, *b, f64::from(x_start) + 0.5, py);
        if dw[i] > 0. {
            // Covered once w + dw * (x - x_start) passes 0.
            lo = lo.max(f64::from(x_start) - w / dw[i]);
        } else if dw[i] < 0. {
            hi = hi.min(f64::from(x_start) - w / dw[i]);
        } else if !(w > 0. || (w == 0. && top_left[i])) {
            return Some((x_start, x_start));
        }
    }
    if !(lo.is_finite() && hi.is_finite()) {
        return None;
    }
    let mut lo = ((-(-lo).ceil()) as i64).clamp(i64::from(x_start), i64::from(x_end)) as u32;
    let mut hi = (hi.ceil() as i64).clamp(i64::from(x_start), i64::from(x_end)) as u32;
    if lo > hi {
        lo = hi;
    }
    let covered = |x: u32| covered_weights(v0, v1, v2, top_left, f64::from(x) + 0.5, py).is_some();
    let mut walk = 0;
    while lo < hi && !covered(lo) {
        lo += 1;
        walk += 1;
        if walk > 64 {
            return None;
        }
    }
    while hi > lo && !covered(hi - 1) {
        hi -= 1;
        walk += 1;
        if walk > 64 {
            return None;
        }
    }
    while lo > x_start && covered(lo - 1) {
        lo -= 1;
        walk += 1;
        if walk > 64 {
            return None;
        }
    }
    while hi < x_end && covered(hi) {
        hi += 1;
        walk += 1;
        if walk > 64 {
            return None;
        }
    }
    Some((lo, hi))
}

/// Run `draw` on the borrowed byte surface over `pixels`,
/// which the caller guarantees is one of the four
/// `repr(transparent)` byte pixel types below in `format`
/// layout, packed at `width` by `height`. A slice that does
/// not cover the surface draws nothing, matching the
/// validation [`SurfaceMut`] construction already performs;
/// [`Surface`] always hands over an exact slice.
fn with_byte_surface<T: Copy>(
    pixels: &mut [T],
    width: u32,
    height: u32,
    format: PixelFormat,
    state: &mut ByteState,
    draw: impl FnOnce(&mut SurfaceMut<'_>) -> DrawResult,
) -> DrawResult {
    #[cfg(not(feature = "soft"))]
    let _ = state;
    assert!(size_of::<T>() == 4 && align_of::<T>() == 1);
    let len = pixels.len().checked_mul(4).ok_or(Error::CapacityOverflow)?;
    let stride = (width as usize)
        .checked_mul(4)
        .ok_or(Error::CapacityOverflow)?;
    // SAFETY: Every caller passes one of the byte pixel types
    // below, each a `repr(transparent)` wrapper over `[u8; 4]`,
    // and the assertion above pins the size and alignment the
    // reinterpretation relies on. Every bit pattern of the
    // wrapper is a valid byte pattern and the reverse, the
    // checked length covers exactly the slice storage, and the
    // byte slice borrows the pixel slice mutably for the call.
    let bytes = unsafe { core::slice::from_raw_parts_mut(pixels.as_mut_ptr().cast::<u8>(), len) };
    #[cfg(feature = "soft")]
    let surface =
        SurfaceMut::new_with_state_and_format(state, bytes, width, height, stride, format);
    #[cfg(not(feature = "soft"))]
    let surface = SurfaceMut::new_with_format(bytes, width, height, stride, format);
    let mut surface = surface?;
    draw(&mut surface)
}

macro_rules! byte_pixel {
    ($name:ident, $format:expr, $doc:literal) => {
        #[doc = $doc]
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
        #[repr(transparent)]
        pub struct $name(pub [u8; 4]);

        impl Pixel for $name {
            const CHANNELS: usize = 4;
            #[cfg(feature = "soft")]
            type State = SoftState;
            #[cfg(not(feature = "soft"))]
            type State = ();

            fn from_premultiplied(premult: [f32; 4]) -> Self {
                Self($format.store_premultiplied_float(premult))
            }

            fn to_premultiplied(self) -> [f32; 4] {
                if $format.premultiplied() {
                    $format
                        .load_premultiplied(self.0)
                        .map(|channel| f32::from(channel) / 255.)
                } else {
                    // Straight storage keeps color precision the
                    // premultiplied byte load would round away at
                    // low alpha, so normalize first and scale in
                    // float, mirroring the float store.
                    let straight = $format.load_straight(self.0);
                    let alpha = f32::from(straight[3]) / 255.;
                    [
                        f32::from(straight[0]) / 255. * alpha,
                        f32::from(straight[1]) / 255. * alpha,
                        f32::from(straight[2]) / 255. * alpha,
                        alpha,
                    ]
                }
            }

            fn from_straight(color: Color) -> Self {
                Self($format.store_straight(color))
            }

            fn write_straight_pixel(pixel: Self) -> Color {
                $format.load_straight(pixel.0)
            }

            fn clear(
                pixels: &mut [Self],
                width: u32,
                height: u32,
                color: Color,
                state: &mut Self::State,
            ) {
                let _ = with_byte_surface(pixels, width, height, $format, state, |surface| {
                    surface.clear(color);
                    Ok(())
                });
            }

            fn draw_batch(
                pixels: &mut [Self],
                width: u32,
                height: u32,
                batch: &Batch,
                state: &mut Self::State,
            ) {
                let _ = with_byte_surface(pixels, width, height, $format, state, |surface| {
                    surface.draw_batch(batch);
                    Ok(())
                });
            }

            fn draw_composition<const N: usize>(
                pixels: &mut [Self],
                width: u32,
                height: u32,
                scene: &Composition<'_, N>,
                state: &mut Self::State,
            ) -> DrawResult {
                with_byte_surface(pixels, width, height, $format, state, |surface| {
                    surface.draw_composition(scene)
                })
            }

            #[cfg(feature = "blend")]
            fn draw_batch_with_blend<B: crate::Blend>(
                pixels: &mut [Self],
                width: u32,
                height: u32,
                blend: &B,
                batch: &Batch,
                state: &mut Self::State,
            ) {
                let _ = with_byte_surface(pixels, width, height, $format, state, |surface| {
                    surface.draw_batch_with_blend(blend, batch);
                    Ok(())
                });
            }

            #[cfg(feature = "mask")]
            fn draw_batch_masked(
                pixels: &mut [Self],
                width: u32,
                height: u32,
                batch: &Batch,
                mask: AlphaMask<'_>,
                state: &mut Self::State,
            ) {
                let _ = with_byte_surface(pixels, width, height, $format, state, |surface| {
                    surface.draw_batch_masked(batch, mask);
                    Ok(())
                });
            }
        }
    };
}

byte_pixel!(
    Rgba8,
    PixelFormat::Rgba8Premultiplied,
    "Red, green, blue, alpha bytes with color channels already \
     scaled by alpha, in sRGB-encoded space. The historic \
     Risco storage layout and the default [`Surface`] format: \
     draws delegate to the same rasterizer `Offscreen` uses, \
     soft SIMD kernels and retained plans included, and land \
     identical bytes."
);
byte_pixel!(
    Bgra8,
    PixelFormat::Bgra8Premultiplied,
    "Blue, green, red, alpha bytes, premultiplied, in \
     sRGB-encoded space: the native little-endian layout of \
     Windows DIB sections and the Wayland `argb8888` format. \
     Draws delegate to the byte rasterizer in this layout, \
     which converts at the store on the scalar path."
);
byte_pixel!(
    Rgba8Straight,
    PixelFormat::Rgba8Straight,
    "Red, green, blue, alpha bytes with color channels not \
     scaled by alpha, in sRGB-encoded space. Blending reads \
     the straight destination, composites in premultiplied \
     space and stores the straight result, so a transparent \
     source leaves the stored bytes unchanged and an opaque \
     source lands exactly."
);
byte_pixel!(
    Bgra8Straight,
    PixelFormat::Bgra8Straight,
    "Blue, green, red, alpha bytes, straight alpha, in \
     sRGB-encoded space. The straight counterpart of \
     [`Bgra8`], with the same transparent-source and \
     opaque-source guarantees as [`Rgba8Straight`]."
);

/// Red, green, blue, alpha `u16` channels with color already
/// scaled by alpha, in sRGB-encoded space. The wider store
/// keeps translucent layering and gradients at 16-bit steps
/// where the byte formats round to 256 levels; blending runs
/// in the same encoded space, through the generic scan,
/// and rounds once at the store. Vertex and clear colors stay
/// straight encoded bytes, so an opaque color lands at its
/// exact `channel * 257` value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct Rgba16(pub [u16; 4]);

impl Pixel for Rgba16 {
    const CHANNELS: usize = 4;
    type State = ByteState;

    #[cfg(feature = "soft")]
    fn blend_span(pixels: &mut [Self], src_premult: [f32; 4]) {
        blend_span_rgba16(pixels, src_premult);
    }

    fn from_premultiplied(premult: [f32; 4]) -> Self {
        Self(premult.map(|channel| {
            if channel.is_nan() {
                0
            } else {
                (channel.clamp(0., 1.) * 65535. + 0.5) as u16
            }
        }))
    }

    fn to_premultiplied(self) -> [f32; 4] {
        self.0.map(|channel| f32::from(channel) / 65535.)
    }
}

/// Red, green, blue, alpha `f32` channels with color already
/// scaled by alpha, in linear light. Encoded vertex and clear
/// colors decode through the sRGB transfer function before
/// they premultiply, so blending, coverage and the separable
/// blend modes all evaluate in linear space: a half blend of
/// black and white stores 0.5, where the encoded formats store
/// the byte for about 0.502 and a linear result encoded back
/// would read about 188. This is the linear stage the byte
/// formats deliberately do not provide; the Vulkan swapchain keeps its encoded
/// contract. Draws run through the generic scan and
/// store without rounding.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(transparent)]
pub struct Rgba32F(pub [f32; 4]);

impl Pixel for Rgba32F {
    const CHANNELS: usize = 4;
    type State = ByteState;

    #[cfg(feature = "soft")]
    fn blend_span(pixels: &mut [Self], src_premult: [f32; 4]) {
        blend_span_rgba32f(pixels, src_premult);
    }

    fn write_straight_pixel(pixel: Self) -> Color {
        let straight = straight_of(pixel);
        if straight[3] <= 0. {
            return [0; 4];
        }
        [
            encode_byte(linear_to_srgb(straight[0])),
            encode_byte(linear_to_srgb(straight[1])),
            encode_byte(linear_to_srgb(straight[2])),
            encode_byte(straight[3]),
        ]
    }

    fn from_premultiplied(premult: [f32; 4]) -> Self {
        Self(premult.map(|channel| {
            if channel.is_nan() {
                0.
            } else {
                channel.clamp(0., 1.)
            }
        }))
    }

    fn to_premultiplied(self) -> [f32; 4] {
        self.0
    }

    fn from_encoded_straight(straight: [f32; 4]) -> [f32; 4] {
        [
            srgb_to_linear(straight[0]),
            srgb_to_linear(straight[1]),
            srgb_to_linear(straight[2]),
            straight[3],
        ]
    }
}

/// One sRGB-encoded channel in `[0, 1]` decoded to linear
/// light. The power segment evaluates `t^2.4` as `t^2` times
/// the fifth root of `t^2`, by Newton iteration from a bit
/// approximation, so the decode needs no `powf` and matches
/// between `std` and `no_std` builds. The tests pin it against
/// the `f64` power within `2e-6` over the whole range, far
/// under one `f32` store step at these magnitudes.
fn srgb_to_linear(channel: f32) -> f32 {
    let channel = channel.clamp(0., 1.);
    if channel <= 0.04045 {
        return channel / 12.92;
    }
    let t = (channel + 0.055) / 1.055;
    let squared = t * t;
    // Fifth root of `squared`: dividing the biased exponent by
    // five in bit space lands within a few percent, and three
    // Newton steps `y = (4y + x / y^4) / 5` converge to f32
    // precision from there over the whole segment.
    let bits = squared.to_bits() as i32;
    let guess = f32::from_bits(((bits - (127 << 23)) / 5 + (127 << 23)) as u32);
    let mut root = guess;
    for _ in 0..3 {
        let fourth = root * root * root * root;
        root = (4. * root + squared / fourth) / 5.;
    }
    squared * root
}

/// One linear-light channel in `[0, 1]` encoded to sRGB,
/// the inverse of [`srgb_to_linear`]. The power segment
/// evaluates `c^(1/2.4)` as the twelfth root of `c^5`, by
/// Newton iteration from a bit approximation, matching the
/// decode construction. The tests pin the byte roundtrip
/// over the whole range.
fn linear_to_srgb(channel: f32) -> f32 {
    let channel = channel.clamp(0., 1.);
    if channel <= 0.0031308 {
        return channel * 12.92;
    }
    let fifth = channel * channel * channel * channel * channel;
    let bits = fifth.to_bits() as i32;
    let guess = f32::from_bits(((bits - (127 << 23)) / 12 + (127 << 23)) as u32);
    let mut root = guess;
    for _ in 0..4 {
        let eleventh = root * root * root * root * root * root * root * root * root * root * root;
        root = (11. * root + fifth / eleventh) / 12.;
    }
    1.055 * root - 0.055
}

/// One straight channel rounded to its encoded byte. Alpha
/// passes through the same rounding; color channels encode
/// from linear light first at the call site.
fn encode_byte(channel: f32) -> u8 {
    if channel.is_nan() {
        0
    } else {
        (channel.clamp(0., 1.) * 255. + 0.5) as u8
    }
}

/// Source-over one constant premultiplied source over a span
/// of [`Rgba16`] pixels, four pixels per portable SIMD
/// block. The arithmetic mirrors [`Pixel::blend_over`] lane
/// for lane: destination channels widen by the same division
/// the scalar load applies, the blend adds the same products
/// in the same order, and the store clamps, rounds and
/// truncates the same way, with NaN selecting zero as the
/// scalar store does. Output therefore never depends on
/// span length. The tail blends scalar.
#[cfg(feature = "soft")]
fn blend_span_rgba16(pixels: &mut [Rgba16], src: [f32; 4]) {
    use core::simd::prelude::*;
    let alpha = src[3].clamp(0., 1.);
    if alpha.is_nan() || alpha <= 0. {
        return;
    }
    let rest = Simd::splat(1. - alpha);
    let base = Simd::from_array([
        src[0], src[1], src[2], alpha, src[0], src[1], src[2], alpha, src[0], src[1], src[2],
        alpha, src[0], src[1], src[2], alpha,
    ]);
    let (chunks, remainder) = pixels.as_chunks_mut::<4>();
    for chunk in chunks {
        let dst: Simd<f32, 16> = Simd::from_array([
            chunk[0].0[0],
            chunk[0].0[1],
            chunk[0].0[2],
            chunk[0].0[3],
            chunk[1].0[0],
            chunk[1].0[1],
            chunk[1].0[2],
            chunk[1].0[3],
            chunk[2].0[0],
            chunk[2].0[1],
            chunk[2].0[2],
            chunk[2].0[3],
            chunk[3].0[0],
            chunk[3].0[1],
            chunk[3].0[2],
            chunk[3].0[3],
        ])
        .cast();
        let out = base + dst / Simd::splat(65535.) * rest;
        let clamped = out.simd_max(Simd::splat(0.)).simd_min(Simd::splat(1.));
        let stored = out.simd_ne(out).select(
            Simd::splat(0.),
            clamped * Simd::splat(65535.) + Simd::splat(0.5),
        );
        let lanes: [u16; 16] = stored.cast::<u16>().to_array();
        for (pixel, values) in chunk.iter_mut().zip(lanes.as_chunks::<4>().0) {
            pixel.0 = *values;
        }
    }
    for pixel in remainder {
        pixel.blend_over(src, 1.);
    }
}

/// Source-over one constant premultiplied source over a span
/// of [`Rgba32F`] pixels, four pixels per portable SIMD
/// block, with the same lane-for-lane mirror of
/// [`Pixel::blend_over`] as [`blend_span_rgba16`]: the
/// destination alpha lane clamps before the blend, color
/// lanes read raw, and the store clamps with NaN selecting
/// zero. The tail blends scalar.
#[cfg(feature = "soft")]
fn blend_span_rgba32f(pixels: &mut [Rgba32F], src: [f32; 4]) {
    use core::simd::prelude::*;
    let alpha = src[3].clamp(0., 1.);
    if alpha.is_nan() || alpha <= 0. {
        return;
    }
    let rest = Simd::splat(1. - alpha);
    let base = Simd::from_array([
        src[0], src[1], src[2], alpha, src[0], src[1], src[2], alpha, src[0], src[1], src[2],
        alpha, src[0], src[1], src[2], alpha,
    ]);
    // Alpha lanes clamp, color lanes pass through: the mask
    // picks the clamped value only where the scalar blend
    // clamps.
    let alpha_lane = Mask::from_array([
        false, false, false, true, false, false, false, true, false, false, false, true, false,
        false, false, true,
    ]);
    let (chunks, remainder) = pixels.as_chunks_mut::<4>();
    for chunk in chunks {
        let dst = Simd::from_array([
            chunk[0].0[0],
            chunk[0].0[1],
            chunk[0].0[2],
            chunk[0].0[3],
            chunk[1].0[0],
            chunk[1].0[1],
            chunk[1].0[2],
            chunk[1].0[3],
            chunk[2].0[0],
            chunk[2].0[1],
            chunk[2].0[2],
            chunk[2].0[3],
            chunk[3].0[0],
            chunk[3].0[1],
            chunk[3].0[2],
            chunk[3].0[3],
        ]);
        // A NaN destination alpha stores zero through the
        // scalar blend; keep it NaN here whatever the clamp
        // lanes did with it, so the store select below lands
        // the same zero.
        let nan_alpha = dst.simd_ne(dst) & alpha_lane;
        let clamped_dst = dst.simd_max(Simd::splat(0.)).simd_min(Simd::splat(1.));
        let dst = alpha_lane.select(clamped_dst, dst);
        let out = nan_alpha.select(Simd::splat(f32::NAN), base + dst * rest);
        let clamped = out.simd_max(Simd::splat(0.)).simd_min(Simd::splat(1.));
        let stored = out.simd_ne(out).select(Simd::splat(0.), clamped);
        let lanes = stored.to_array();
        for (pixel, values) in chunk.iter_mut().zip(lanes.as_chunks::<4>().0) {
            pixel.0 = *values;
        }
    }
    for pixel in remainder {
        pixel.blend_over(src, 1.);
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Offscreen, PixelFormat};
    use super::*;
    #[cfg(feature = "paint")]
    use crate::DrawResult;
    #[cfg(any(feature = "mask", feature = "paint"))]
    use crate::Rect;
    use crate::{Color, Error, TestRng};

    const BLACK: Color = [0, 0, 0, 255];
    const WHITE: Color = [255, 255, 255, 255];

    fn scene() -> Batch {
        let mut batch = Batch::default();
        batch.rect(0., 0., 16., 12., [200, 30, 60, 255]).unwrap();
        batch.rect(2., 2., 8., 8., [10, 220, 90, 128]).unwrap();
        batch
            .canvas()
            .triangle(
                [
                    crate::Point { x: 1., y: 11. },
                    crate::Point { x: 15., y: 3. },
                    crate::Point { x: 7., y: 0. },
                ],
                [40, 80, 240, 170],
            )
            .unwrap();
        // A gradient quad and a Z-clipped triangle, so the
        // generic scan proves interpolation and clipping, not
        // only uniform fills.
        batch
            .triangles(&[
                [
                    Vertex::new([0., 12., 0.], [255, 0, 0, 200]),
                    Vertex::new([16., 12., 0.], [0, 255, 0, 200]),
                    Vertex::new([16., 16., 0.], [0, 0, 255, 200]),
                ],
                [
                    Vertex::new([0., 12., 0.], [255, 0, 0, 200]),
                    Vertex::new([16., 16., 0.], [0, 0, 255, 200]),
                    Vertex::new([0., 16., 0.], [255, 255, 0, 200]),
                ],
                [
                    Vertex::new([4., 4., -2.], [255, 255, 255, 128]),
                    Vertex::new([12., 4., 0.], [255, 255, 255, 128]),
                    Vertex::new([8., 12., 0.], [0, 0, 0, 128]),
                ],
            ])
            .unwrap();
        batch
    }

    fn flattened<P: Pixel + Into<[u8; 4]>>(surface: &Surface<P>) -> Vec<u8> {
        surface
            .pixels()
            .iter()
            .flat_map(|pixel| (*pixel).into())
            .collect()
    }

    #[test]
    fn default_surface_matches_offscreen_byte_for_byte() {
        let batch = scene();
        let mut offscreen = Offscreen::new(16, 16).unwrap();
        // The annotation names no format: the default type
        // parameter is Rgba8.
        let mut surface: Surface = Surface::new(16, 16).unwrap();
        for _ in 0..3 {
            offscreen.clear([9, 16, 33, 255]);
            surface.clear([9, 16, 33, 255]);
            offscreen.draw_batch(&batch);
            surface.draw_batch(&batch);
            assert_eq!(flattened(&surface), offscreen.pixels());
        }
        // Translucent clear and a second draw over the result,
        // so premultiplied layering matches too.
        offscreen.clear([200, 100, 50, 128]);
        surface.clear([200, 100, 50, 128]);
        offscreen.draw_batch(&batch);
        surface.draw_batch(&batch);
        assert_eq!(flattened(&surface), offscreen.pixels());
        assert_eq!(surface.pixel(0, 0).map(|p| p.0), offscreen.pixel(0, 0));
        assert_eq!(surface.pixel(16, 0), None);
    }

    #[test]
    fn byte_formats_match_their_pixel_format_targets() {
        fn check<P: Pixel + Into<[u8; 4]>>(format: PixelFormat) {
            let batch = scene();
            let mut offscreen = Offscreen::new_with_format(16, 16, format).unwrap();
            let mut surface = Surface::<P>::new(16, 16).unwrap();
            offscreen.clear([200, 100, 50, 128]);
            surface.clear([200, 100, 50, 128]);
            offscreen.draw_batch(&batch);
            surface.draw_batch(&batch);
            assert_eq!(flattened(&surface), offscreen.pixels(), "{format:?}");
        }
        check::<Rgba8>(PixelFormat::Rgba8Premultiplied);
        check::<Bgra8>(PixelFormat::Bgra8Premultiplied);
        check::<Rgba8Straight>(PixelFormat::Rgba8Straight);
        check::<Bgra8Straight>(PixelFormat::Bgra8Straight);
    }

    #[test]
    fn straight_byte_pixels_keep_color_precision_at_low_alpha() {
        // Alpha 1/255 with mid red: the premultiplied byte load
        // rounds the color to a full step and reads back as
        // opaque-strength red. The float load must round-trip.
        let pixel = Rgba8Straight([128, 64, 32, 1]);
        let premult = pixel.to_premultiplied();
        assert!(
            (premult[0] - 128. / 255. / 255.).abs() < 1e-9,
            "{premult:?}"
        );
        assert_eq!(Rgba8Straight::from_premultiplied(premult), pixel);
        let swapped = Bgra8Straight([32, 64, 128, 1]);
        assert_eq!(
            Bgra8Straight::from_premultiplied(swapped.to_premultiplied()),
            swapped
        );
        // Blending black at alpha 1/255 over it halves the red
        // instead of snapping it to a premultiplied step.
        let mut blended = pixel;
        blended.blend_over([0., 0., 0., 1. / 255.], 1.);
        assert_eq!(blended.0[0], 64, "{blended:?}");
        assert_eq!(blended.0[3], 2, "{blended:?}");
    }

    impl From<Rgba8> for [u8; 4] {
        fn from(pixel: Rgba8) -> Self {
            pixel.0
        }
    }
    impl From<Bgra8> for [u8; 4] {
        fn from(pixel: Bgra8) -> Self {
            pixel.0
        }
    }
    impl From<Rgba8Straight> for [u8; 4] {
        fn from(pixel: Rgba8Straight) -> Self {
            pixel.0
        }
    }
    impl From<Bgra8Straight> for [u8; 4] {
        fn from(pixel: Bgra8Straight) -> Self {
            pixel.0
        }
    }

    /// A consumer byte pixel that overrides nothing: the
    /// generic scan and the default source-over, with no
    /// delegated kernel and no state.
    #[derive(Clone, Copy, Default, PartialEq, Debug)]
    struct Generic8([u8; 4]);

    impl Pixel for Generic8 {
        const CHANNELS: usize = 4;
        type State = ();

        fn from_premultiplied(premult: [f32; 4]) -> Self {
            Self(Rgba8::from_premultiplied(premult).0)
        }

        fn to_premultiplied(self) -> [f32; 4] {
            Rgba8(self.0).to_premultiplied()
        }
    }

    #[test]
    fn generic_scan_covers_the_same_pixels_within_one_step() {
        let batch = scene();
        let mut offscreen = Offscreen::new(16, 16).unwrap();
        let mut surface = Surface::<Generic8>::new(16, 16).unwrap();
        offscreen.clear([9, 16, 33, 255]);
        surface.clear([9, 16, 33, 255]);
        offscreen.draw_batch(&batch);
        surface.draw_batch(&batch);
        for (generic, byte) in surface
            .pixels()
            .iter()
            .zip(offscreen.pixels().as_chunks::<4>().0)
        {
            for channel in 0..4 {
                assert!(
                    generic.0[channel].abs_diff(byte[channel]) <= 1,
                    "generic {generic:?} byte {byte:?}"
                );
            }
        }
    }

    #[test]
    fn rgba16_keeps_sixteen_bit_steps() {
        let mut surface = Surface::<Rgba16>::new(4, 1).unwrap();
        surface.clear([128, 64, 255, 255]);
        // Opaque bytes land at channel * 257 exactly.
        assert_eq!(
            surface.pixel(0, 0),
            Some(Rgba16([128 * 257, 64 * 257, 65535, 65535]))
        );
        surface.clear(BLACK);
        let mut batch = Batch::default();
        batch.rect(0., 0., 4., 1., [255, 255, 255, 128]).unwrap();
        surface.draw_batch(&batch);
        surface.draw_batch(&batch);
        // Two half-alpha white layers over black store
        // 1 - (127/255)^2 at 16-bit resolution, a value no
        // scaled byte reaches: the byte path stores 192.
        let expected = ((1. - (127. / 255.) * (127. / 255.)) * 65535. + 0.5) as u16;
        assert_eq!(
            surface.pixel(0, 0),
            Some(Rgba16([expected, expected, expected, 65535]))
        );
        assert!(expected.abs_diff(192 * 257) > 10);
        // A transparent source leaves the destination untouched.
        let before = surface.pixels().to_vec();
        let mut batch = Batch::default();
        batch.rect(0., 0., 4., 1., [255, 0, 0, 0]).unwrap();
        surface.draw_batch(&batch);
        assert_eq!(surface.pixels(), before);
    }

    #[test]
    fn rgba32f_blends_in_linear_light() {
        let mut surface = Surface::<Rgba32F>::new(2, 1).unwrap();
        surface.clear([128, 128, 128, 255]);
        let gray = surface.pixel(0, 0).unwrap().0;
        // Encoded 128/255 decodes to about 0.2158 linear; the
        // encoded formats would store about 0.502 here.
        assert!((gray[0] - 0.21586).abs() < 1e-4, "{gray:?}");
        assert_eq!(gray[3], 1.);
        surface.clear(BLACK);
        let mut batch = Batch::default();
        batch.rect(0., 0., 2., 1., [255, 255, 255, 128]).unwrap();
        surface.draw_batch(&batch);
        let half = surface.pixel(0, 0).unwrap().0;
        assert!((half[0] - 128. / 255.).abs() < 1e-6, "{half:?}");
        // Translucent encoded red over opaque encoded blue:
        // each channel decodes before it blends.
        surface.clear([0, 0, 255, 255]);
        let mut batch = Batch::default();
        batch.rect(0., 0., 2., 1., [255, 0, 0, 128]).unwrap();
        surface.draw_batch(&batch);
        let mixed = surface.pixel(0, 0).unwrap().0;
        assert!((mixed[0] - 128. / 255.).abs() < 1e-6, "{mixed:?}");
        assert!((mixed[2] - 127. / 255.).abs() < 1e-6, "{mixed:?}");
    }

    #[test]
    fn srgb_decode_matches_the_power_curve() {
        for byte in 0..=255u8 {
            let encoded = f64::from(byte) / 255.;
            let expected = if encoded <= 0.04045 {
                encoded / 12.92
            } else {
                ((encoded + 0.055) / 1.055).powf(2.4)
            };
            let got = f64::from(srgb_to_linear(byte as f32 / 255.));
            assert!(
                (got - expected).abs() < 2e-6,
                "byte {byte} got {got} want {expected}"
            );
        }
        assert_eq!(srgb_to_linear(0.), 0.);
        assert_eq!(srgb_to_linear(1.), 1.);
    }

    /// A fake consumer print pixel: cyan, magenta, yellow and
    /// black ink bytes, no alpha. It implements only the
    /// conversions and rides the generic scan, coverage and
    /// blend defaults.
    #[derive(Clone, Copy, Default, PartialEq, Debug)]
    struct Cmyk8([u8; 4]);

    impl Pixel for Cmyk8 {
        const CHANNELS: usize = 4;
        const HAS_ALPHA: bool = false;
        type State = ();

        fn from_premultiplied(premult: [f32; 4]) -> Self {
            let alpha = premult[3].clamp(0., 1.);
            if alpha.is_nan() || alpha <= 0. {
                // Nothing printed: white paper.
                return Self([0; 4]);
            }
            let rgb = [
                (premult[0] / alpha).clamp(0., 1.),
                (premult[1] / alpha).clamp(0., 1.),
                (premult[2] / alpha).clamp(0., 1.),
            ];
            let black = 1. - rgb[0].max(rgb[1]).max(rgb[2]);
            if black >= 1. {
                return Self([0, 0, 0, 255]);
            }
            let ink = |channel: f32| {
                (((1. - channel - black) / (1. - black)).clamp(0., 1.) * 255. + 0.5) as u8
            };
            Self([
                ink(rgb[0]),
                ink(rgb[1]),
                ink(rgb[2]),
                (black * 255. + 0.5) as u8,
            ])
        }

        fn to_premultiplied(self) -> [f32; 4] {
            let [c, m, y, k] = self.0.map(|channel| f32::from(channel) / 255.);
            [
                (1. - c) * (1. - k),
                (1. - m) * (1. - k),
                (1. - y) * (1. - k),
                1.,
            ]
        }
    }

    #[test]
    fn cmyk_consumer_pixel_draws_through_the_generic_path() {
        const _: () = assert!(!Cmyk8::HAS_ALPHA);
        const _: () = assert!(size_of::<<Cmyk8 as Pixel>::State>() == 0);
        // The wide built-in formats carry the rasterizer
        // state under `soft` and nothing without it, exactly
        // as the byte formats do.
        #[cfg(not(feature = "soft"))]
        const _: () = assert!(size_of::<<Rgba16 as Pixel>::State>() == 0);
        #[cfg(feature = "soft")]
        const _: () =
            assert!(size_of::<<Rgba16 as Pixel>::State>() == size_of::<crate::SoftState>());
        let mut surface = Surface::<Cmyk8>::new(4, 1).unwrap();
        // A fresh surface is unprinted paper.
        assert_eq!(surface.pixel(0, 0), Some(Cmyk8([0, 0, 0, 0])));
        surface.clear([255, 0, 0, 255]);
        assert_eq!(surface.pixel(0, 0), Some(Cmyk8([0, 255, 255, 0])));
        surface.clear(WHITE);
        let mut batch = Batch::default();
        batch.rect(0., 0., 2., 1., [0, 0, 255, 255]).unwrap();
        batch.rect(2., 0., 2., 1., [0, 0, 0, 128]).unwrap();
        surface.draw_batch(&batch);
        assert_eq!(surface.pixel(0, 0), Some(Cmyk8([255, 255, 0, 0])));
        // Half-alpha black over white paper is a half gray,
        // carried by the black ink alone.
        assert_eq!(surface.pixel(3, 0), Some(Cmyk8([0, 0, 0, 128])));
        // Coverage scales the source once: half coverage of an
        // opaque black source over white lands on the same gray.
        let mut pixel = Cmyk8([0; 4]);
        pixel.blend_over([0., 0., 0., 1.], 0.5);
        assert_eq!(pixel, Cmyk8([0, 0, 0, 128]));
        // Zero coverage and a transparent source change nothing.
        pixel.blend_over([1., 0., 0., 1.], 0.);
        pixel.blend_over([0., 0., 0., 0.], 1.);
        assert_eq!(pixel, Cmyk8([0, 0, 0, 128]));
    }

    #[test]
    fn surface_validation_matches_offscreen_rules() {
        assert!(matches!(
            Surface::<Rgba16>::new(0, 4),
            Err(Error::InvalidSize)
        ));
        assert!(matches!(
            Surface::<Rgba32F>::new(u32::MAX, u32::MAX),
            Err(Error::CapacityOverflow)
        ));
        // A pixel with no storage or no channels cannot bound
        // its allocation by bytes, so it is rejected instead
        // of sizing a surface by pixel count alone.
        #[derive(Clone, Copy)]
        struct Empty;
        impl Pixel for Empty {
            const CHANNELS: usize = 4;
            type State = ();
            fn from_premultiplied(_premult: [f32; 4]) -> Self {
                Self
            }
            fn to_premultiplied(self) -> [f32; 4] {
                [0.; 4]
            }
        }
        #[derive(Clone, Copy)]
        struct NoChannels([u8; 4]);
        impl Pixel for NoChannels {
            const CHANNELS: usize = 0;
            type State = ();
            fn from_premultiplied(_premult: [f32; 4]) -> Self {
                Self([0; 4])
            }
            fn to_premultiplied(self) -> [f32; 4] {
                [f32::from(self.0[0]) / 255., 0., 0., 0.]
            }
        }
        assert!(matches!(
            Surface::<Empty>::new(u32::MAX, u32::MAX),
            Err(Error::InvalidSize)
        ));
        assert!(matches!(
            Surface::<NoChannels>::new(4, 4),
            Err(Error::InvalidSize)
        ));
        let surface = Surface::<Rgba16>::new(3, 2).unwrap();
        assert_eq!((surface.width(), surface.height()), (3, 2));
        assert_eq!(surface.pixels().len(), 6);
        assert_eq!(surface.pixel(3, 0), None);
        assert_eq!(surface.pixel(0, 2), None);
    }

    #[test]
    fn random_scenes_keep_generic_formats_in_range() {
        let mut rng = TestRng::new(0x5eed);
        let mut batch = Batch::default();
        for _ in 0..40 {
            let x = rng.int_in(-4, 20) as f32;
            let y = rng.int_in(-4, 20) as f32;
            let color = [
                rng.below(256) as u8,
                rng.below(256) as u8,
                rng.below(256) as u8,
                rng.below(256) as u8,
            ];
            batch.rect(x, y, 6., 5., color).unwrap();
        }
        let mut linear = Surface::<Rgba32F>::new(16, 16).unwrap();
        linear.clear([30, 60, 90, 200]);
        linear.draw_batch(&batch);
        for pixel in linear.pixels() {
            for channel in pixel.0 {
                assert!((0. ..=1.).contains(&channel), "{pixel:?}");
            }
            // Premultiplied storage never exceeds its alpha.
            assert!(pixel.0[0] <= pixel.0[3] + 1e-6, "{pixel:?}");
        }
        let mut cmyk = Surface::<Cmyk8>::new(16, 16).unwrap();
        cmyk.clear(WHITE);
        cmyk.draw_batch(&batch);
        // Every stored CMYK pixel reads back as an opaque
        // premultiplied color.
        for pixel in cmyk.pixels() {
            assert_eq!(pixel.to_premultiplied()[3], 1.);
        }
    }

    #[cfg(feature = "blend")]
    #[test]
    fn blend_modes_composite_in_the_working_space() {
        // The batch mode reaches the generic scan: multiply of
        // encoded gray 128 over itself stores the encoded
        // product at 16-bit resolution.
        let mut batch = Batch::default();
        batch.rect(0., 0., 2., 1., [128, 128, 128, 255]).unwrap();
        batch.set_blend_mode(crate::BlendMode::Multiply);
        let mut surface = Surface::<Rgba16>::new(2, 1).unwrap();
        surface.clear([128, 128, 128, 255]);
        surface.draw_batch(&batch);
        let gray = 128. / 255.;
        let expected = (gray * gray * 65535. + 0.5) as u16;
        assert_eq!(surface.pixel(0, 0).unwrap().0[0], expected);
        // The same mode on the linear surface multiplies the
        // decoded values, not the encoded ones.
        let mut linear = Surface::<Rgba32F>::new(2, 1).unwrap();
        linear.clear([128, 128, 128, 255]);
        linear.draw_batch(&batch);
        let decoded = srgb_to_linear(gray);
        let got = linear.pixel(0, 0).unwrap().0[0];
        assert!((got - decoded * decoded).abs() < 1e-6, "{got}");
        // An explicit custom blend function overrides the batch
        // mode, and the default surface matches Offscreen.
        struct Darken;
        impl crate::Blend for Darken {
            fn blend_channel(&self, backdrop: f32, source: f32) -> f32 {
                backdrop.min(source)
            }
        }
        let batch = scene();
        let mut offscreen = Offscreen::new(16, 16).unwrap();
        let mut surface: Surface = Surface::new(16, 16).unwrap();
        offscreen.clear([9, 16, 33, 255]);
        surface.clear([9, 16, 33, 255]);
        offscreen.draw_batch_with_blend(&Darken, &batch);
        surface.draw_batch_with_blend(&Darken, &batch);
        assert_eq!(flattened(&surface), offscreen.pixels());
    }

    #[cfg(feature = "mask")]
    #[test]
    fn masks_scale_coverage_on_generic_and_default_surfaces() {
        let mask_bytes = [0u8, 85, 170, 255];
        let mask = AlphaMask::new(&mask_bytes, 4, 1, 4).unwrap();
        let mut batch = Batch::default();
        batch.rect(0., 0., 4., 1., WHITE).unwrap();
        // Generic format: the mask byte is the coverage, so the
        // stored gray tracks it at 16-bit resolution.
        let mut surface = Surface::<Rgba16>::new(4, 1).unwrap();
        surface.clear(BLACK);
        surface.draw_batch_masked(&batch, mask);
        for (x, &byte) in mask_bytes.iter().enumerate() {
            let expected = (f32::from(byte) / 255. * 65535. + 0.5) as u16;
            assert_eq!(surface.pixel(x as u32, 0).unwrap().0[0], expected, "x {x}");
        }
        // CMYK under a half mask: half coverage of opaque black
        // over paper is the half gray.
        let half = [128u8];
        let mut cmyk = Surface::<Cmyk8>::new(1, 1).unwrap();
        cmyk.clear(WHITE);
        let mut batch = Batch::default();
        batch.rect(0., 0., 1., 1., BLACK).unwrap();
        cmyk.draw_batch_masked(&batch, AlphaMask::new(&half, 1, 1, 1).unwrap());
        assert_eq!(cmyk.pixel(0, 0), Some(Cmyk8([0, 0, 0, 128])));
        // The default surface delegates and matches Offscreen.
        let batch = scene();
        let rounded = AlphaMask::rounded_rect(Rect::new(0., 0., 16., 16.), 5.);
        let mut offscreen = Offscreen::new(16, 16).unwrap();
        let mut surface: Surface = Surface::new(16, 16).unwrap();
        offscreen.clear([9, 16, 33, 255]);
        surface.clear([9, 16, 33, 255]);
        offscreen.draw_batch_masked(&batch, rounded);
        surface.draw_batch_masked(&batch, rounded);
        assert_eq!(flattened(&surface), offscreen.pixels());
    }

    #[cfg(feature = "paint")]
    #[test]
    fn paint_batches_draw_on_any_surface() -> DrawResult {
        // Paints sample into ordinary batch vertices, so a
        // paint batch needs no surface support: the generic
        // scan and the delegated rasterizer read the same
        // vertices.
        let mut painted = Batch::default();
        painted
            .canvas()
            .rect_paint(Rect::new(0., 0., 8., 8.), &crate::Solid([200, 40, 90, 255]))?;
        let mut plain = Batch::default();
        plain.rect(0., 0., 8., 8., [200, 40, 90, 255])?;
        let mut a = Surface::<Rgba16>::new(8, 8)?;
        let mut b = Surface::<Rgba16>::new(8, 8)?;
        a.clear(BLACK);
        b.clear(BLACK);
        a.draw_batch(&painted);
        b.draw_batch(&plain);
        assert_eq!(a.pixels(), b.pixels());
        Ok(())
    }

    fn world_batch() -> Batch {
        let mut batch = Batch::default();
        // Opaque quad, a nearer translucent gradient triangle
        // and a farther triangle the quad occludes.
        batch
            .triangles(&[
                [
                    Vertex::new([-2., -1.5, 0.], [200, 30, 60, 255]),
                    Vertex::new([2., -1.5, 0.], [200, 30, 60, 255]),
                    Vertex::new([2., 1.5, 0.], [200, 30, 60, 255]),
                ],
                [
                    Vertex::new([-2., -1.5, 0.], [200, 30, 60, 255]),
                    Vertex::new([2., 1.5, 0.], [200, 30, 60, 255]),
                    Vertex::new([-2., 1.5, 0.], [200, 30, 60, 255]),
                ],
                [
                    Vertex::new([-1., -1., 1.], [10, 220, 90, 160]),
                    Vertex::new([1.5, -0.5, 1.], [40, 80, 240, 160]),
                    Vertex::new([0., 1.2, 1.], [255, 255, 0, 160]),
                ],
                [
                    Vertex::new([-3., -2., -3.], [0, 255, 0, 255]),
                    Vertex::new([3., -2., -3.], [0, 255, 0, 255]),
                    Vertex::new([0., 2., -3.], [0, 255, 0, 255]),
                ],
            ])
            .unwrap();
        batch
    }

    fn backdrop_batch(width: f32, height: f32) -> Batch {
        let mut batch = Batch::default();
        batch
            .rect(0., 0., width, height, [20, 40, 200, 255])
            .unwrap();
        batch
    }

    fn bytes16(surface: &Surface<Rgba16>) -> Vec<u8> {
        surface
            .pixels()
            .iter()
            .flat_map(|pixel| {
                pixel
                    .0
                    .map(|channel| ((u32::from(channel) + 128) / 257) as u8)
            })
            .collect()
    }

    fn assert_within_one_step(got: &[u8], want: &[u8]) {
        assert_eq!(got.len(), want.len());
        for (index, (got, want)) in got.iter().zip(want).enumerate() {
            assert!(
                got.abs_diff(*want) <= 1,
                "byte {index}: got {got} want {want}"
            );
        }
    }

    #[test]
    fn composition_without_soft_state_draws_flat_and_rejects_world() {
        // A stateless consumer format draws flat and backdrop
        // layers and rejects a nonempty world layer without
        // touching the surface, as a target without `soft`
        // does. An empty world layer draws nothing and does
        // not consult the camera.
        let flat = scene();
        let backdrop = backdrop_batch(16., 16.);
        let world = world_batch();
        let empty = Batch::default();
        let mut surface = Surface::<Cmyk8>::new(16, 16).unwrap();
        let scene = crate::Composition {
            clear: WHITE,
            camera: crate::Camera {
                distance: -1.,
                pitch_degrees: 0.,
            },
            layers: [
                crate::Layer::Backdrop(&backdrop),
                crate::Layer::World(&empty),
                crate::Layer::Flat(&flat),
            ],
        };
        surface.draw_composition(&scene).unwrap();
        let drawn = surface.pixels().to_vec();
        assert!(drawn.iter().any(|pixel| *pixel != Cmyk8([0; 4])));
        let scene = crate::Composition {
            clear: BLACK,
            camera: crate::Camera::default(),
            layers: [crate::Layer::World(&world)],
        };
        assert_eq!(
            surface.draw_composition(&scene),
            Err(Error::UnsupportedLayer)
        );
        assert_eq!(surface.pixels(), drawn);
    }

    #[cfg(feature = "soft")]
    #[test]
    fn world_composition_matches_offscreen_within_one_step() {
        let world = world_batch();
        let backdrop = backdrop_batch(64., 48.);
        let flat = scene();
        let scene = crate::Composition {
            clear: [9, 16, 33, 255],
            camera: crate::Camera::default(),
            layers: [
                crate::Layer::World(&world),
                crate::Layer::Backdrop(&backdrop),
                crate::Layer::Flat(&flat),
            ],
        };
        let mut offscreen = Offscreen::new(64, 48).unwrap();
        offscreen.draw_composition(&scene).unwrap();
        // The default surface delegates and lands identical
        // bytes through world, backdrop and flat layers.
        let mut surface: Surface = Surface::new(64, 48).unwrap();
        surface.draw_composition(&scene).unwrap();
        assert_eq!(flattened(&surface), offscreen.pixels());
        // Wider formats cover the same pixels and composite
        // in their working space, within one byte step of
        // the byte target where the spaces agree.
        let mut wide = Surface::<Rgba16>::new(64, 48).unwrap();
        wide.draw_composition(&scene).unwrap();
        assert_within_one_step(&bytes16(&wide), offscreen.pixels());
        // The backdrop fills only where world geometry left
        // the far plane: without the flat overlay the corner
        // is backdrop blue and the center is not.
        let bare = crate::Composition {
            clear: [9, 16, 33, 255],
            camera: crate::Camera::default(),
            layers: [
                crate::Layer::World(&world),
                crate::Layer::Backdrop(&backdrop),
            ],
        };
        wide.draw_composition(&bare).unwrap();
        assert_eq!(wide.pixel(0, 0).unwrap().0[2], 200 * 257);
        assert_ne!(wide.pixel(32, 24).unwrap().0[2], 200 * 257);
        // Linear surface: the backdrop corner decodes.
        let mut linear = Surface::<Rgba32F>::new(64, 48).unwrap();
        linear.draw_composition(&bare).unwrap();
        let corner = linear.pixel(0, 0).unwrap().0;
        assert!(
            (corner[2] - srgb_to_linear(200. / 255.)).abs() < 1e-6,
            "{corner:?}"
        );
        assert_eq!(corner[3], 1.);
    }

    #[cfg(feature = "soft")]
    #[test]
    fn world_depth_ties_and_alpha_zero_occlude() {
        // Two identical triangles: the first wins the tie.
        // An alpha-zero triangle in front still writes depth
        // and occludes the backdrop behind it.
        let tri = |z: f32, color: Color| {
            [
                Vertex::new([-2., -1.5, z], color),
                Vertex::new([2., -1.5, z], color),
                Vertex::new([0., 1.5, z], color),
            ]
        };
        let mut world = Batch::default();
        world
            .triangles(&[tri(0., [255, 0, 0, 255]), tri(0., [0, 255, 0, 255])])
            .unwrap();
        world.triangles(&[tri(1., [0, 0, 255, 0])]).unwrap();
        let backdrop = backdrop_batch(32., 24.);
        let scene = crate::Composition {
            clear: BLACK,
            camera: crate::Camera::default(),
            layers: [
                crate::Layer::World(&world),
                crate::Layer::Backdrop(&backdrop),
            ],
        };
        let mut wide = Surface::<Rgba16>::new(32, 24).unwrap();
        wide.draw_composition(&scene).unwrap();
        let center = wide.pixel(16, 12).unwrap().0;
        assert_eq!(center, [65535, 0, 0, 65535], "first triangle wins");
        assert_eq!(wide.pixel(0, 0).unwrap().0[2], 200 * 257, "backdrop corner");
    }

    #[cfg(feature = "soft")]
    #[test]
    fn composition_validation_errors_leave_surface_untouched() {
        let world = world_batch();
        let mut wide = Surface::<Rgba16>::new(16, 16).unwrap();
        wide.clear([200, 100, 50, 255]);
        let before = wide.pixels().to_vec();
        let scene = crate::Composition {
            clear: BLACK,
            camera: crate::Camera {
                distance: 0.,
                pitch_degrees: 0.,
            },
            layers: [crate::Layer::World(&world)],
        };
        assert_eq!(wide.draw_composition(&scene), Err(Error::InvalidCamera));
        assert_eq!(wide.pixels(), before);
        #[cfg(feature = "blend")]
        {
            let mut blended = world_batch();
            blended.set_blend_mode(crate::BlendMode::Multiply);
            let scene = crate::Composition {
                clear: BLACK,
                camera: crate::Camera::default(),
                layers: [crate::Layer::World(&blended)],
            };
            assert_eq!(wide.draw_composition(&scene), Err(Error::UnsupportedBlend));
            assert_eq!(wide.pixels(), before);
        }
    }

    #[cfg(all(feature = "soft", feature = "textures"))]
    #[test]
    fn textured_layers_match_offscreen_and_slots_follow_rules() -> DrawResult {
        let mut pixels = Vec::new();
        for y in 0..8u8 {
            for x in 0..8u8 {
                pixels.extend_from_slice(&[x * 32, y * 32, (x + y) * 16, 255]);
            }
        }
        let image = crate::Image::new(8, 8, &pixels)?;
        let mut offscreen = Offscreen::new(64, 48)?;
        let mut wide = Surface::<Rgba16>::new(64, 48)?;
        let mut linear = Surface::<Rgba32F>::new(64, 48)?;
        let off_texture = offscreen.create_texture(&image)?;
        let wide_texture = wide.create_texture(&image)?;
        let linear_texture = linear.create_texture(&image)?;
        let make_batches = |texture| -> DrawResult<_> {
            let mut flat = crate::TexturedBatch::default();
            flat.draw_image(
                texture,
                crate::Rect::new(4., 4., 40., 30.),
                [255, 255, 255, 200],
            )?;
            let vertex = |position: [f32; 3], uv: [f32; 2]| {
                crate::TexturedVertex::new(position, [255; 4], uv)
            };
            let mut world = crate::TexturedBatch::default();
            world.quad(
                texture,
                [
                    vertex([-2., -1.5, 1.], [0., 1.]),
                    vertex([2., -1.5, 1.], [1., 1.]),
                    vertex([2., 1.5, -1.], [1., 0.]),
                    vertex([-2., 1.5, -1.], [0., 0.]),
                ],
            )?;
            Ok((flat, world))
        };
        let (off_flat, off_world) = make_batches(off_texture)?;
        let (wide_flat, wide_world) = make_batches(wide_texture)?;
        let (linear_flat, linear_world) = make_batches(linear_texture)?;
        let scene = |flat, world| crate::Composition {
            clear: [9, 16, 33, 255],
            camera: crate::Camera::default(),
            layers: [
                crate::Layer::TexturedFlat(flat),
                crate::Layer::TexturedWorld(world),
            ],
        };
        offscreen.draw_composition(&scene(&off_flat, &off_world))?;
        wide.draw_composition(&scene(&wide_flat, &wide_world))?;
        linear.draw_composition(&scene(&linear_flat, &linear_world))?;
        assert_within_one_step(&bytes16(&wide), offscreen.pixels());
        assert!(linear.pixels().iter().all(|p| p.0[3] == 1.));
        // A handle from another surface is rejected before
        // the clear, and a destroyed slot stays invalid.
        let before = wide.pixels().to_vec();
        let (foreign_flat, foreign_world) = make_batches(off_texture)?;
        assert_eq!(
            wide.draw_composition(&scene(&foreign_flat, &foreign_world)),
            Err(Error::InvalidTexture)
        );
        assert_eq!(wide.pixels(), before);
        wide.destroy_texture(wide_texture)?;
        assert_eq!(
            wide.draw_composition(&scene(&wide_flat, &wide_world)),
            Err(Error::InvalidTexture)
        );
        assert_eq!(wide.pixels(), before);
        // Update refreshes a live slot from its image.
        let texture = wide.create_texture(&image)?;
        wide.update_texture(texture, &image)?;
        let (flat, world) = make_batches(texture)?;
        wide.draw_composition(&scene(&flat, &world))?;
        Ok(())
    }

    #[cfg(all(feature = "soft", feature = "mesh3d"))]
    #[test]
    fn indexed_and_view_layers_match_offscreen() -> DrawResult {
        let mesh = crate::Mesh::new(
            &[
                Vertex::new([-1., -1., 0.], [255, 0, 0, 255]),
                Vertex::new([1., -1., 0.], [0, 255, 0, 255]),
                Vertex::new([1., 1., 0.], [0, 0, 255, 255]),
                Vertex::new([-1., 1., 0.], [255, 255, 0, 255]),
            ],
            &[0, 1, 2, 0, 2, 3],
        )?;
        let instances = [
            crate::Transform3D::translation([-1.2, 0., 0.]),
            crate::Transform3D::translation([1.2, 0.3, 1.]),
        ];
        let world = world_batch();
        let view = crate::Transform3D::translation([0., 0., -6.]);
        let scene = crate::Composition {
            clear: [9, 16, 33, 255],
            camera: crate::Camera::default(),
            layers: [
                crate::Layer::IndexedWorld(&mesh, &instances, None),
                crate::Layer::WorldView(&world, &view),
            ],
        };
        let mut offscreen = Offscreen::new(64, 48)?;
        offscreen.draw_composition(&scene)?;
        let mut wide = Surface::<Rgba16>::new(64, 48)?;
        wide.draw_composition(&scene)?;
        assert_within_one_step(&bytes16(&wide), offscreen.pixels());
        // An invalid explicit view rejects before the clear.
        let bad_view = crate::Transform3D::translation([f32::NAN, 0., 0.]);
        let before = wide.pixels().to_vec();
        let scene = crate::Composition {
            clear: BLACK,
            camera: crate::Camera::default(),
            layers: [crate::Layer::WorldView(&world, &bad_view)],
        };
        assert_eq!(wide.draw_composition(&scene), Err(Error::InvalidCamera));
        assert_eq!(wide.pixels(), before);
        Ok(())
    }

    #[cfg(all(feature = "soft", feature = "std"))]
    #[test]
    fn strip_threads_match_single_thread_for_wide_formats() {
        // Large enough to pass the dispatch gates at 800 by
        // 520: flat rects, a world composition with backdrop,
        // and the clear all split over strips.
        let mut flat = Batch::default();
        for i in 0..220 {
            let x = ((i * 37) % 700) as f32;
            let y = ((i * 53) % 440) as f32;
            flat.rect(x, y, 120., 80., [200, 100, 50, 160]).unwrap();
        }
        let world = world_batch();
        let backdrop = backdrop_batch(800., 520.);
        let scene = crate::Composition {
            clear: [9, 16, 33, 255],
            camera: crate::Camera::default(),
            layers: [
                crate::Layer::World(&world),
                crate::Layer::Backdrop(&backdrop),
                crate::Layer::Flat(&flat),
            ],
        };
        let render16 = |threads: usize| {
            let mut surface = Surface::<Rgba16>::with_threads(800, 520, threads).unwrap();
            assert_eq!(surface.threads(), threads.clamp(1, 64));
            surface.clear([9, 16, 33, 255]);
            surface.draw_batch(&flat);
            surface.draw_composition(&scene).unwrap();
            surface.pixels().to_vec()
        };
        let single = render16(1);
        assert_eq!(render16(4), single, "rgba16 threads diverged");
        assert_eq!(render16(8), single, "rgba16 threads diverged");
        let render32 = |threads: usize| {
            let mut surface = Surface::<Rgba32F>::with_threads(800, 520, threads).unwrap();
            surface.draw_composition(&scene).unwrap();
            surface.pixels().to_vec()
        };
        assert_eq!(render32(4), render32(1), "rgba32f threads diverged");
        // Thread count clamping and reporting match
        // Offscreen.
        let mut surface = Surface::<Rgba16>::new(64, 64).unwrap();
        assert_eq!(surface.threads(), 1);
        surface.set_threads(0);
        assert_eq!(surface.threads(), 1);
        surface.set_threads(1000);
        assert_eq!(surface.threads(), 64);
        surface.set_threads(1);
        assert_eq!(surface.threads(), 1);
    }

    #[cfg(feature = "soft-executor")]
    #[test]
    fn executor_strips_match_single_thread_for_wide_formats() {
        struct SerialExecutor(usize);
        impl crate::SoftExecutor for SerialExecutor {
            fn threads(&self) -> usize {
                self.0
            }
            fn execute(&self, participant: &(dyn Fn(usize) + Sync)) {
                for id in 0..self.0 {
                    participant(id);
                }
            }
        }
        let mut flat = Batch::default();
        for i in 0..220 {
            let x = ((i * 37) % 700) as f32;
            let y = ((i * 53) % 440) as f32;
            flat.rect(x, y, 120., 80., [200, 100, 50, 160]).unwrap();
        }
        let world = world_batch();
        let scene = crate::Composition {
            clear: [9, 16, 33, 255],
            camera: crate::Camera::default(),
            layers: [crate::Layer::World(&world), crate::Layer::Flat(&flat)],
        };
        let mut single = Surface::<Rgba16>::new(800, 520).unwrap();
        single.draw_composition(&scene).unwrap();
        let mut executor = Surface::<Rgba16>::with_executor(800, 520, SerialExecutor(4)).unwrap();
        assert_eq!(executor.threads(), 4);
        executor.draw_composition(&scene).unwrap();
        assert_eq!(executor.pixels(), single.pixels());
        executor.set_executor(SerialExecutor(1));
        assert_eq!(executor.threads(), 1);
    }

    #[cfg(feature = "soft")]
    #[test]
    fn consumer_format_with_soft_state_draws_world() {
        // A consumer pixel naming SoftState as its state
        // gets world layers and texture slots through the
        // generic scan; embedding one in a custom state
        // works the same through DrawState.
        #[derive(Clone, Copy, Default, PartialEq, Debug)]
        struct Wide8([u8; 4]);
        impl Pixel for Wide8 {
            const CHANNELS: usize = 4;
            type State = crate::SoftState;
            fn from_premultiplied(premult: [f32; 4]) -> Self {
                Self(Rgba8::from_premultiplied(premult).0)
            }
            fn to_premultiplied(self) -> [f32; 4] {
                Rgba8(self.0).to_premultiplied()
            }
        }
        let world = world_batch();
        let scene = crate::Composition {
            clear: [9, 16, 33, 255],
            camera: crate::Camera::default(),
            layers: [crate::Layer::World(&world)],
        };
        let mut offscreen = Offscreen::new(64, 48).unwrap();
        offscreen.draw_composition(&scene).unwrap();
        let mut surface = Surface::<Wide8>::new(64, 48).unwrap();
        surface.draw_composition(&scene).unwrap();
        let got: Vec<u8> = surface.pixels().iter().flat_map(|p| p.0).collect();
        assert_within_one_step(&got, offscreen.pixels());
    }

    #[cfg(feature = "soft")]
    #[test]
    fn blend_span_matches_scalar_blend_exactly() {
        let mut rng = TestRng::new(0xb1e5);
        let sources: [[f32; 4]; 6] = [
            [0.5, 0.25, 0.125, 0.5],
            [1., 1., 1., 1.],
            [0., 0., 0., 0.],
            [f32::NAN, 0.5, 2., 0.75],
            [0.2, 0.2, 0.2, 2.],
            [0.2, 0.2, 0.2, f32::NAN],
        ];
        for src in sources {
            let mut span16: Vec<Rgba16> = (0..37)
                .map(|_| {
                    Rgba16([
                        rng.below(65536) as u16,
                        rng.below(65536) as u16,
                        rng.below(65536) as u16,
                        rng.below(65536) as u16,
                    ])
                })
                .collect();
            let mut scalar16 = span16.clone();
            Rgba16::blend_span(&mut span16, src);
            for pixel in &mut scalar16 {
                pixel.blend_over(src, 1.);
            }
            assert_eq!(span16, scalar16, "rgba16 src {src:?}");
            let mut span32: Vec<Rgba32F> = (0..37)
                .map(|i| {
                    if i % 11 == 0 {
                        Rgba32F([f32::NAN, 0.5, f32::INFINITY, f32::NAN])
                    } else {
                        Rgba32F([
                            rng.below(1000) as f32 / 500.,
                            rng.below(1000) as f32 / 500.,
                            rng.below(1000) as f32 / 500.,
                            rng.below(1000) as f32 / 500.,
                        ])
                    }
                })
                .collect();
            let mut scalar32 = span32.clone();
            Rgba32F::blend_span(&mut span32, src);
            for pixel in &mut scalar32 {
                pixel.blend_over(src, 1.);
            }
            for (got, want) in span32.iter().zip(&scalar32) {
                for channel in 0..4 {
                    assert_eq!(
                        got.0[channel].to_bits(),
                        want.0[channel].to_bits(),
                        "rgba32f src {src:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn srgb_encode_roundtrips_every_byte() {
        for byte in 0..=255u8 {
            let linear = srgb_to_linear(f32::from(byte) / 255.);
            assert_eq!(encode_byte(linear_to_srgb(linear)), byte, "byte {byte}");
        }
        assert_eq!(linear_to_srgb(0.), 0.);
        assert!((linear_to_srgb(1.) - 1.).abs() < 1e-6);
    }

    #[test]
    fn write_straight_resize_and_fill_match_offscreen() {
        let batch = scene();
        let mut offscreen = Offscreen::new(16, 16).unwrap();
        let mut surface: Surface = Surface::new(16, 16).unwrap();
        offscreen.clear([200, 100, 50, 128]);
        surface.clear([200, 100, 50, 128]);
        offscreen.draw_batch(&batch);
        surface.draw_batch(&batch);
        offscreen.fill_rgb_rect(-2, 3, 10, 5, [1, 2, 3]);
        surface.fill_rgb_rect(-2, 3, 10, 5, [1, 2, 3]);
        assert_eq!(flattened(&surface), offscreen.pixels());
        let mut want = vec![0u8; 16 * 16 * 4];
        let mut got = vec![0u8; 16 * 16 * 4];
        offscreen.write_straight(&mut want).unwrap();
        surface.write_straight(&mut got).unwrap();
        assert_eq!(got, want);
        assert_eq!(
            surface.write_straight(&mut got[..8]),
            Err(Error::InvalidSize)
        );
        // Wide and linear surfaces write the same straight
        // bytes for an opaque clear.
        let mut wide = Surface::<Rgba16>::new(4, 4).unwrap();
        wide.clear([200, 100, 50, 255]);
        wide.fill_rgb_rect(1, 1, 2, 2, [9, 16, 33]);
        assert_eq!(
            wide.pixel(0, 0),
            Some(Rgba16([200 * 257, 100 * 257, 50 * 257, 65535]))
        );
        assert_eq!(
            wide.pixel(1, 1),
            Some(Rgba16([9 * 257, 16 * 257, 33 * 257, 65535]))
        );
        let mut out = vec![0u8; 4 * 4 * 4];
        wide.write_straight(&mut out).unwrap();
        assert_eq!(&out[..4], &[200, 100, 50, 255]);
        let mut linear = Surface::<Rgba32F>::new(4, 4).unwrap();
        linear.clear([200, 100, 50, 255]);
        linear.write_straight(&mut out).unwrap();
        assert_eq!(&out[..4], &[200, 100, 50, 255]);
        // Resize clears to the empty pixel, keeps drawing,
        // and a failed resize keeps size and pixels.
        surface.resize(8, 24).unwrap();
        assert_eq!((surface.width(), surface.height()), (8, 24));
        assert!(surface.pixels().iter().all(|p| p.0 == [0; 4]));
        surface.clear([200, 100, 50, 255]);
        surface.draw_batch(&batch);
        assert_eq!(surface.resize(0, 4), Err(Error::InvalidSize));
        assert_eq!((surface.width(), surface.height()), (8, 24));
        assert_eq!(
            surface.resize(u32::MAX, u32::MAX),
            Err(Error::CapacityOverflow)
        );
        assert_eq!((surface.width(), surface.height()), (8, 24));
    }

    #[test]
    fn interior_spans_cover_exactly_the_scan_pixels() {
        // Random triangles on a wide surface against the
        // byte target: coverage must match pixel for pixel
        // (alpha channel), colors within one step. Wide
        // triangles take the proven interior span path.
        let mut rng = TestRng::new(0x59a1);
        let mut batch = Batch::default();
        for _ in 0..60 {
            let vertex = |rng: &mut TestRng| {
                Vertex::new(
                    [rng.int_in(-20, 180) as f32, rng.int_in(-20, 140) as f32, 0.],
                    [
                        rng.below(256) as u8,
                        rng.below(256) as u8,
                        rng.below(256) as u8,
                        255,
                    ],
                )
            };
            batch
                .triangle([vertex(&mut rng), vertex(&mut rng), vertex(&mut rng)])
                .unwrap();
        }
        let mut offscreen = Offscreen::new(160, 120).unwrap();
        let mut wide = Surface::<Rgba16>::new(160, 120).unwrap();
        offscreen.clear(BLACK);
        wide.clear(BLACK);
        offscreen.draw_batch(&batch);
        wide.draw_batch(&batch);
        assert_within_one_step(&bytes16(&wide), offscreen.pixels());
    }

    #[cfg(all(feature = "soft", feature = "std"))]
    #[test]
    fn direct_trait_calls_with_short_slices_stay_in_bounds() {
        // The trait entry points are safe API over a caller
        // slice: a slice shorter than the named surface
        // must not dispatch strips over memory it does not
        // own, and a threaded clear with no depth buffer
        // must not build a slice from a null base.
        let mut state = crate::SoftState::new();
        state.set_threads(4);
        let mut short = [Rgba16::default(); 1];
        Rgba16::clear(&mut short, 1024, 1024, [200, 100, 50, 255], &mut state);
        assert_eq!(short[0], Rgba16([200 * 257, 100 * 257, 50 * 257, 65535]));
        let mut surface = Surface::<Rgba16>::with_threads(1024, 1024, 4).unwrap();
        surface.clear([200, 100, 50, 255]);
        assert!(
            surface
                .pixels()
                .iter()
                .all(|pixel| *pixel == Rgba16([200 * 257, 100 * 257, 50 * 257, 65535]))
        );
    }
}
