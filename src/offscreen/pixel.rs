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
//! through a generic scalar scan that reuses the exact coverage,
//! top-left and Z-clip rules of the unmasked scan, converting
//! each fragment into the pixel working space before blending.
//! A consumer type implements [`Pixel`] the same way and
//! instantiates only the generic scan and its own conversions:
//! nothing is dispatched dynamically and no format the caller
//! never names is compiled into their binary.

use alloc::vec::Vec;

use crate::{Batch, Color, DrawResult, Error, Vertex, try_vec_filled};

use super::{Node, PixelFormat, SurfaceMut, clip_z, covered_weights, edge, is_top_left};
use super::{clamp_ceil_u32, clamp_floor_u32, src_from_weights};

#[cfg(feature = "mask")]
use super::AlphaMask;
#[cfg(feature = "soft")]
use super::SoftState;

/// Drawing state a byte-format surface keeps between draws: the
/// retained plans and depth buffer of the rasterizer it
/// delegates to, or nothing without the `soft` feature.
#[cfg(feature = "soft")]
type ByteState = SoftState;
#[cfg(not(feature = "soft"))]
type ByteState = ();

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
/// scalar scan in this module, source-over through
/// [`Pixel::blend_over`], and, with the `blend` and `mask`
/// features, the separable blend modes and coverage masks the
/// byte surfaces support. Override a `draw` or `clear` method
/// only to supply a specialized kernel for the format, as
/// [`Rgba8`] does; an override must keep the flat semantics
/// [`Surface::draw_batch`] describes, including coverage,
/// interpolation, Z clipping and the batch blend mode.
pub trait Pixel: Copy {
    /// Stored channels per pixel, alpha included when present.
    const CHANNELS: usize;

    /// Whether storage carries an alpha channel. Formats
    /// without one composite against an opaque backdrop.
    const HAS_ALPHA: bool = true;

    /// State the surface keeps between draws for this format.
    /// The generic scan needs none, so most formats use `()`;
    /// the byte formats keep the rasterizer state their
    /// delegated draws reuse. Only the named format's state is
    /// ever sized into a surface.
    type State: Default;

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

    /// Fill `pixels`, a packed `width` by `height` surface,
    /// with one straight color. The default fills with
    /// [`Pixel::from_straight`]; the byte formats override it
    /// with the rasterizer clear their storage already uses.
    fn clear(
        pixels: &mut [Self],
        _width: u32,
        _height: u32,
        color: Color,
        _state: &mut Self::State,
    ) {
        pixels.fill(Self::from_straight(color));
    }

    /// Draw one flat batch into a packed `width` by `height`
    /// surface, with the semantics [`Surface::draw_batch`]
    /// describes. The default is the generic scalar scan; the
    /// byte formats override it with the rasterizer their
    /// storage already uses, SIMD kernels included.
    fn draw_batch(
        pixels: &mut [Self],
        width: u32,
        height: u32,
        batch: &Batch,
        _state: &mut Self::State,
    ) {
        #[cfg(feature = "blend")]
        if !batch.blend_mode().is_source_over() {
            let mode = batch.blend_mode();
            draw_generic(
                pixels,
                width,
                height,
                [0, 0, width, height],
                batch,
                &Blended(&mode),
                |_, _| 1.,
            );
            return;
        }
        draw_generic(
            pixels,
            width,
            height,
            [0, 0, width, height],
            batch,
            &SourceOver,
            |_, _| 1.,
        );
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
            batch,
            &Blended(blend),
            |_, _| 1.,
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
                batch,
                &Blended(&mode),
                |x, y| mask.coverage(x, y) as f32,
            );
            return;
        }
        draw_generic(pixels, width, height, bounds, batch, &SourceOver, |x, y| {
            mask.coverage(x, y) as f32
        });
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
/// storage and its working space only. The surface draws flat
/// batches: composition, world and textured layers, strip
/// threads and executors stay on `Offscreen`, which remains the
/// full CPU target. Drawing allocates nothing after
/// construction on the generic scan; a byte format keeps the
/// rasterizer state its delegated draws reuse, which allocates
/// its retained plans on first use and then persists, matching
/// `Offscreen`. The width and height stay fixed for the life of
/// the surface.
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
    /// formats draw through the generic scalar scan, which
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
}

/// How the generic scan composites one fragment: source-over
/// through [`Pixel::blend_over`], or a separable blend function
/// evaluated on straight working-space channels.
trait Composite {
    fn composite(&self, backdrop: [f32; 4], source: [f32; 4]) -> Option<[f32; 4]>;
}

struct SourceOver;

impl Composite for SourceOver {
    fn composite(&self, _backdrop: [f32; 4], _source: [f32; 4]) -> Option<[f32; 4]> {
        None
    }
}

#[cfg(feature = "blend")]
struct Blended<'a, B>(&'a B);

#[cfg(feature = "blend")]
impl<B: crate::Blend> Composite for Blended<'_, B> {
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

/// The generic scalar scan. Coverage, Z clipping and
/// interpolation reuse the nodes, edge weights and top-left
/// rule of the unmasked scan, so a generic format covers
/// exactly the pixels the byte rasterizer covers; only the
/// per-pixel conversion and store differ. The bounding box
/// clamps to the surface and to `bounds`, the mask overlap
/// when masked. Nothing allocates.
fn draw_generic<P: Pixel, C: Composite>(
    pixels: &mut [P],
    width: u32,
    height: u32,
    bounds: [u32; 4],
    batch: &Batch,
    composite: &C,
    coverage: impl Fn(u32, u32) -> f32,
) {
    for tri in batch.vertices().as_chunks::<3>().0 {
        draw_triangle_generic(pixels, width, height, bounds, tri, composite, &coverage);
    }
}

fn draw_triangle_generic<P: Pixel, C: Composite>(
    pixels: &mut [P],
    width: u32,
    height: u32,
    bounds: [u32; 4],
    tri: &[Vertex; 3],
    composite: &C,
    coverage: &impl Fn(u32, u32) -> f32,
) {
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
        rasterize_generic(pixels, width, height, bounds, &nodes, composite, coverage);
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
        rasterize_generic(
            pixels,
            width,
            height,
            bounds,
            &[polygon[0], polygon[i], polygon[i + 1]],
            composite,
            coverage,
        );
    }
}

fn rasterize_generic<P: Pixel, C: Composite>(
    pixels: &mut [P],
    width: u32,
    height: u32,
    bounds: [u32; 4],
    tri: &[Node; 3],
    composite: &C,
    coverage: &impl Fn(u32, u32) -> f32,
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
    for y in y_start..y_end {
        let py = f64::from(y) + 0.5;
        for x in x_start..x_end {
            let Some(weights) = covered_weights(v0, v1, v2, &top_left, f64::from(x) + 0.5, py)
            else {
                continue;
            };
            let cover = coverage(x, y);
            if cover.is_nan() || cover <= 0. {
                continue;
            }
            let src = src_from_weights(weights, area, [v0, v1, v2]);
            let straight = P::from_encoded_straight(src.map(|channel| channel as f32));
            let index = y as usize * width as usize + x as usize;
            let Some(pixel) = pixels.get_mut(index) else {
                continue;
            };
            match composite.composite(straight_of(*pixel), {
                let mut source = straight;
                source[3] *= cover;
                source
            }) {
                Some(premult) => {
                    // A transparent fragment writes nothing,
                    // matching the byte blend path.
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
    }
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
    draw: impl FnOnce(&mut SurfaceMut<'_>),
) {
    #[cfg(not(feature = "soft"))]
    let _ = state;
    assert!(size_of::<T>() == 4 && align_of::<T>() == 1);
    let Some(len) = pixels.len().checked_mul(4) else {
        return;
    };
    let Some(stride) = (width as usize).checked_mul(4) else {
        return;
    };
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
    if let Ok(mut surface) = surface {
        draw(&mut surface);
    }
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

            fn clear(
                pixels: &mut [Self],
                width: u32,
                height: u32,
                color: Color,
                state: &mut Self::State,
            ) {
                with_byte_surface(pixels, width, height, $format, state, |surface| {
                    surface.clear(color);
                });
            }

            fn draw_batch(
                pixels: &mut [Self],
                width: u32,
                height: u32,
                batch: &Batch,
                state: &mut Self::State,
            ) {
                with_byte_surface(pixels, width, height, $format, state, |surface| {
                    surface.draw_batch(batch);
                });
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
                with_byte_surface(pixels, width, height, $format, state, |surface| {
                    surface.draw_batch_with_blend(blend, batch);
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
                with_byte_surface(pixels, width, height, $format, state, |surface| {
                    surface.draw_batch_masked(batch, mask);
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
/// in the same encoded space, through the generic scalar scan,
/// and rounds once at the store. Vertex and clear colors stay
/// straight encoded bytes, so an opaque color lands at its
/// exact `channel * 257` value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct Rgba16(pub [u16; 4]);

impl Pixel for Rgba16 {
    const CHANNELS: usize = 4;
    type State = ();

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
/// formats deliberately do not provide; it covers flat CPU
/// batches only, and the Vulkan swapchain keeps its encoded
/// contract. Draws run through the generic scalar scan and
/// store without rounding.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(transparent)]
pub struct Rgba32F(pub [f32; 4]);

impl Pixel for Rgba32F {
    const CHANNELS: usize = 4;
    type State = ();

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
        const _: () = assert!(size_of::<<Rgba16 as Pixel>::State>() == 0);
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
}
