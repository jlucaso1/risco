//! Borrowed external frames and the lease that lends them.
//!
//! A producer that already owns frame memory — a camera, a video
//! decoder, another renderer, a shared-memory buffer — describes
//! one frame with [`ExternalImage`] and lends it through an
//! [`ImageLease`] instead of copying it into an owned
//! [`Image`](crate::Image) first. Consumers sample or upload the
//! leased bytes in place:
//!
//! - [`Offscreen::draw_external_image`](crate::Offscreen::draw_external_image)
//!   and [`SurfaceMut::draw_external_image`](crate::SurfaceMut::draw_external_image)
//!   filter the leased pixels directly into CPU storage. No slot
//!   copy and no allocation happen on this path; it is zero-copy
//!   apart from the destination writes themselves.
//! - `Renderer::create_external_texture` and
//!   `Renderer::update_external_texture` (with the `window`
//!   feature) copy the leased rows straight into the renderer's
//!   staging buffer, honoring the stride and swizzling BGRA
//!   during that copy, then submit and wait the upload fence
//!   before returning. No owned image or intermediate frame copy
//!   is built; the only copy is the staging copy every texture
//!   upload already makes.
//!
//! This is a lease plus a direct upload, not a GPU memory import:
//! there is no DMA-BUF, D3D shared handle or Vulkan external
//! memory involved, so the GPU path still moves the bytes once.
//! What the lease removes is the owned intermediate and the
//! question of when the producer may reuse its frame. A consumer
//! takes the lease by reference and never releases it; after any
//! consumer call returns, success or failure, the leased bytes
//! are never read again, and after a successful GPU upload the
//! upload has completed, so the producer may reuse or release
//! the frame at once. The release callback then runs exactly
//! once, from [`ImageLease::release`] or from dropping the lease.

#[cfg(test)]
use crate::PixelFormat;
use crate::offscreen::{Target, blend_straight_over_stored, clamp_ceil_u32};
use crate::{Color, DrawResult, Error, Rect};

/// Byte order of one external frame. Every variant is straight
/// (non-premultiplied) alpha, top row first, four bytes per
/// pixel. The enum is non-exhaustive: producer formats grow, and
/// a new variant must not break downstream matches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ExternalFormat {
    /// Red, green, blue, alpha bytes.
    Rgba8,
    /// Blue, green, red, alpha bytes, the native order of
    /// Windows DIB sections and Wayland `argb8888` buffers.
    Bgra8,
}

impl ExternalFormat {
    /// Whether the red and blue byte positions are exchanged
    /// relative to [`Color`] order.
    pub const fn swap_rb(self) -> bool {
        matches!(self, Self::Bgra8)
    }
}

/// One borrowed external frame: dimensions, row stride, byte
/// order and the producer's pixels, with no copy and no
/// ownership. The descriptor is `Copy`; copying it copies the
/// borrow, never the pixels.
///
/// Rows run top first. `stride_bytes` is the distance between
/// row starts and may exceed the visible row, for padded
/// producer buffers; padding bytes are never sampled or
/// uploaded. The pixel slice may carry trailing bytes past the
/// last visible pixel, which are likewise ignored.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ExternalImage<'a> {
    width: u32,
    height: u32,
    stride_bytes: usize,
    format: ExternalFormat,
    pixels: &'a [u8],
}

impl<'a> ExternalImage<'a> {
    /// Describe a borrowed frame without copying it.
    ///
    /// Both dimensions must be nonzero, `stride_bytes` must cover
    /// one visible row of `width * 4` bytes, and `pixels` must
    /// hold at least `stride_bytes * (height - 1) + width * 4`
    /// bytes, so no padding is required after the last row. Any
    /// violation, including a size that overflows `usize`,
    /// returns [`Error::InvalidImage`] and describes nothing.
    /// Validation is constant time and allocates nothing.
    pub fn new(
        width: u32,
        height: u32,
        stride_bytes: usize,
        format: ExternalFormat,
        pixels: &'a [u8],
    ) -> DrawResult<Self> {
        let row_bytes = (width as usize).checked_mul(4).ok_or(Error::InvalidImage)?;
        let extent = (height as usize)
            .checked_sub(1)
            .and_then(|rows| rows.checked_mul(stride_bytes))
            .and_then(|bytes| bytes.checked_add(row_bytes))
            .ok_or(Error::InvalidImage)?;
        if width == 0 || height == 0 || stride_bytes < row_bytes || pixels.len() < extent {
            return Err(Error::InvalidImage);
        }
        Ok(Self {
            width,
            height,
            stride_bytes,
            format,
            pixels,
        })
    }

    /// Frame width in pixels.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Frame height in pixels.
    pub fn height(&self) -> u32 {
        self.height
    }

    /// Byte distance between the starts of consecutive rows, as
    /// given at construction. It may exceed `width * 4`.
    pub fn stride_bytes(&self) -> usize {
        self.stride_bytes
    }

    /// Byte order of the borrowed pixels.
    pub fn format(&self) -> ExternalFormat {
        self.format
    }

    /// The borrowed bytes exactly as given, padding and any
    /// trailing bytes included.
    pub fn pixels(&self) -> &'a [u8] {
        self.pixels
    }

    /// One visible row as tight bytes of `width * 4`, in the
    /// frame's own byte order, or `None` past the last row.
    /// Padding after the row is not part of the slice.
    pub fn row(&self, y: u32) -> Option<&'a [u8]> {
        if y >= self.height {
            return None;
        }
        let start = y as usize * self.stride_bytes;
        // Construction proved this extent inside the slice.
        Some(&self.pixels[start..start + self.width as usize * 4])
    }

    /// One texel as straight RGBA, whatever the stored byte
    /// order, or `None` outside the frame.
    pub fn texel(&self, x: u32, y: u32) -> Option<Color> {
        if x >= self.width {
            return None;
        }
        let row = self.row(y)?;
        let start = x as usize * 4;
        let stored = [row[start], row[start + 1], row[start + 2], row[start + 3]];
        Some(if self.format.swap_rb() {
            [stored[2], stored[1], stored[0], stored[3]]
        } else {
            stored
        })
    }

    fn texel01(&self, x: usize, y: usize) -> [f64; 4] {
        // Multiplication by the rounded reciprocal differs from
        // division by 255 by under one ulp, far inside the
        // one-step byte tolerance of the blend rounding. This
        // matches the soft textured sampler exactly.
        const RECIPROCAL_255: f64 = 1. / 255.;
        let start = y * self.stride_bytes + x * 4;
        let stored = &self.pixels[start..start + 4];
        let order = if self.format.swap_rb() {
            [2, 1, 0, 3]
        } else {
            [0, 1, 2, 3]
        };
        core::array::from_fn(|channel| f64::from(stored[order[channel]]) * RECIPROCAL_255)
    }

    /// Straight bilinear-filtered texel at normalized
    /// coordinates, clamp to edge, in `[0, 1]` channels. Texel
    /// centers sit at `(i + 0.5) / size`, exactly as the soft
    /// textured sampler and the Vulkan sampler state define it.
    pub(crate) fn sample(&self, u: f64, v: f64) -> [f64; 4] {
        let (x0, x1, fx) = axis(u, self.width);
        let (y0, y1, fy) = axis(v, self.height);
        let t00 = self.texel01(x0, y0);
        let t10 = self.texel01(x1, y0);
        let t01 = self.texel01(x0, y1);
        let t11 = self.texel01(x1, y1);
        let mut out = [0.; 4];
        for channel in 0..4 {
            let top = t00[channel] * (1. - fx) + t10[channel] * fx;
            let bottom = t01[channel] * (1. - fx) + t11[channel] * fx;
            out[channel] = top * (1. - fy) + bottom * fy;
        }
        out
    }
}

impl core::fmt::Debug for ExternalImage<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ExternalImage")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("stride_bytes", &self.stride_bytes)
            .field("format", &self.format)
            .field("pixels_len", &self.pixels.len())
            .finish()
    }
}

/// The soft textured sampler's axis mapping: `coord * size - 0.5`
/// in texel space, clamped to the edge texels.
fn axis(coord: f64, size: u32) -> (usize, usize, f64) {
    if size <= 1 || !coord.is_finite() {
        return (0, 0, 0.);
    }
    let scaled = (coord * f64::from(size) - 0.5).clamp(0., f64::from(size - 1));
    // Clamped nonnegative above, so truncation is the floor.
    let low = scaled as usize;
    let high = (low + 1).min(size as usize - 1);
    (low, high, scaled - low as f64)
}

/// A producer frame lent to consumers, with the callback that
/// returns it to the producer.
///
/// The lease owns the release callback by value in its type
/// parameter `R`, so lending allocates nothing; the default
/// `R = fn()` is the no-callback form [`ImageLease::without_release`]
/// builds. Consumers take `&ImageLease` and never release it:
/// the producer keeps the lease, hands it to as many consumer
/// calls as it likes, and reclaims the frame afterwards. After
/// any consumer call returns the leased bytes are never read
/// again, so reuse is safe from that point even before release.
///
/// Release runs exactly once: [`ImageLease::release`] consumes
/// the lease and runs it, and dropping an unreleased lease runs
/// it instead, including while unwinding from a consumer panic.
/// There is no path that runs it twice and none that skips it.
/// The callback must not panic; a panic inside release while
/// already unwinding aborts, as with any `Drop`.
pub struct ImageLease<'a, R: FnOnce() = fn()> {
    image: ExternalImage<'a>,
    release: Option<R>,
}

impl<'a, R: FnOnce()> ImageLease<'a, R> {
    /// Lend `image` with the callback that returns the frame to
    /// its producer. The callback runs exactly once, from
    /// [`ImageLease::release`] or from dropping the lease.
    pub fn new(image: ExternalImage<'a>, release: R) -> Self {
        Self {
            image,
            release: Some(release),
        }
    }
}

impl<'a> ImageLease<'a> {
    /// Lend `image` with no release callback, for frames whose
    /// producer needs no return signal. Release and drop are
    /// no-ops; the exactly-once contract holds trivially.
    pub fn without_release(image: ExternalImage<'a>) -> Self {
        Self {
            image,
            release: None,
        }
    }
}

impl<'a, R: FnOnce()> ImageLease<'a, R> {
    /// The lent frame descriptor. It is `Copy`, so this copies
    /// the borrow, never the pixels.
    pub fn image(&self) -> ExternalImage<'a> {
        self.image
    }
}

impl<R: FnOnce()> ImageLease<'_, R> {
    /// Return the frame to its producer now, running the release
    /// callback exactly once. Dropping the lease instead runs it
    /// at the same single point in the lease's life.
    pub fn release(mut self) {
        if let Some(release) = self.release.take() {
            release();
        }
        // `self` drops here with the callback taken, so `Drop`
        // finds nothing to run a second time, even when the
        // callback panicked.
    }
}

impl<R: FnOnce()> Drop for ImageLease<'_, R> {
    fn drop(&mut self) {
        if let Some(release) = self.release.take() {
            release();
        }
    }
}

impl<R: FnOnce()> core::fmt::Debug for ImageLease<'_, R> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ImageLease")
            .field("image", &self.image)
            .field("release_pending", &self.release.is_some())
            .finish()
    }
}

/// Validate a destination rectangle before anything mutates.
/// The rules match canvas rectangles: the origin may sit
/// offscreen and a zero extent draws nothing, while a negative
/// extent or a non-finite edge is [`Error::InvalidGeometry`].
pub(crate) fn validate_dst(dst: Rect) -> DrawResult {
    crate::canvas::check_rect(dst)
}

/// Sample a leased frame straight into CPU storage: bilinear
/// clamp-to-edge over the borrowed pixels, the straight tint
/// multiplying every channel including alpha, source-over into
/// `format` storage. A destination pixel is covered when its
/// center lies in the half-open `dst`, and its sample point is
/// that center mapped through `dst`, matching a textured quad
/// of the same rectangle. Pixels outside the target clip away.
///
/// The destination is validated before the first write, so an
/// invalid `dst` leaves every byte unchanged. Nothing here
/// allocates and the leased pixels are read in place.
pub(crate) fn draw_into(
    target: &mut Target<'_>,
    image: ExternalImage<'_>,
    dst: Rect,
    tint: Color,
) -> DrawResult {
    validate_dst(dst)?;
    let (width, height, stride, format) =
        (target.width, target.height, target.stride, target.format);
    let pixels = &mut target.pixels;
    let (x, y) = (f64::from(dst.origin.x), f64::from(dst.origin.y));
    let (w, h) = (f64::from(dst.size.width), f64::from(dst.size.height));
    if w == 0. || h == 0. {
        return Ok(());
    }
    // Covered centers lie in [x, x + w), so covered pixels span
    // ceil(x - 0.5) .. ceil(x + w - 0.5), clamped to the target.
    let x_start = clamp_ceil_u32(x - 0.5, width);
    let x_end = clamp_ceil_u32(x + w - 0.5, width);
    let y_start = clamp_ceil_u32(y - 0.5, height);
    let y_end = clamp_ceil_u32(y + h - 0.5, height);
    let tint = crate::color01(tint);
    for py in y_start..y_end {
        let v = (f64::from(py) + 0.5 - y) / h;
        let row = py as usize * stride;
        for px in x_start..x_end {
            let u = (f64::from(px) + 0.5 - x) / w;
            let sampled = image.sample(u, v);
            let src = core::array::from_fn(|channel| sampled[channel] * tint[channel]);
            let start = row + px as usize * 4;
            let pixel = &mut pixels[start..start + 4].as_chunks_mut::<4>().0[0];
            blend_straight_over_stored(pixel, src, format);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Offscreen, SurfaceMut};
    use core::cell::Cell;

    fn image<'a>(
        width: u32,
        height: u32,
        stride: usize,
        format: ExternalFormat,
        pixels: &'a [u8],
    ) -> ExternalImage<'a> {
        ExternalImage::new(width, height, stride, format, pixels).unwrap()
    }

    #[test]
    fn validation_matrix_rejects_before_describing() {
        let pixels = [0u8; 64];
        for (width, height, stride, len) in [
            (0, 1, 4, 64),
            (1, 0, 4, 64),
            (2, 2, 7, 64),  // stride below one row
            (2, 2, 8, 15),  // one byte short of the extent
            (2, 2, 12, 19), // padded stride, short last row
            (2, 1, 8, 7),
            (u32::MAX, 2, 16, 64),
            (2, u32::MAX, usize::MAX, 64),
            (u32::MAX, u32::MAX, usize::MAX, 64),
        ] {
            assert_eq!(
                ExternalImage::new(width, height, stride, ExternalFormat::Rgba8, &pixels[..len])
                    .err(),
                Some(Error::InvalidImage),
                "{width}x{height} stride {stride} len {len}"
            );
        }
        // Exact extent, padded stride without last-row padding,
        // and trailing bytes are all accepted.
        assert!(ExternalImage::new(2, 2, 8, ExternalFormat::Rgba8, &pixels[..16]).is_ok());
        assert!(ExternalImage::new(2, 2, 12, ExternalFormat::Bgra8, &pixels[..20]).is_ok());
        assert!(ExternalImage::new(2, 2, 12, ExternalFormat::Bgra8, &pixels).is_ok());
        assert!(ExternalImage::new(1, 1, 4096, ExternalFormat::Rgba8, &pixels[..4]).is_ok());
    }

    #[test]
    fn accessors_rows_and_texels_honor_stride_and_format() {
        // 2x2 BGRA with two padding bytes per row.
        let pixels: [u8; 20] = [
            30, 20, 10, 255, 70, 60, 50, 128, 0xEE, 0xEE, //
            110, 100, 90, 64, 150, 140, 130, 0, 0xEE, 0xEE,
        ];
        let frame = image(2, 2, 10, ExternalFormat::Bgra8, &pixels);
        assert_eq!((frame.width(), frame.height()), (2, 2));
        assert_eq!(frame.stride_bytes(), 10);
        assert_eq!(frame.format(), ExternalFormat::Bgra8);
        assert_eq!(frame.pixels(), &pixels);
        assert_eq!(frame.row(0), Some(&pixels[..8]));
        assert_eq!(frame.row(1), Some(&pixels[10..18]));
        assert_eq!(frame.row(2), None);
        assert_eq!(frame.texel(0, 0), Some([10, 20, 30, 255]));
        assert_eq!(frame.texel(1, 0), Some([50, 60, 70, 128]));
        assert_eq!(frame.texel(0, 1), Some([90, 100, 110, 64]));
        assert_eq!(frame.texel(2, 0), None);
        assert_eq!(frame.texel(0, 2), None);
    }

    #[test]
    fn release_runs_exactly_once_on_every_path() {
        let pixels = [255u8; 4];
        let frame = image(1, 1, 4, ExternalFormat::Rgba8, &pixels);

        // Drop without explicit release.
        let count = Cell::new(0);
        drop(ImageLease::new(frame, || count.set(count.get() + 1)));
        assert_eq!(count.get(), 1);

        // Explicit release, then the consumed lease drops.
        let count = Cell::new(0);
        ImageLease::new(frame, || count.set(count.get() + 1)).release();
        assert_eq!(count.get(), 1);

        // Repeated consumer calls borrow; they never release.
        let count = Cell::new(0);
        let lease = ImageLease::new(frame, || count.set(count.get() + 1));
        let mut target = Offscreen::new(2, 2).unwrap();
        for _ in 0..3 {
            target
                .draw_external_image(&lease, Rect::new(0., 0., 2., 2.), [255; 4])
                .unwrap();
            assert_eq!(count.get(), 0);
        }
        lease.release();
        assert_eq!(count.get(), 1);

        // An error path leaves the lease releasable, once.
        let count = Cell::new(0);
        let lease = ImageLease::new(frame, || count.set(count.get() + 1));
        assert_eq!(
            target.draw_external_image(&lease, Rect::new(0., 0., -1., 2.), [255; 4]),
            Err(Error::InvalidGeometry)
        );
        assert_eq!(count.get(), 0);
        drop(lease);
        assert_eq!(count.get(), 1);

        // No-callback leases release and drop as no-ops.
        ImageLease::without_release(frame).release();
        drop(ImageLease::without_release(frame));
    }

    #[test]
    fn release_runs_once_when_a_consumer_panics() {
        let pixels = [255u8; 4];
        let frame = image(1, 1, 4, ExternalFormat::Rgba8, &pixels);
        let count = Cell::new(0);
        let lease = ImageLease::new(frame, || count.set(count.get() + 1));
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = lease.image();
            panic!("consumer failed");
        }));
        assert!(result.is_err());
        assert_eq!(count.get(), 0, "the lease outlives the consumer");
        drop(lease);
        assert_eq!(count.get(), 1);

        // A lease owned by the panicking scope releases on unwind.
        let count = Cell::new(0);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _lease = ImageLease::new(frame, || count.set(count.get() + 1));
            panic!("producer scope failed");
        }));
        assert!(result.is_err());
        assert_eq!(count.get(), 1);
    }

    #[test]
    fn repeated_lease_cycles_release_each_frame_once() {
        let pixels = [10u8, 20, 30, 255];
        let frame = image(1, 1, 4, ExternalFormat::Rgba8, &pixels);
        let count = Cell::new(0);
        let mut target = Offscreen::new(1, 1).unwrap();
        for cycle in 0..8 {
            let lease = ImageLease::new(frame, || count.set(count.get() + 1));
            target
                .draw_external_image(&lease, Rect::new(0., 0., 1., 1.), [255; 4])
                .unwrap();
            if cycle % 2 == 0 {
                lease.release();
            } else {
                drop(lease);
            }
            assert_eq!(count.get(), cycle + 1);
        }
        assert_eq!(target.pixels(), &[10, 20, 30, 255]);
    }

    #[test]
    fn stride_padding_is_never_sampled_and_pixels_land_exact() {
        // 2x2 RGBA, stride 12, poisoned padding. A 1:1 draw
        // samples texel centers, so opaque pixels land exact.
        let pixels: [u8; 20] = [
            255, 0, 0, 255, 0, 255, 0, 255, 0xEE, 0xEE, 0xEE, 0xEE, //
            0, 0, 255, 255, 255, 255, 0, 255,
        ];
        let lease = ImageLease::without_release(image(2, 2, 12, ExternalFormat::Rgba8, &pixels));
        let mut target = Offscreen::new(2, 2).unwrap();
        target
            .draw_external_image(&lease, Rect::new(0., 0., 2., 2.), [255; 4])
            .unwrap();
        assert_eq!(
            target.pixels(),
            &[
                255, 0, 0, 255, 0, 255, 0, 255, //
                0, 0, 255, 255, 255, 255, 0, 255,
            ]
        );
    }

    #[test]
    fn bgra_swaps_exactly_and_tint_multiplies_every_channel() {
        // One BGRA texel: stored blue 30, green 20, red 10.
        let pixels = [30u8, 20, 10, 255];
        let lease = ImageLease::without_release(image(1, 1, 4, ExternalFormat::Bgra8, &pixels));
        let mut target = Offscreen::new(1, 1).unwrap();
        target
            .draw_external_image(&lease, Rect::new(0., 0., 1., 1.), [255; 4])
            .unwrap();
        assert_eq!(target.pixels(), &[10, 20, 30, 255]);

        // Tint halves red and alpha: straight (10,20,30,255)
        // becomes (5,20,30,128) before source-over, stored
        // premultiplied over transparency.
        let mut target = Offscreen::new(1, 1).unwrap();
        target
            .draw_external_image(&lease, Rect::new(0., 0., 1., 1.), [128, 255, 255, 128])
            .unwrap();
        let stored = target.pixels();
        assert_eq!(stored[3], 128);
        assert!((i32::from(stored[0]) - 3).abs() <= 1, "{stored:?}");
        assert!((i32::from(stored[1]) - 10).abs() <= 1, "{stored:?}");
        assert!((i32::from(stored[2]) - 15).abs() <= 1, "{stored:?}");
    }

    #[test]
    fn translucent_frame_blends_over_the_backdrop() {
        let pixels = [255u8, 0, 0, 128];
        let lease = ImageLease::without_release(image(1, 1, 4, ExternalFormat::Rgba8, &pixels));
        let mut target = Offscreen::new(1, 1).unwrap();
        target.clear([0, 0, 255, 255]);
        target
            .draw_external_image(&lease, Rect::new(0., 0., 1., 1.), [255; 4])
            .unwrap();
        let stored = target.pixels().to_vec();
        assert_eq!(stored[3], 255);
        assert!((i32::from(stored[0]) - 128).abs() <= 1, "{stored:?}");
        assert_eq!(stored[1], 0);
        assert!((i32::from(stored[2]) - 127).abs() <= 1, "{stored:?}");

        // A fully transparent frame leaves the backdrop exact.
        let pixels = [255u8, 0, 0, 0];
        let lease = ImageLease::without_release(image(1, 1, 4, ExternalFormat::Rgba8, &pixels));
        target
            .draw_external_image(&lease, Rect::new(0., 0., 1., 1.), [255; 4])
            .unwrap();
        assert_eq!(target.pixels(), stored.as_slice());
    }

    #[test]
    fn every_storage_format_receives_the_same_frame() {
        let pixels = [10u8, 20, 30, 255];
        let lease = ImageLease::without_release(image(1, 1, 4, ExternalFormat::Rgba8, &pixels));
        for (format, want) in [
            (PixelFormat::Rgba8Premultiplied, [10, 20, 30, 255]),
            (PixelFormat::Bgra8Premultiplied, [30, 20, 10, 255]),
            (PixelFormat::Rgba8Straight, [10, 20, 30, 255]),
            (PixelFormat::Bgra8Straight, [30, 20, 10, 255]),
        ] {
            let mut target = Offscreen::new_with_format(1, 1, format).unwrap();
            target
                .draw_external_image(&lease, Rect::new(0., 0., 1., 1.), [255; 4])
                .unwrap();
            assert_eq!(target.pixels(), &want, "{format:?}");
        }
    }

    #[test]
    fn invalid_dst_leaves_the_target_unchanged() {
        let pixels = [255u8; 4];
        let lease = ImageLease::without_release(image(1, 1, 4, ExternalFormat::Rgba8, &pixels));
        let mut target = Offscreen::new(2, 2).unwrap();
        target.clear([9, 8, 7, 255]);
        let before = target.pixels().to_vec();
        for dst in [
            Rect::new(f32::NAN, 0., 1., 1.),
            Rect::new(0., f32::INFINITY, 1., 1.),
            Rect::new(0., 0., -1., 1.),
            Rect::new(0., 0., 1., f32::NAN),
            Rect::new(0., 0., f32::INFINITY, 1.),
        ] {
            assert_eq!(
                target.draw_external_image(&lease, dst, [255; 4]),
                Err(Error::InvalidGeometry),
                "{dst:?}"
            );
            assert_eq!(target.pixels(), before.as_slice());
        }
        // Zero extent and fully offscreen destinations are
        // valid no-ops, not errors.
        for dst in [
            Rect::new(0., 0., 0., 2.),
            Rect::new(0., 0., 2., 0.),
            Rect::new(-8., -8., 4., 4.),
            Rect::new(8., 0., 4., 4.),
            Rect::new(1e30, 0., 1e30, 1.),
        ] {
            target.draw_external_image(&lease, dst, [255; 4]).unwrap();
            assert_eq!(target.pixels(), before.as_slice());
        }
    }

    #[test]
    fn fractional_and_clipped_destinations_sample_pixel_centers() {
        // 2x1 red|green drawn shifted half a pixel left and
        // stretched into a 2-wide target: pixel 0 samples
        // between the texels and blends both, pixel 1 clamps
        // to green at the edge.
        let pixels = [255u8, 0, 0, 255, 0, 255, 0, 255];
        let lease = ImageLease::without_release(image(2, 1, 8, ExternalFormat::Rgba8, &pixels));
        let mut target = Offscreen::new(2, 1).unwrap();
        target
            .draw_external_image(&lease, Rect::new(-0.5, 0., 2.5, 1.), [255; 4])
            .unwrap();
        let stored = target.pixels();
        assert!((i32::from(stored[0]) - 179).abs() <= 1, "{stored:?}");
        assert!((i32::from(stored[1]) - 77).abs() <= 1, "{stored:?}");
        assert_eq!(&stored[4..], &[0, 255, 0, 255]);
    }

    #[test]
    fn surface_mut_draws_in_place_and_keeps_padding() {
        let pixels = [10u8, 20, 30, 255];
        let lease = ImageLease::without_release(image(1, 1, 4, ExternalFormat::Rgba8, &pixels));
        let mut storage = [0xEEu8; 12];
        {
            let mut surface = SurfaceMut::new(&mut storage, 1, 1, 12).unwrap();
            surface
                .draw_external_image(&lease, Rect::new(0., 0., 1., 1.), [255; 4])
                .unwrap();
        }
        assert_eq!(&storage[..4], &[10, 20, 30, 255]);
        assert_eq!(&storage[4..], &[0xEE; 8]);
    }

    #[cfg(feature = "soft")]
    #[test]
    fn bilinear_matches_the_soft_texture_path_within_one_step() {
        use crate::{Camera, Composition, Image, Layer, TexturedBatch};
        // A 4x4 frame with varied colors and alpha, drawn
        // scaled and offset so filtering mixes texels.
        let mut pixels = Vec::new();
        for y in 0..4u8 {
            for x in 0..4u8 {
                pixels.extend_from_slice(&[x * 60 + 10, y * 60 + 20, (x + y) * 30, 200 + x * 10]);
            }
        }
        let dst = Rect::new(1.25, 0.75, 13., 11.);
        let tint = [230, 255, 200, 255];

        let lease = ImageLease::without_release(image(4, 4, 16, ExternalFormat::Rgba8, &pixels));
        let mut direct = Offscreen::new(16, 13).unwrap();
        direct.clear([40, 50, 60, 255]);
        direct.draw_external_image(&lease, dst, tint).unwrap();

        let owned = Image::new(4, 4, &pixels).unwrap();
        let mut soft = Offscreen::new(16, 13).unwrap();
        let texture = soft.create_texture(&owned).unwrap();
        let mut batch = TexturedBatch::default();
        batch.draw_image(texture, dst, tint).unwrap();
        let scene = Composition {
            clear: [40, 50, 60, 255],
            camera: Camera::default(),
            layers: [Layer::TexturedFlat(&batch)],
        };
        soft.draw_composition(&scene).unwrap();

        for (index, (got, want)) in direct.pixels().iter().zip(soft.pixels()).enumerate() {
            assert!(
                (i32::from(*got) - i32::from(*want)).abs() <= 1,
                "byte {index}: direct {got} soft {want}"
            );
        }
    }
}
