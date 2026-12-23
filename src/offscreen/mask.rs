//! Alpha-masked flat drawing for the CPU surfaces.
//!
//! This module is the only masked path. The unmasked rasterizer
//! never reads a mask, so a caller that never builds an
//! [`AlphaMask`] pays no instruction, allocation or pixel change
//! in `draw_batch`: the masked entry points are separate code
//! that linkers drop from binaries which do not name them.
//! Masked drawing itself is a scalar scan reusing the exact
//! coverage, top-left and Z-clip rules of the unmasked scan, so
//! a mask byte of 255 reproduces `draw_batch` byte for byte and
//! a byte of 0 leaves the destination untouched. Between those
//! extremes the byte scales the fragment alpha before the same
//! source-over blend, per triangle, so overlapping translucent
//! triangles each pay the mask once.

#[cfg(all(not(feature = "std"), not(test)))]
use crate::float::Float as _;
use crate::{Batch, DrawResult, Error, Rect, Vertex};

use super::{
    EdgeData, Node, PixelFormat, RowSpan, Target, blend_over_stored_straight, byte_to_f64,
    clamp_ceil_u32, clamp_floor_u32, clip_z, corrected_row_span, covered_weights, edge,
    is_top_left, src_from_weights, uniform_color, uniform_opaque,
};

/// A coverage mask for [`Offscreen::draw_batch_masked`] and
/// [`SurfaceMut::draw_batch_masked`].
///
/// Two shapes share one type. [`AlphaMask::new`] borrows a
/// one-byte-per-pixel alpha surface; [`AlphaMask::rounded_rect`]
/// describes an antialiased rounded-rectangle clip evaluated
/// from its signed distance, with no surface at all. In both
/// cases the value at a destination pixel multiplies the
/// fragment alpha of every covered triangle before blending:
/// 255 draws exactly as unmasked, 0 draws nothing, and pixels
/// outside the mask draw nothing. The mask is read in
/// destination pixel coordinates, top row first, matching the
/// flat projection of `draw_batch`.
///
/// [`Offscreen::draw_batch_masked`]: super::Offscreen::draw_batch_masked
/// [`SurfaceMut::draw_batch_masked`]: super::SurfaceMut::draw_batch_masked
#[derive(Clone, Copy)]
pub struct AlphaMask<'a> {
    kind: Kind<'a>,
}

#[derive(Clone, Copy)]
enum Kind<'a> {
    Surface {
        pixels: &'a [u8],
        width: u32,
        height: u32,
        stride: usize,
        origin: [i32; 2],
    },
    // Signed-distance rounded rectangle in pixel space. An
    // invalid rectangle normalizes to a zero half extent, which
    // covers nothing, matching an empty rectangular clip.
    Rounded {
        center: [f64; 2],
        half: [f64; 2],
        radius: f64,
    },
}

impl<'a> AlphaMask<'a> {
    /// Borrow `pixels` as a one-byte-per-pixel alpha surface of
    /// `width` by `height`, with `stride` bytes between row
    /// starts. The origin starts at destination pixel (0, 0);
    /// move it with [`AlphaMask::at`]. Padding bytes between
    /// rows are never read, and no padding is required after
    /// the last row.
    ///
    /// Zero dimensions, a stride below `width` and a slice
    /// shorter than `(height - 1) * stride + width` bytes return
    /// [`Error::InvalidSize`]. An extent that overflows `usize`
    /// returns [`Error::CapacityOverflow`]. Validation is
    /// constant time and allocates nothing.
    pub fn new(pixels: &'a [u8], width: u32, height: u32, stride: usize) -> DrawResult<Self> {
        if width == 0 || height == 0 || stride < width as usize {
            return Err(Error::InvalidSize);
        }
        let extent = (height as usize - 1)
            .checked_mul(stride)
            .and_then(|bytes| bytes.checked_add(width as usize))
            .ok_or(Error::CapacityOverflow)?;
        if pixels.len() < extent {
            return Err(Error::InvalidSize);
        }
        Ok(Self {
            kind: Kind::Surface {
                pixels,
                width,
                height,
                stride,
                origin: [0, 0],
            },
        })
    }

    /// Place the mask origin at destination pixel (`x`, `y`).
    /// Negative origins and masks extending past any target
    /// edge clip to the target; only the overlap draws. A
    /// rounded-rectangle mask already carries pixel coordinates
    /// in its rectangle, so `at` leaves it unchanged.
    pub fn at(mut self, x: i32, y: i32) -> Self {
        if let Kind::Surface { origin, .. } = &mut self.kind {
            *origin = [x, y];
        }
        self
    }

    /// An antialiased rounded-rectangle clip in destination
    /// pixel space. Coverage is the signed distance to the
    /// rounded rectangle at the pixel center, mapped through
    /// `clamp(0.5 - distance, 0, 1)`, so the boundary fades
    /// over one pixel and the interior is fully covered. A
    /// negative extent normalizes to the same rectangle as the
    /// rectangular clip does. The radius clamps to half the
    /// smaller side, and a negative radius is a sharp corner.
    /// A non-finite coordinate or radius, or a zero extent,
    /// covers nothing.
    pub fn rounded_rect(rect: Rect, radius: f32) -> Self {
        let x0 = f64::from(rect.origin.x);
        let y0 = f64::from(rect.origin.y);
        let x1 = x0 + f64::from(rect.size.width);
        let y1 = y0 + f64::from(rect.size.height);
        let (left, right) = (x0.min(x1), x0.max(x1));
        let (top, bottom) = (y0.min(y1), y0.max(y1));
        let half = [(right - left) / 2., (bottom - top) / 2.];
        let valid = left.is_finite()
            && right.is_finite()
            && top.is_finite()
            && bottom.is_finite()
            && radius.is_finite()
            && half[0] > 0.
            && half[1] > 0.;
        let (center, half, radius) = if valid {
            (
                [(left + right) / 2., (top + bottom) / 2.],
                half,
                f64::from(radius).clamp(0., half[0].min(half[1])),
            )
        } else {
            ([0., 0.], [0., 0.], 0.)
        };
        Self {
            kind: Kind::Rounded {
                center,
                half,
                radius,
            },
        }
    }

    /// Destination pixel bounds the mask can cover, clamped to
    /// a `width` by `height` target. `None` covers nothing.
    pub(super) fn bounds(self, width: u32, height: u32) -> Option<[u32; 4]> {
        let (left, top, right, bottom) = match self.kind {
            Kind::Surface {
                width: mask_width,
                height: mask_height,
                origin,
                ..
            } => (
                f64::from(origin[0]),
                f64::from(origin[1]),
                f64::from(origin[0]) + f64::from(mask_width),
                f64::from(origin[1]) + f64::from(mask_height),
            ),
            Kind::Rounded { center, half, .. } => {
                if half[0] <= 0. || half[1] <= 0. {
                    return None;
                }
                // Coverage reaches half a pixel past the edge.
                (
                    center[0] - half[0] - 0.5,
                    center[1] - half[1] - 0.5,
                    center[0] + half[0] + 0.5,
                    center[1] + half[1] + 0.5,
                )
            }
        };
        let bounds = [
            clamp_floor_u32(left, width),
            clamp_floor_u32(top, height),
            clamp_ceil_u32(right, width),
            clamp_ceil_u32(bottom, height),
        ];
        (bounds[0] < bounds[2] && bounds[1] < bounds[3]).then_some(bounds)
    }

    /// Raw mask byte at one destination pixel, for surface
    /// masks only. Rounded masks have no byte.
    fn byte(self, x: u32, y: u32) -> Option<u8> {
        match self.kind {
            Kind::Surface {
                pixels,
                width,
                height,
                stride,
                origin,
            } => {
                let mask_x = i64::from(x) - i64::from(origin[0]);
                let mask_y = i64::from(y) - i64::from(origin[1]);
                if mask_x < 0
                    || mask_y < 0
                    || mask_x >= i64::from(width)
                    || mask_y >= i64::from(height)
                {
                    None
                } else {
                    Some(pixels[mask_y as usize * stride + mask_x as usize])
                }
            }
            Kind::Rounded { .. } => None,
        }
    }

    /// Coverage multiplier in `[0, 1]` at one destination pixel.
    pub(super) fn coverage(self, x: u32, y: u32) -> f64 {
        match self.kind {
            Kind::Surface {
                pixels,
                width,
                height,
                stride,
                origin,
            } => {
                let mask_x = i64::from(x) - i64::from(origin[0]);
                let mask_y = i64::from(y) - i64::from(origin[1]);
                if mask_x < 0
                    || mask_y < 0
                    || mask_x >= i64::from(width)
                    || mask_y >= i64::from(height)
                {
                    return 0.;
                }
                byte_to_f64(pixels[mask_y as usize * stride + mask_x as usize])
            }
            Kind::Rounded {
                center,
                half,
                radius,
            } => {
                if half[0] <= 0. || half[1] <= 0. {
                    return 0.;
                }
                let qx = (f64::from(x) + 0.5 - center[0]).abs() - (half[0] - radius);
                let qy = (f64::from(y) + 0.5 - center[1]).abs() - (half[1] - radius);
                let (ox, oy) = (qx.max(0.), qy.max(0.));
                if ox == 0. && oy == 0. {
                    // Inside the core rectangle the distance is
                    // the nearer core edge plus the radius, and
                    // full coverage needs no square root.
                    let distance = qx.max(qy) - radius;
                    return (0.5 - distance).clamp(0., 1.);
                }
                // Outside the core, squared distance decides
                // full and empty coverage; only the one-pixel
                // boundary band pays for the square root.
                let squared = ox * ox + oy * oy;
                let inner = radius - 0.5;
                if inner >= 0. && squared <= inner * inner {
                    return 1.;
                }
                let outer = radius + 0.5;
                if squared >= outer * outer {
                    return 0.;
                }
                (0.5 - (squared.sqrt() - radius)).clamp(0., 1.)
            }
        }
    }
}

impl Target<'_> {
    /// Draw one flat batch through `mask`, serially. The strip
    /// pool and the soft kernels stay on the unmasked path, so
    /// masked pixels do not depend on the thread count.
    pub(super) fn draw_batch_masked(&mut self, batch: &Batch, mask: AlphaMask<'_>) {
        self.materialize_pending();
        let Some(bounds) = mask.bounds(self.width, self.height) else {
            return;
        };
        // A non-source-over batch composites under its blend
        // mode with the mask scaling the fragment alpha first,
        // so masking never silently drops the mode.
        #[cfg(feature = "blend")]
        let mode = batch.blend_mode();
        for tri in batch.vertices().as_chunks::<3>().0 {
            self.draw_triangle_masked(
                tri,
                mask,
                bounds,
                #[cfg(feature = "blend")]
                mode,
            );
        }
    }

    fn draw_triangle_masked(
        &mut self,
        tri: &[Vertex; 3],
        mask: AlphaMask<'_>,
        bounds: [u32; 4],
        #[cfg(feature = "blend")] mode: crate::BlendMode,
    ) {
        // The finite, Z-range and offscreen culls match
        // `draw_triangle_z`; only the rasterizer differs.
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
            self.rasterize_masked(
                &nodes,
                mask,
                bounds,
                #[cfg(feature = "blend")]
                mode,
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
        for i in 1..polygon.len().saturating_sub(1) {
            self.rasterize_masked(
                &[polygon[0], polygon[i], polygon[i + 1]],
                mask,
                bounds,
                #[cfg(feature = "blend")]
                mode,
            );
        }
    }

    fn rasterize_masked(
        &mut self,
        tri: &[Node; 3],
        mask: AlphaMask<'_>,
        bounds: [u32; 4],
        #[cfg(feature = "blend")] mode: crate::BlendMode,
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
        let min_x = v0.x.min(v1.x).min(v2.x);
        let max_x = v0.x.max(v1.x).max(v2.x);
        let min_y = v0.y.min(v1.y).min(v2.y);
        let max_y = v0.y.max(v1.y).max(v2.y);
        let x_start = clamp_floor_u32(min_x, self.width).max(bounds[0]);
        let x_end = clamp_ceil_u32(max_x, self.width).min(bounds[2]);
        let y_start = clamp_floor_u32(min_y, self.height)
            .max(bounds[1])
            .max(self.strip_top);
        let y_end = clamp_ceil_u32(max_y, self.height)
            .min(bounds[3])
            .min(self.strip_bottom);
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
        let uniform_color = uniform_color(tri, uniform, area, span_prod);
        let uniform_stored = uniform.map(|color| self.format.store_premultiplied(color));
        let ordered = [*v0, *v1, *v2];
        let edges = EdgeData::new(&ordered);
        let spanned = edges.slopes.iter().all(|slope| slope.is_finite());
        for y in y_start..y_end {
            let py = f64::from(y) + 0.5;
            // The corrected row span is the same interval the
            // thin rasterizer trusts: every pixel in it is
            // covered, so uniform triangles skip the edge
            // products there and only gradient sources still
            // evaluate their weights. Rows the span cannot
            // prove fall back to the full scan.
            let (row_start, row_end, proven) = if spanned {
                match corrected_row_span(&ordered, &top_left, &edges, x_start, x_end, py) {
                    RowSpan::Empty => continue,
                    RowSpan::Fallback => (x_start, x_end, false),
                    RowSpan::Span(start, end) => (start, end, true),
                }
            } else {
                (x_start, x_end, false)
            };
            for x in row_start..row_end {
                // Uniform sources never read the weights, so a
                // proven span carries a dummy instead of paying
                // the edge products for values nobody uses.
                let weights = if proven && (uniform.is_some() || uniform_color.is_some()) {
                    [0.; 3]
                } else {
                    match covered_weights(v0, v1, v2, &top_left, f64::from(x) + 0.5, py) {
                        Some(weights) => weights,
                        None => continue,
                    }
                };
                let coverage = mask.coverage(x, y);
                if coverage == 0. {
                    continue;
                }
                let index = (y - self.y_offset) as usize * self.stride + x as usize * 4;
                #[cfg(feature = "blend")]
                if !mode.is_source_over() {
                    let mut src = if uniform.is_some() || uniform_color.is_some() {
                        v0.color.map(f64::from)
                    } else {
                        src_from_weights(weights, area, [v0, v1, v2])
                    };
                    src[3] *= coverage;
                    self.blend_pixel_at(&mode, index, src);
                    continue;
                }
                if coverage == 1. {
                    // Full coverage takes the unmasked scan's
                    // own branches, so a total mask is byte
                    // identical to `draw_batch`, integer uniform
                    // blend included.
                    if let Some(color) = uniform_stored {
                        self.pixels[index..index + 4].copy_from_slice(&color);
                    } else if let Some(fg) = uniform_color {
                        self.blend_uniform_color_at(index, fg);
                    } else {
                        self.blend_gradient_at(index, weights, area, [v0, v1, v2]);
                    }
                    continue;
                }
                // A uniform source over premultiplied storage
                // blends in integers: the effective alpha is
                // the exact product of source and mask bytes,
                // and the division by 255 * 255 is the rounded
                // rational the float path approximates.
                if self.format.premultiplied()
                    && let Some(fg) = uniform.or(uniform_color)
                    && let Some(byte) = mask.byte(x, y)
                {
                    let fg = if self.format.swap_rb() {
                        [fg[2], fg[1], fg[0], fg[3]]
                    } else {
                        fg
                    };
                    let pixel = &mut self.pixels[index..index + 4].as_chunks_mut::<4>().0[0];
                    blend_uniform_masked(pixel, fg, byte);
                    continue;
                }
                let mut src = if uniform.is_some() || uniform_color.is_some() {
                    v0.color.map(f64::from)
                } else {
                    src_from_weights(weights, area, [v0, v1, v2])
                };
                src[3] *= coverage;
                self.blend_masked_at(index, src);
            }
        }
    }

    /// Source-over one straight source whose alpha the mask
    /// already scaled, converting at the store exactly as the
    /// unmasked gradient blend does per format.
    fn blend_masked_at(&mut self, index: usize, src: [f64; 4]) {
        let pixel = &mut self.pixels[index..index + 4].as_chunks_mut::<4>().0[0];
        match self.format {
            PixelFormat::Rgba8Premultiplied => blend_src_premultiplied(pixel, src),
            PixelFormat::Bgra8Premultiplied => {
                let mut logical = self.format.load_premultiplied(*pixel);
                blend_src_premultiplied(&mut logical, src);
                *pixel = self.format.store_premultiplied(logical);
            }
            _ => blend_over_stored_straight(pixel, src, self.format.swap_rb()),
        }
    }
}

/// Source-over one uniform straight color whose alpha a mask
/// byte scales, over premultiplied stored bytes in the same
/// channel order as `fg`.
fn blend_uniform_masked(pixel: &mut [u8; 4], fg: crate::Color, mask: u8) {
    let alpha = u32::from(fg[3]) * u32::from(mask);
    let rest = 255 * 255 - alpha;
    for channel in 0..3 {
        let value = u32::from(fg[channel]) * alpha + u32::from(pixel[channel]) * rest;
        pixel[channel] = ((value + 255 * 255 / 2) / (255 * 255)) as u8;
    }
    let value = alpha * 255 + u32::from(pixel[3]) * rest;
    pixel[3] = ((value + 255 * 255 / 2) / (255 * 255)) as u8;
}

/// Source-over a straight f64 source over premultiplied stored
/// bytes. This mirrors `blend_gradient_pixel` with the source
/// already evaluated, because the mask scales its alpha; the
/// unmasked function stays untouched so its codegen, and every
/// binary that never masks, does not move.
fn blend_src_premultiplied(pixel: &mut [u8; 4], src: [f64; 4]) {
    let alpha = src[3];
    let rest = 1. - alpha;
    for (channel, &source) in src[..3].iter().enumerate() {
        let dst = byte_to_f64(pixel[channel]);
        let blended = (source * alpha + dst * rest).clamp(0., 1.);
        pixel[channel] = (blended * 255. + 0.5) as u8;
    }
    let dst_alpha = byte_to_f64(pixel[3]);
    let blended = (alpha + dst_alpha * rest).clamp(0., 1.);
    pixel[3] = (blended * 255. + 0.5) as u8;
}

#[cfg(test)]
mod tests {
    use super::super::{Offscreen, PixelFormat, SurfaceMut};
    use super::AlphaMask;
    use crate::{Batch, Color, DrawResult, Error, Rect, TestRng, Vertex};

    const BLACK: Color = [0, 0, 0, 255];
    const WHITE: Color = [255, 255, 255, 255];

    fn rect_batch(x: f32, y: f32, w: f32, h: f32, color: Color) -> Batch {
        let mut batch = Batch::default();
        batch.rect(x, y, w, h, color).unwrap();
        batch
    }

    fn cleared(width: u32, height: u32, color: Color) -> Offscreen {
        let mut target = Offscreen::new(width, height).unwrap();
        target.clear(color);
        target
    }

    #[test]
    fn partial_mask_multiplies_coverage_per_pixel() {
        let batch = rect_batch(0., 0., 4., 1., WHITE);
        let mask = [0u8, 85, 170, 255];
        let mut target = cleared(4, 1, BLACK);
        target.draw_batch_masked(&batch, AlphaMask::new(&mask, 4, 1, 4).unwrap());
        for (x, &byte) in mask.iter().enumerate() {
            assert_eq!(
                target.pixel(x as u32, 0),
                Some([byte, byte, byte, 255]),
                "x {x}"
            );
        }
        // A translucent source over a translucent destination:
        // the mask scales the source alpha once per triangle,
        // so two stacked layers differ from masking their
        // composite. Expected values are the exact rationals.
        let layer = rect_batch(0., 0., 1., 1., [255, 255, 255, 128]);
        let half = [128u8];
        let mut stacked = cleared(1, 1, BLACK);
        stacked.draw_batch_masked(&layer, AlphaMask::new(&half, 1, 1, 1).unwrap());
        stacked.draw_batch_masked(&layer, AlphaMask::new(&half, 1, 1, 1).unwrap());
        let a = 128. / 255. * (128. / 255.);
        let expected = (255. * (1. - (1. - a) * (1. - a)) + 0.5) as u8;
        let pixel = stacked.pixel(0, 0).unwrap();
        assert!(
            pixel[0].abs_diff(expected) <= 1,
            "stacked {pixel:?} expected {expected}"
        );
        // Masking the composite instead would land near 96,
        // far from the per-triangle result near 117.
        assert!(pixel[0] > 110, "stacked {pixel:?}");
    }

    #[test]
    fn total_mask_matches_unmasked_and_zero_mask_keeps_destination() {
        // Uniform opaque, uniform translucent, a gradient and
        // a Z-clipped triangle in one batch.
        let mut batch = Batch::default();
        batch.rect(0., 0., 16., 12., [200, 30, 60, 255]).unwrap();
        batch.rect(2., 2., 8., 8., [10, 220, 90, 128]).unwrap();
        batch
            .triangle([
                Vertex::new([1., 11., 0.], [255, 0, 0, 200]),
                Vertex::new([15., 11., 0.], [0, 255, 0, 120]),
                Vertex::new([8., 1., 0.], [0, 0, 255, 255]),
            ])
            .unwrap();
        batch
            .triangle([
                Vertex::new([0., 12., -2.], [255, 255, 0, 180]),
                Vertex::new([16., 12., 0.], [0, 255, 255, 180]),
                Vertex::new([8., 4., 2.], [255, 0, 255, 180]),
            ])
            .unwrap();
        for format in [
            PixelFormat::Rgba8Premultiplied,
            PixelFormat::Bgra8Premultiplied,
            PixelFormat::Rgba8Straight,
            PixelFormat::Bgra8Straight,
        ] {
            let mut plain = Offscreen::new_with_format(16, 12, format).unwrap();
            plain.clear([9, 16, 33, 200]);
            plain.draw_batch(&batch);
            // A total mask larger than the target, displaced
            // past the corner, still covers every pixel.
            let total = [255u8; 20 * 16];
            let mut masked = Offscreen::new_with_format(16, 12, format).unwrap();
            masked.clear([9, 16, 33, 200]);
            masked.draw_batch_masked(
                &batch,
                AlphaMask::new(&total, 20, 16, 20).unwrap().at(-2, -3),
            );
            assert_eq!(masked.pixels(), plain.pixels(), "{format:?} total");
            let zero = [0u8; 16 * 12];
            let mut untouched = Offscreen::new_with_format(16, 12, format).unwrap();
            untouched.clear([9, 16, 33, 200]);
            let before = untouched.pixels().to_vec();
            untouched.draw_batch_masked(&batch, AlphaMask::new(&zero, 16, 12, 16).unwrap());
            assert_eq!(untouched.pixels(), &before[..], "{format:?} zero");
        }
    }

    #[test]
    fn displaced_and_strided_mask_reads_only_its_overlap() {
        let batch = rect_batch(0., 0., 4., 4., WHITE);
        // 2x2 mask in a stride-5 surface; padding bytes are 255
        // and must never leak into coverage.
        let surface = [255u8, 0, 255, 255, 255, 0, 255, 255, 255, 255];
        let mut target = cleared(4, 4, BLACK);
        target.draw_batch_masked(&batch, AlphaMask::new(&surface, 2, 2, 5).unwrap().at(1, 1));
        let white = Some(WHITE);
        let black = Some(BLACK);
        assert_eq!(target.pixel(1, 1), white);
        assert_eq!(target.pixel(2, 1), black);
        assert_eq!(target.pixel(1, 2), black);
        assert_eq!(target.pixel(2, 2), white);
        // Outside the mask nothing draws, however white the
        // batch is.
        for (x, y) in [(0, 0), (3, 0), (0, 3), (3, 3), (1, 0), (0, 1)] {
            assert_eq!(target.pixel(x, y), black, "({x}, {y})");
        }
        // A negative origin clips the mask itself: only its
        // bottom-right texel lands, on pixel (0, 0).
        let mut clipped = cleared(4, 4, BLACK);
        clipped.draw_batch_masked(
            &batch,
            AlphaMask::new(&surface, 2, 2, 5).unwrap().at(-1, -1),
        );
        assert_eq!(clipped.pixel(0, 0), white);
        assert_eq!(clipped.pixel(1, 0), black);
        assert_eq!(clipped.pixel(0, 1), black);
        // A mask placed wholly off target draws nothing.
        let mut off = cleared(4, 4, BLACK);
        off.draw_batch_masked(&batch, AlphaMask::new(&surface, 2, 2, 5).unwrap().at(9, 9));
        assert!(off.pixels().iter().all(|&b| b == 0 || b == 255));
        assert_eq!(off.pixel(3, 3), black);
    }

    #[test]
    fn mask_surface_validation_matches_surface_rules() {
        assert_eq!(AlphaMask::new(&[], 0, 1, 0).err(), Some(Error::InvalidSize));
        assert_eq!(
            AlphaMask::new(&[0; 4], 2, 2, 1).err(),
            Some(Error::InvalidSize)
        );
        // Stride covers the rows but the slice ends early; the
        // last row needs no padding.
        assert_eq!(
            AlphaMask::new(&[0; 6], 2, 2, 5).err(),
            Some(Error::InvalidSize)
        );
        assert!(AlphaMask::new(&[0; 7], 2, 2, 5).is_ok());
        assert_eq!(
            AlphaMask::new(&[0; 4], 2, 2, usize::MAX).err(),
            Some(Error::CapacityOverflow)
        );
    }

    #[test]
    fn rounded_rect_clip_fades_over_one_pixel() {
        let batch = rect_batch(0., 0., 12., 12., WHITE);
        let mut target = cleared(12, 12, BLACK);
        target.draw_batch_masked(
            &batch,
            AlphaMask::rounded_rect(Rect::new(2., 2., 8., 8.), 4.),
        );
        assert_eq!(target.pixel(6, 6), Some(WHITE), "center");
        assert_eq!(target.pixel(2, 2), Some(BLACK), "corner");
        assert_eq!(target.pixel(1, 6), Some(BLACK), "outside");
        // Top edge center sits 0.464 inside the arc, so
        // coverage is about 0.964 of white over black.
        let edge = target.pixel(6, 2).unwrap();
        assert!((240..=252).contains(&edge[0]), "edge {edge:?}");
        // Diagonal boundary pixel is strictly partial.
        let diag = target.pixel(3, 3).unwrap();
        assert!((1..255).contains(&diag[0]), "diag {diag:?}");
        // Radius clamps to half the smaller side: a huge radius
        // on a square is the inscribed circle, not an error.
        let mut circle = cleared(12, 12, BLACK);
        circle.draw_batch_masked(
            &batch,
            AlphaMask::rounded_rect(Rect::new(2., 2., 8., 8.), 100.),
        );
        assert_eq!(circle.pixels(), target.pixels());
        // Sharp corners and a fractional edge: the pixel whose
        // center lies on the edge gets half coverage.
        let mut sharp = cleared(12, 12, BLACK);
        sharp.draw_batch_masked(
            &batch,
            AlphaMask::rounded_rect(Rect::new(2.5, 2., 8., 8.), 0.),
        );
        assert_eq!(sharp.pixel(2, 6).unwrap()[0], 128);
        assert_eq!(sharp.pixel(3, 6), Some(WHITE));
        assert_eq!(sharp.pixel(2, 1), Some(BLACK));
        // Invalid rounded clips cover nothing.
        for mask in [
            AlphaMask::rounded_rect(Rect::new(f32::NAN, 0., 8., 8.), 2.),
            AlphaMask::rounded_rect(Rect::new(0., 0., 0., 8.), 2.),
            AlphaMask::rounded_rect(Rect::new(0., 0., 8., 8.), f32::NAN),
        ] {
            let mut empty = cleared(12, 12, BLACK);
            empty.draw_batch_masked(&batch, mask);
            assert_eq!(empty.pixel(6, 6), Some(BLACK));
        }
        // Negative extent normalizes like the rectangular clip.
        let mut flipped = cleared(12, 12, BLACK);
        flipped.draw_batch_masked(
            &batch,
            AlphaMask::rounded_rect(Rect::new(10., 10., -8., -8.), 4.),
        );
        assert_eq!(flipped.pixels(), target.pixels());
    }

    #[test]
    fn masked_surface_mut_keeps_padding_and_blends_in_place() -> DrawResult {
        let stride = 4 * 4 + 3;
        let mut bytes = vec![0u8; stride * 4];
        let mask = [255u8, 128, 0, 255];
        {
            let mut surface = SurfaceMut::new(&mut bytes, 4, 4, stride)?;
            surface.clear(BLACK);
            surface.draw_batch_masked(
                &rect_batch(0., 0., 4., 1., WHITE),
                AlphaMask::new(&mask, 4, 1, 4)?,
            );
        }
        assert_eq!(&bytes[0..4], &WHITE);
        assert_eq!(bytes[4], 128);
        assert_eq!(&bytes[8..12], &BLACK);
        for row in 0..4 {
            assert!(
                bytes[row * stride + 16..(row + 1) * stride]
                    .iter()
                    .all(|&b| b == 0),
                "padding row {row}"
            );
        }
        Ok(())
    }

    #[test]
    fn random_masks_keep_total_zero_and_monotonic_invariants() {
        let mut rng = TestRng::new(0x5eed);
        for _ in 0..40 {
            let mut batch = Batch::default();
            for _ in 0..6 {
                let vertex = |rng: &mut TestRng| {
                    Vertex::new(
                        [rng.int_in(-4, 20) as f32, rng.int_in(-4, 16) as f32, 0.],
                        [
                            rng.below(256) as u8,
                            rng.below(256) as u8,
                            rng.below(256) as u8,
                            rng.below(256) as u8,
                        ],
                    )
                };
                let tri = [vertex(&mut rng), vertex(&mut rng), vertex(&mut rng)];
                batch.triangle(tri).unwrap();
            }
            let mut plain = cleared(16, 12, [9, 16, 33, 255]);
            plain.draw_batch(&batch);
            let total = [255u8; 16 * 12];
            let mut masked = cleared(16, 12, [9, 16, 33, 255]);
            masked.draw_batch_masked(&batch, AlphaMask::new(&total, 16, 12, 16).unwrap());
            assert_eq!(masked.pixels(), plain.pixels());
            // Pointwise larger mask over black with a white
            // batch never darkens a pixel.
            let low: Vec<u8> = (0..16 * 12).map(|_| rng.below(128) as u8).collect();
            let high: Vec<u8> = low.iter().map(|b| b + 127).collect();
            let white = rect_batch(0., 0., 16., 12., WHITE);
            let mut dim = cleared(16, 12, BLACK);
            dim.draw_batch_masked(&white, AlphaMask::new(&low, 16, 12, 16).unwrap());
            let mut bright = cleared(16, 12, BLACK);
            bright.draw_batch_masked(&white, AlphaMask::new(&high, 16, 12, 16).unwrap());
            for (d, b) in dim.pixels().iter().zip(bright.pixels()) {
                assert!(d <= b, "monotonic {d} <= {b}");
            }
        }
    }

    #[cfg(all(feature = "soft", feature = "std"))]
    #[test]
    fn masked_draw_materializes_a_deferred_clear() {
        let mut target = Offscreen::with_threads(64, 64, 4).unwrap();
        target.clear(BLACK);
        let mask = [255u8; 64 * 64];
        target.draw_batch_masked(
            &rect_batch(0., 0., 64., 64., WHITE),
            AlphaMask::new(&mask, 64, 64, 64).unwrap(),
        );
        assert_eq!(target.pixel(63, 63), Some(WHITE));
    }

    // Paint, blend and mask compose: the paint is baked into
    // vertex colors, the mask scales fragment alpha, and the
    // batch blend mode composites. A full mask under Multiply
    // must match the unmasked blended draw byte for byte, and a
    // half mask must move the pixel toward the backdrop.
    #[cfg(all(feature = "blend", feature = "paint"))]
    #[test]
    fn masked_paint_batch_keeps_its_blend_mode() {
        use crate::{BlendMode, Solid};
        let mut batch = Batch::default();
        batch
            .canvas()
            .rect_paint(Rect::new(0., 0., 4., 4.), &Solid([200, 100, 50, 255]))
            .unwrap();
        batch.set_blend_mode(BlendMode::Multiply);
        let mut blended = cleared(4, 4, [100, 150, 200, 255]);
        blended.draw_batch(&batch);
        let full = [255u8; 16];
        let mut masked = cleared(4, 4, [100, 150, 200, 255]);
        masked.draw_batch_masked(&batch, AlphaMask::new(&full, 4, 4, 4).unwrap());
        assert_eq!(masked.pixel(1, 1), blended.pixel(1, 1));
        assert_ne!(blended.pixel(1, 1), Some([200, 100, 50, 255]));
        let half = [128u8; 16];
        let mut halved = cleared(4, 4, [100, 150, 200, 255]);
        halved.draw_batch_masked(&batch, AlphaMask::new(&half, 4, 4, 4).unwrap());
        let (b, h) = (blended.pixel(1, 1).unwrap(), halved.pixel(1, 1).unwrap());
        assert!(h[0] > b[0] && h[0] < 100, "half mask {h:?} vs full {b:?}");
    }
}
