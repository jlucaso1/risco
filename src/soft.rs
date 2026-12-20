//! Slim-plan SIMD rasterizer behind the `soft` feature.
//!
//! A plan is built once per triangle and holds plain copied data:
//! ordered screen nodes, edge steps, source steps in fixed point and
//! a blend classification. The constructors validate every guard the
//! kernels rely on (finite coordinates, a fat-enough triangle for the
//! error bound, bounded per-pixel steps). A triangle that fails a
//! guard never becomes a plan. The caller keeps the exact scalar
//! path for it, so the stored bytes match the scalar reference.
//!
//! The kernels run over proven interior spans. Coverage at the span
//! ends is proven with the same f64 edge functions the scalar path
//! uses, the guard band keeps the proof sound under f64 rounding,
//! and fringe pixels stay on the scalar path. Inside a span the
//! blend runs in fixed point. A lane whose value lands within the
//! guard band of a rounding step is recomputed through the scalar
//! f64 path (the OR-fold of the lane masks picks those lanes). For
//! world triangles the depth decision uses a tie band the same way:
//! a lane whose f32 candidate sits within the band of the stored
//! depth or of the range ends goes back to the scalar f64 test, so
//! ties resolve exactly as the scalar path resolves them.
//!
//! One portable kernel serves every target. Lane width is 16, 8 or
//! 4. On x86_64 with `std` the width follows runtime detection
//! (AVX-512F, then AVX2) through `target_feature` instantiations of
//! the same generic kernel. Without `std` the compile-time target
//! features decide. Other targets use 4 lanes, which is NEON on
//! aarch64 and SSE2 on baseline x86_64. Stores are always full
//! width. Uncovered or depth-rejected lanes select the loaded
//! destination value instead of using a masked store, because a
//! masked store measured slower on the AVX2 path.

#[cfg(feature = "mesh3d")]
use crate::Transform3D;
#[cfg(all(not(feature = "std"), not(test)))]
use crate::float::Float as _;
use crate::offscreen::{
    Node, Span, Target, blend_gradient_pixel, clamp_ceil_u32, clamp_floor_u32, covered_weights,
    direct_at, ordered_nodes, rect_span_z, src_from_weights,
};
use crate::{Batch, Camera, Color, DrawResult, Error, Vertex, reserve_exact};
use alloc::vec::Vec;
use core::simd::prelude::*;
use core::simd::{Mask, Simd};

/// How a triangle blends. Chosen once per plan from the vertex
/// alphas, so kernels never branch per pixel on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BlendMode {
    /// Every vertex alpha is 1. The kernel writes the source and
    /// alpha 255 without loading the destination color terms.
    Opaque,
    /// Every vertex shares one alpha below 1. The plan premultiplies
    /// the source steps by that alpha.
    ConstAlpha,
    /// Vertex alphas differ. The kernel interpolates alpha per lane
    /// and premultiplies per lane.
    General,
}

impl BlendMode {
    fn classify(alphas: [f32; 3]) -> (Self, f32) {
        if alphas.iter().all(|a| *a == 1.) {
            (Self::Opaque, 1.)
        } else if alphas[0] == alphas[1] && alphas[1] == alphas[2] {
            (Self::ConstAlpha, alphas[0])
        } else {
            (Self::General, 0.)
        }
    }

    /// Q24 fraction of the shared alpha, for the constant modes.
    fn const_alpha_q(self, alpha: f32) -> i32 {
        match self {
            Self::General => 0,
            Self::Opaque => 1 << 24,
            Self::ConstAlpha => (f64::from(alpha) * 16_777_216.).round() as i32,
        }
    }
}

/// Outcome of a plan constructor. `Skip` draws exactly what the
/// scalar path draws for a culled or degenerate triangle (nothing).
/// `Ineligible` keeps the whole triangle on the scalar path.
pub(crate) enum Build<T> {
    Plan(T),
    Skip,
    Ineligible,
}

#[inline]
fn edge_xy(ax: f64, ay: f64, bx: f64, by: f64, px: f64, py: f64) -> f64 {
    (bx - ax) * (py - ay) - (by - ay) * (px - ax)
}

#[inline]
fn top_left_xy(ax: f64, ay: f64, bx: f64, by: f64) -> bool {
    let dy = by - ay;
    dy < 0. || (dy == 0. && bx > ax)
}

/// `floor(value)` clamped to `0..=max`. Mirrors the offscreen
/// rasterizer bounds so plan and scalar spans agree.
fn clamp_floor(value: f64, max: u32) -> u32 {
    if value <= 0. {
        0
    } else if value >= f64::from(max) {
        max
    } else {
        value as u32
    }
}

/// `ceil(value)` clamped to `0..=max`.
fn clamp_ceil(value: f64, max: u32) -> u32 {
    if value <= 0. {
        0
    } else if value >= f64::from(max) {
        max
    } else {
        let truncated = value as u32;
        if value > f64::from(truncated) {
            truncated + 1
        } else {
            truncated
        }
    }
}

/// Raw edge weights at a point, in winding order.
pub(crate) fn weights_at(xs: [f64; 3], ys: [f64; 3], px: f64, py: f64) -> [f64; 3] {
    [
        edge_xy(xs[1], ys[1], xs[2], ys[2], px, py),
        edge_xy(xs[2], ys[2], xs[0], ys[0], px, py),
        edge_xy(xs[0], ys[0], xs[1], ys[1], px, py),
    ]
}

/// Blend one premultiplied destination pixel source-over with a
/// straight f64 source in `[0, 1]` channels. This is the f64 blend
/// the scalar gradient path uses, with the source supplied
/// directly so world triangles can feed perspective-correct colors.
pub(crate) fn blend_src_over(pixel: &mut [u8; 4], src: [f64; 4]) {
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

/// One flat triangle as a slim plan. Fields stay private and the
/// only constructor is [`SlimTri::try_new`], so every value of this
/// type has passed the guards the affine kernel relies on.
#[derive(Clone, Copy)]
pub(crate) struct SlimTri {
    xs: [f64; 3],
    ys: [f64; 3],
    colors: [[f32; 4]; 3],
    top_left: [bool; 3],
    area: f64,
    guard_eps: f64,
    x_start: u32,
    x_end: u32,
    y_start: u32,
    y_end: u32,
    step_w_x: [f64; 3],
    inv_step_w_x: [f64; 3],
    step_q: [i32; 4],
    alpha_step_q: i32,
    blend: BlendMode,
    const_alpha: f32,
}

impl SlimTri {
    /// Validate one flat triangle and build its plan. Node colors
    /// are the f32 byte fractions the scalar path interpolates.
    pub(crate) fn try_new(
        xs_in: [f64; 3],
        ys_in: [f64; 3],
        colors_in: [[f32; 4]; 3],
        width: u32,
        height: u32,
    ) -> Build<Self> {
        if !xs_in.iter().chain(&ys_in).all(|v| v.is_finite())
            || !colors_in
                .iter()
                .flatten()
                .all(|c| c.is_finite() && (0. ..=1.).contains(c))
        {
            return Build::Skip;
        }
        let signed = edge_xy(xs_in[0], ys_in[0], xs_in[1], ys_in[1], xs_in[2], ys_in[2]);
        if signed == 0. {
            return Build::Skip;
        }
        let order = if signed < 0. { [0, 2, 1] } else { [0, 1, 2] };
        let pick = |xs: &[f64; 3]| [xs[order[0]], xs[order[1]], xs[order[2]]];
        let xs = pick(&xs_in);
        let ys = pick(&ys_in);
        let colors = [
            colors_in[order[0]],
            colors_in[order[1]],
            colors_in[order[2]],
        ];
        let area = signed.abs();
        let (min_x, max_x) = (
            xs.iter().copied().fold(f64::INFINITY, f64::min),
            xs.iter().copied().fold(f64::NEG_INFINITY, f64::max),
        );
        let (min_y, max_y) = (
            ys.iter().copied().fold(f64::INFINITY, f64::min),
            ys.iter().copied().fold(f64::NEG_INFINITY, f64::max),
        );
        let span_prod = (max_x - min_x + 1.) * (max_y - min_y + 1.);
        if !span_prod.is_finite() {
            return Build::Ineligible;
        }
        // Sliver guard, the same ratio the scalar stepped path
        // requires before its fixed-point steps may stand in for
        // direct f64 weights.
        if area * 16_777_216. < span_prod {
            return Build::Ineligible;
        }
        let x_start = clamp_floor(min_x, width);
        let x_end = clamp_ceil(max_x, width);
        let y_start = clamp_floor(min_y, height);
        let y_end = clamp_ceil(max_y, height);
        if x_start >= x_end || y_start >= y_end {
            return Build::Skip;
        }
        let alphas = [colors[0][3], colors[1][3], colors[2][3]];
        let (blend, const_alpha) = BlendMode::classify(alphas);
        if colors[0] == colors[1] && colors[1] == colors[2] {
            // A shared straight color takes the scalar uniform
            // paths, whose integer blend the general kernel does
            // not reproduce bit for bit. An opaque shared color is
            // safe here only under the stronger uniform ratio.
            match blend {
                BlendMode::Opaque => {
                    if area * 1_048_576. < span_prod {
                        return Build::Ineligible;
                    }
                }
                _ => return Build::Ineligible,
            }
        }
        let top_left = [
            top_left_xy(xs[1], ys[1], xs[2], ys[2]),
            top_left_xy(xs[2], ys[2], xs[0], ys[0]),
            top_left_xy(xs[0], ys[0], xs[1], ys[1]),
        ];
        let step_w_x = [-(ys[2] - ys[1]), -(ys[0] - ys[2]), -(ys[1] - ys[0])];
        let inv_step_w_x = step_w_x.map(|step| if step == 0. { 0. } else { 1. / step });
        let premultiply = match blend {
            BlendMode::Opaque => 1.0,
            BlendMode::ConstAlpha => f64::from(const_alpha),
            BlendMode::General => 1.0,
        };
        let mut step_src_x = [0f64; 4];
        for (i, step) in step_w_x.iter().enumerate() {
            let weight_step = step / area;
            for channel in 0..4 {
                step_src_x[channel] += weight_step * f64::from(colors[i][channel]);
            }
        }
        // Bound each per-pixel fixed-point step to one full byte
        // range. The rasterizer multiplies steps by run lengths up
        // to the 128 pixel resync distance in i64 and clamps the
        // lane sums, and this bound keeps every lane sum inside
        // i32 with wide margin.
        let step_bound = 255. * 65_536.;
        let mut step_q = [0i32; 4];
        for channel in 0..3 {
            let value = (step_src_x[channel] * premultiply * 255. * 65_536.).round();
            if !value.is_finite() || value.abs() > step_bound {
                return Build::Ineligible;
            }
            step_q[channel] = value as i32;
        }
        let alpha_step = match blend {
            BlendMode::General => (step_src_x[3] * 16_777_216.).round(),
            _ => 0.,
        };
        if !alpha_step.is_finite() || alpha_step.abs() > 16_777_216. {
            return Build::Ineligible;
        }
        Build::Plan(Self {
            xs,
            ys,
            colors,
            top_left,
            area,
            guard_eps: span_prod * (1. / 1_099_511_627_776.),
            x_start,
            x_end,
            y_start,
            y_end,
            step_w_x,
            inv_step_w_x,
            step_q,
            alpha_step_q: alpha_step as i32,
            blend,
            const_alpha,
        })
    }

    pub(crate) fn xs(&self) -> [f64; 3] {
        self.xs
    }

    pub(crate) fn ys(&self) -> [f64; 3] {
        self.ys
    }

    pub(crate) fn colors(&self) -> [[f32; 4]; 3] {
        self.colors
    }

    pub(crate) fn top_left(&self) -> [bool; 3] {
        self.top_left
    }

    pub(crate) fn area(&self) -> f64 {
        self.area
    }

    pub(crate) fn guard_eps(&self) -> f64 {
        self.guard_eps
    }

    pub(crate) fn x_start(&self) -> u32 {
        self.x_start
    }

    pub(crate) fn x_end(&self) -> u32 {
        self.x_end
    }

    pub(crate) fn y_start(&self) -> u32 {
        self.y_start
    }

    pub(crate) fn y_end(&self) -> u32 {
        self.y_end
    }

    pub(crate) fn step_w_x(&self) -> [f64; 3] {
        self.step_w_x
    }

    pub(crate) fn inv_step_w_x(&self) -> [f64; 3] {
        self.inv_step_w_x
    }

    pub(crate) fn step_q(&self) -> [i32; 4] {
        self.step_q
    }

    pub(crate) fn alpha_step_q(&self) -> i32 {
        self.alpha_step_q
    }

    pub(crate) fn blend(&self) -> BlendMode {
        self.blend
    }

    pub(crate) fn const_alpha_q(&self) -> i32 {
        self.blend.const_alpha_q(self.const_alpha)
    }

    /// Premultiply factor for accumulator resyncs, matching the
    /// scalar stepped path.
    pub(crate) fn premultiply(&self) -> f64 {
        match self.blend {
            BlendMode::ConstAlpha => f64::from(self.const_alpha),
            _ => 1.,
        }
    }
}

/// One projected world triangle before planning. Colors are
/// straight f64 fractions, depths are Vulkan-style NDC z in
/// `[0, 1]` at the vertices (values outside stay possible and the
/// per-pixel range test discards those fragments).
#[derive(Clone, Copy)]
pub(crate) struct WorldTriRaw {
    pub(crate) screen: [[f64; 2]; 3],
    pub(crate) inv_w: [f64; 3],
    pub(crate) colors: [[f64; 4]; 3],
    pub(crate) depth: [f64; 3],
}

/// A world triangle as a slim plan with perspective-correct
/// gradients. Same constructor-only invariant as [`SlimTri`].
#[derive(Clone, Copy)]
pub(crate) struct SlimWorldTri {
    xs: [f64; 3],
    ys: [f64; 3],
    inv_w: [f64; 3],
    cw: [[f64; 4]; 3],
    zw: [f64; 3],
    top_left: [bool; 3],
    area: f64,
    guard_eps: f64,
    x_start: u32,
    x_end: u32,
    y_start: u32,
    y_end: u32,
    step_w_x: [f64; 3],
    inv_step_w_x: [f64; 3],
    step_iw_x: f64,
    step_cw_x: [f64; 4],
    step_zw_x: f64,
    blend: BlendMode,
    const_alpha: f32,
    raw: WorldTriRaw,
}

impl SlimWorldTri {
    pub(crate) fn try_new(raw_in: &WorldTriRaw, width: u32, height: u32) -> Build<Self> {
        let finite = raw_in.screen.iter().flatten().all(|v| v.is_finite())
            && raw_in.inv_w.iter().all(|v| v.is_finite() && *v > 0.)
            && raw_in.colors.iter().flatten().all(|c| c.is_finite())
            && raw_in.depth.iter().all(|d| d.is_finite());
        if !finite {
            return Build::Skip;
        }
        let ordered = |raw: &WorldTriRaw, order: [usize; 3]| WorldTriRaw {
            screen: [
                raw.screen[order[0]],
                raw.screen[order[1]],
                raw.screen[order[2]],
            ],
            inv_w: [
                raw.inv_w[order[0]],
                raw.inv_w[order[1]],
                raw.inv_w[order[2]],
            ],
            colors: [
                raw.colors[order[0]],
                raw.colors[order[1]],
                raw.colors[order[2]],
            ],
            depth: [
                raw.depth[order[0]],
                raw.depth[order[1]],
                raw.depth[order[2]],
            ],
        };
        let (p, q, r) = (raw_in.screen[0], raw_in.screen[1], raw_in.screen[2]);
        let signed = edge_xy(p[0], p[1], q[0], q[1], r[0], r[1]);
        if signed == 0. {
            return Build::Skip;
        }
        let raw = ordered(raw_in, if signed < 0. { [0, 2, 1] } else { [0, 1, 2] });
        let xs = [raw.screen[0][0], raw.screen[1][0], raw.screen[2][0]];
        let ys = [raw.screen[0][1], raw.screen[1][1], raw.screen[2][1]];
        let area = signed.abs();
        let (min_x, max_x) = (
            xs.iter().copied().fold(f64::INFINITY, f64::min),
            xs.iter().copied().fold(f64::NEG_INFINITY, f64::max),
        );
        let (min_y, max_y) = (
            ys.iter().copied().fold(f64::INFINITY, f64::min),
            ys.iter().copied().fold(f64::NEG_INFINITY, f64::max),
        );
        let span_prod = (max_x - min_x + 1.) * (max_y - min_y + 1.);
        if !span_prod.is_finite() {
            return Build::Ineligible;
        }
        if area * 16_777_216. < span_prod {
            return Build::Ineligible;
        }
        let x_start = clamp_floor(min_x, width);
        let x_end = clamp_ceil(max_x, width);
        let y_start = clamp_floor(min_y, height);
        let y_end = clamp_ceil(max_y, height);
        if x_start >= x_end || y_start >= y_end {
            return Build::Skip;
        }
        // Perspective interpolation is a convex combination with
        // positive weights inside the triangle, so a depth range
        // fully outside [0, 1] at the vertices covers nothing.
        let depth_min = raw.depth.iter().copied().fold(f64::INFINITY, f64::min);
        let depth_max = raw.depth.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        if depth_max < 0. || depth_min > 1. {
            return Build::Skip;
        }
        let cw =
            core::array::from_fn(|i| core::array::from_fn(|c| raw.colors[i][c] * raw.inv_w[i]));
        let zw = raw.depth;
        let top_left = [
            top_left_xy(xs[1], ys[1], xs[2], ys[2]),
            top_left_xy(xs[2], ys[2], xs[0], ys[0]),
            top_left_xy(xs[0], ys[0], xs[1], ys[1]),
        ];
        let step_w_x = [-(ys[2] - ys[1]), -(ys[0] - ys[2]), -(ys[1] - ys[0])];
        let inv_step_w_x = step_w_x.map(|step| if step == 0. { 0. } else { 1. / step });
        let gradient =
            |values: [f64; 3]| (0..3).map(|i| values[i] * step_w_x[i] / area).sum::<f64>();
        let step_iw_x = gradient(raw.inv_w);
        let step_zw_x = gradient(zw);
        let step_cw_x =
            core::array::from_fn(|c| (0..3).map(|i| cw[i][c] * step_w_x[i] / area).sum::<f64>());
        let iw_max = raw.inv_w.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let iw_min = raw.inv_w.iter().copied().fold(f64::INFINITY, f64::min);
        // Perspective color steps lose precision when inverse-w
        // values span orders of magnitude: the f32 lane error then
        // escapes the color guard band. Reject those plans here;
        // the scalar path stays exact for them.
        if iw_max / iw_min > 4096. {
            return Build::Ineligible;
        }
        let bounded = step_iw_x.is_finite()
            && step_zw_x.is_finite()
            && step_cw_x.iter().all(|v| v.is_finite())
            && cw
                .iter()
                .flatten()
                .all(|v| v.is_finite() && v.abs() <= 1e18)
            && step_cw_x.iter().all(|v| v.abs() <= 1e18)
            && raw.inv_w.iter().all(|v| *v <= 1e18);
        if !bounded {
            return Build::Ineligible;
        }
        let alphas = [
            raw.colors[0][3] as f32,
            raw.colors[1][3] as f32,
            raw.colors[2][3] as f32,
        ];
        let (blend, const_alpha) = BlendMode::classify(alphas);
        Build::Plan(Self {
            xs,
            ys,
            inv_w: raw.inv_w,
            cw,
            zw,
            top_left,
            area,
            guard_eps: span_prod * (1. / 1_099_511_627_776.),
            x_start,
            x_end,
            y_start,
            y_end,
            step_w_x,
            inv_step_w_x,
            step_iw_x,
            step_cw_x,
            step_zw_x,
            blend,
            const_alpha,
            raw,
        })
    }

    pub(crate) fn raw(&self) -> &WorldTriRaw {
        &self.raw
    }

    pub(crate) fn xs(&self) -> [f64; 3] {
        self.xs
    }

    pub(crate) fn ys(&self) -> [f64; 3] {
        self.ys
    }

    pub(crate) fn top_left(&self) -> [bool; 3] {
        self.top_left
    }

    pub(crate) fn area(&self) -> f64 {
        self.area
    }

    pub(crate) fn guard_eps(&self) -> f64 {
        self.guard_eps
    }

    pub(crate) fn x_start(&self) -> u32 {
        self.x_start
    }

    pub(crate) fn x_end(&self) -> u32 {
        self.x_end
    }

    pub(crate) fn y_start(&self) -> u32 {
        self.y_start
    }

    pub(crate) fn y_end(&self) -> u32 {
        self.y_end
    }

    pub(crate) fn step_w_x(&self) -> [f64; 3] {
        self.step_w_x
    }

    pub(crate) fn inv_step_w_x(&self) -> [f64; 3] {
        self.inv_step_w_x
    }

    pub(crate) fn blend(&self) -> BlendMode {
        self.blend
    }

    pub(crate) fn const_alpha_q(&self) -> i32 {
        self.blend.const_alpha_q(self.const_alpha)
    }

    /// Perspective attributes at a point: inverse w, color over w
    /// per channel, and depth. Color interpolates with the 1/w
    /// weights (perspective-correct, as Vulkan varyings do). Depth
    /// is the plain barycentric sum of vertex NDC depths: Vulkan
    /// interpolates post-divide depth affinely in screen space,
    /// verified against llvmpipe during development.
    /// Perspective attributes from carried edge weights.
    pub(crate) fn eval_weights(&self, w: [f64; 3]) -> (f64, [f64; 4], f64) {
        let mut iw = 0.;
        let mut cw = [0.; 4];
        let mut zw = 0.;
        for i in 0..3 {
            let lambda = w[i] / self.area;
            iw += lambda * self.inv_w[i];
            zw += lambda * self.zw[i];
            for c in 0..4 {
                cw[c] += lambda * self.cw[i][c];
            }
        }
        (iw, cw, zw)
    }

    pub(crate) fn step_iw_x(&self) -> f64 {
        self.step_iw_x
    }

    pub(crate) fn step_cw_x(&self) -> [f64; 4] {
        self.step_cw_x
    }

    pub(crate) fn step_zw_x(&self) -> f64 {
        self.step_zw_x
    }
}

/// Evaluate one world pixel through the scalar reference. Returns
/// the straight f64 source and depth when the center is covered.
pub(crate) fn eval_world_pixel(
    raw: &WorldTriRaw,
    top_left: [bool; 3],
    area: f64,
    px: f64,
    py: f64,
) -> Option<([f64; 4], f64)> {
    let xs = [raw.screen[0][0], raw.screen[1][0], raw.screen[2][0]];
    let ys = [raw.screen[0][1], raw.screen[1][1], raw.screen[2][1]];
    let w = weights_at(xs, ys, px, py);
    for i in 0..3 {
        if !(w[i] > 0. || (w[i] == 0. && top_left[i])) {
            return None;
        }
    }
    let mut iw = 0.;
    let mut src = [0.; 4];
    let mut zw = 0.;
    for i in 0..3 {
        let lambda = w[i] / area;
        iw += lambda * raw.inv_w[i];
        zw += lambda * raw.depth[i];
        for c in 0..4 {
            src[c] += lambda * raw.colors[i][c] * raw.inv_w[i];
        }
    }
    if !(iw.is_finite() && iw > 0.) {
        return None;
    }
    for value in &mut src {
        *value /= iw;
    }
    Some((src, zw))
}

/// Normalization for a raw world triangle. The scalar scan needs
/// the winding-normalized form the plan constructor also builds.
pub(crate) fn normalize_world(raw: &WorldTriRaw) -> (WorldTriRaw, [bool; 3], f64) {
    let (p, q, r) = (raw.screen[0], raw.screen[1], raw.screen[2]);
    let signed = edge_xy(p[0], p[1], q[0], q[1], r[0], r[1]);
    let order = if signed < 0. { [0, 2, 1] } else { [0, 1, 2] };
    let raw = WorldTriRaw {
        screen: [
            raw.screen[order[0]],
            raw.screen[order[1]],
            raw.screen[order[2]],
        ],
        inv_w: [
            raw.inv_w[order[0]],
            raw.inv_w[order[1]],
            raw.inv_w[order[2]],
        ],
        colors: [
            raw.colors[order[0]],
            raw.colors[order[1]],
            raw.colors[order[2]],
        ],
        depth: [
            raw.depth[order[0]],
            raw.depth[order[1]],
            raw.depth[order[2]],
        ],
    };
    let xs = [raw.screen[0][0], raw.screen[1][0], raw.screen[2][0]];
    let ys = [raw.screen[0][1], raw.screen[1][1], raw.screen[2][1]];
    let top_left = [
        top_left_xy(xs[1], ys[1], xs[2], ys[2]),
        top_left_xy(xs[2], ys[2], xs[0], ys[0]),
        top_left_xy(xs[0], ys[0], xs[1], ys[1]),
    ];
    (raw, top_left, signed.abs())
}

/// A stamp for cached world plans. Holds the exact f32 bits of the
/// projection inputs so a changed camera or view rebuilds. Fixed
/// size, so stamping a draw allocates nothing: tag word, then the
/// camera pair or the 16 view column words.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct ProjStamp {
    bits: [u32; 17],
    len: u8,
}

impl ProjStamp {
    fn new(tag: u32, values: &[u32]) -> Self {
        let mut bits = [0u32; 17];
        bits[0] = tag;
        bits[1..1 + values.len()].copy_from_slice(values);
        Self {
            bits,
            len: (values.len() + 1) as u8,
        }
    }
}

/// One flat stream entry. `Scalar` keeps the original vertices so
/// replay draws the triangle through the exact scalar path.
#[derive(Clone, Copy)]
pub(crate) enum FlatEntry {
    Plan(SlimTri),
    Scalar([Vertex; 3]),
}

/// One world stream entry, same split as [`FlatEntry`]. Entries
/// live in the contiguous plan list, so the plan payload stays
/// unboxed for streaming replay.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Copy)]
pub(crate) enum WorldEntry {
    Plan(SlimWorldTri),
    Scalar(WorldTriRaw),
}

/// Retained plan cache for one batch snapshot.
pub(crate) struct PlanCache {
    pub(crate) snapshot: Vec<Vertex>,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) kind: CacheKind,
}

pub(crate) enum CacheKind {
    Flat(Vec<Option<FlatEntry>>),
    World {
        stamp: ProjStamp,
        plans: Vec<Option<WorldEntry>>,
    },
}

/// Per-block fixed-point blend inputs for the flat kernel.
#[derive(Clone, Copy)]
pub(crate) struct FlatCtx {
    pub(crate) acc: [i32; 4],
    pub(crate) step: [i32; 4],
    pub(crate) alpha_acc: i32,
    pub(crate) alpha_step: i32,
    pub(crate) blend: BlendMode,
    pub(crate) const_alpha_q: i32,
}

/// Per-block f32 inputs for the world kernel. Colors ride in byte
/// units over w (straight byte value times inverse w), matching
/// the gradients the plan stores in 0..1 units scaled by 255.
#[derive(Clone, Copy)]
pub(crate) struct WorldCtx {
    pub(crate) acc_iw: f32,
    pub(crate) step_iw: f32,
    pub(crate) acc_cw: [f32; 4],
    pub(crate) step_cw: [f32; 4],
    pub(crate) acc_zw: f64,
    pub(crate) step_zw: f64,
    pub(crate) blend: BlendMode,
    pub(crate) const_alpha_q: i32,
}

fn mask_bits<const L: usize>(mask: Mask<i32, L>) -> u32 {
    mask.to_array()
        .iter()
        .enumerate()
        .fold(0u32, |bits, (i, &on)| bits | ((on as u32) << i))
}

fn load_packed<const L: usize>(dst: &[u8]) -> Simd<u32, L> {
    Simd::from_array(core::array::from_fn(|i| {
        u32::from_le_bytes(dst[i * 4..i * 4 + 4].try_into().unwrap())
    }))
}

fn store_packed<const L: usize>(dst: &mut [u8], packed: Simd<u32, L>) {
    for (i, pixel) in packed.to_array().iter().enumerate() {
        dst[i * 4..i * 4 + 4].copy_from_slice(&pixel.to_le_bytes());
    }
}

/// Shared fixed-point source-over blend over one lane block. `src`
/// channels are straight Q16 byte values, or premultiplied Q16
/// values when `premultiplied` holds. `alpha_q` is the Q24 alpha
/// fraction per lane (a splat for the constant modes). Returns the
/// blended packed pixels and the fallback mask: lanes whose value
/// sits within the guard band of a half step. The scalar stepped
/// path uses the same band width and the same integer steps, and
/// the caller recomputes flagged lanes through direct f64, so the
/// stored bytes match the direct reference either way.
#[inline(always)]
fn blend_core<const L: usize, const PREMULTIPLIED: bool, const OPAQUE: bool>(
    dst: &[u8],
    src: [Simd<i32, L>; 3],
    alpha_q: Simd<i32, L>,
) -> (Simd<u32, L>, Mask<i32, L>) {
    let alpha = alpha_q
        .simd_max(Simd::splat(0))
        .simd_min(Simd::splat(1 << 24));
    let rest = Simd::splat(1 << 24) - alpha;
    let rest_u = rest.cast::<u32>();
    let mut fallback = Mask::splat(false);
    let mut out = [Simd::<i32, L>::splat(0); 4];
    for channel in 0..3 {
        let dst_term = if OPAQUE {
            Simd::splat(0)
        } else {
            let dst_u = Simd::<u32, L>::from_array(core::array::from_fn(|i| {
                u32::from(dst[i * 4 + channel])
            }));
            ((dst_u * rest_u) >> 8).cast::<i32>()
        };
        let source = if PREMULTIPLIED {
            src[channel]
        } else {
            let product = src[channel].cast::<i64>() * alpha.cast::<i64>();
            (product >> 24).cast::<i32>()
        };
        let mut value = if OPAQUE { source } else { source + dst_term };
        value = value
            .simd_max(Simd::splat(0))
            .simd_min(Simd::splat(255 << 16));
        let frac = value & Simd::splat(0xFFFF);
        let dist = frac - Simd::splat(32768);
        let near = dist.simd_lt(Simd::splat(256)) & Simd::splat(-256).simd_lt(dist);
        fallback |= near;
        out[channel] = (value + Simd::splat(32768)) >> 16;
    }
    if OPAQUE {
        out[3] = Simd::splat(255);
    } else {
        let dst_u = Simd::<u32, L>::from_array(core::array::from_fn(|i| u32::from(dst[i * 4 + 3])));
        let dst_term = ((dst_u * rest_u) >> 8).cast::<i32>();
        let alpha_term = ((alpha.cast::<u32>() * Simd::splat(255u32)) >> 8).cast::<i32>();
        let mut value = alpha_term + dst_term;
        value = value
            .simd_max(Simd::splat(0))
            .simd_min(Simd::splat(255 << 16));
        let frac = value & Simd::splat(0xFFFF);
        let dist = frac - Simd::splat(32768);
        let near = dist.simd_lt(Simd::splat(256)) & Simd::splat(-256).simd_lt(dist);
        fallback |= near;
        out[3] = (value + Simd::splat(32768)) >> 16;
    }
    let packed = out[0].cast::<u32>()
        | (out[1].cast::<u32>() << 8)
        | (out[2].cast::<u32>() << 16)
        | (out[3].cast::<u32>() << 24);
    (packed, fallback)
}

/// Scalar mirror of the kernel blend for one fringe pixel.
/// Returns true when a channel lands in the guard band, leaving
/// `dst` untouched for the direct f64 recompute. `src` follows the
/// kernel convention: premultiplied for the constant modes,
/// straight otherwise, with `alpha_acc` the Q24 alpha accumulator
/// the general mode premultiplies by.
pub(crate) fn blend_pixel_fixed(
    dst: &mut [u8; 4],
    src: [i32; 3],
    alpha_acc: i32,
    blend: BlendMode,
    const_alpha_q: i32,
) -> bool {
    let alpha = match blend {
        BlendMode::Opaque => 1 << 24,
        BlendMode::ConstAlpha => const_alpha_q.clamp(0, 1 << 24),
        BlendMode::General => alpha_acc.clamp(0, 1 << 24),
    };
    let rest = (1 << 24) - alpha;
    let mut out = [0u8; 4];
    let mut band = false;
    for c in 0..3 {
        let source = match blend {
            BlendMode::General => ((i64::from(src[c]) * i64::from(alpha)) >> 24) as i32,
            _ => src[c],
        };
        let mut value = if blend == BlendMode::Opaque {
            source
        } else {
            source + (((u32::from(dst[c])) * (rest as u32)) >> 8) as i32
        };
        value = value.clamp(0, 255 << 16);
        let dist = (value & 0xFFFF) - 32768;
        if dist.abs() < 256 {
            band = true;
        }
        out[c] = ((value + 32768) >> 16) as u8;
    }
    if blend == BlendMode::Opaque {
        out[3] = 255;
    } else {
        let alpha_term = (((alpha as u32) * 255) >> 8) as i32;
        let dst_term = ((u32::from(dst[3]) * (rest as u32)) >> 8) as i32;
        let mut value = alpha_term + dst_term;
        value = value.clamp(0, 255 << 16);
        let dist = (value & 0xFFFF) - 32768;
        if dist.abs() < 256 {
            band = true;
        }
        out[3] = ((value + 32768) >> 16) as u8;
    }
    if band {
        return true;
    }
    dst.copy_from_slice(&out);
    false
}

/// Flat affine kernel over one full lane block. `dst` holds exactly
/// `L` pixels. Returns the fallback lane bitmask.
#[inline(always)]
pub(crate) fn flat_kernel<const L: usize>(dst: &mut [u8], ctx: &FlatCtx) -> u32 {
    let lanes = Simd::<i32, L>::from_array(core::array::from_fn(|i| i as i32));
    let src = core::array::from_fn(|c| Simd::splat(ctx.acc[c]) + Simd::splat(ctx.step[c]) * lanes);
    let (packed, fallback) = match ctx.blend {
        BlendMode::Opaque => blend_core::<L, true, true>(dst, src, Simd::splat(1 << 24)),
        BlendMode::ConstAlpha => {
            blend_core::<L, true, false>(dst, src, Simd::splat(ctx.const_alpha_q))
        }
        BlendMode::General => blend_core::<L, false, false>(
            dst,
            src,
            Simd::splat(ctx.alpha_acc) + Simd::splat(ctx.alpha_step) * lanes,
        ),
    };
    store_packed(dst, packed);
    mask_bits(fallback)
}

/// World perspective kernel over one full lane block. Depth tests
/// LESS strictly against the stored f32 depth and writes only
/// passing lanes. The full-width store carries the loaded values
/// for rejected lanes. Returns the fallback mask (depth tie band
/// or color guard band); flagged lanes are redone by the caller
/// through the scalar f64 reference.
#[inline(always)]
pub(crate) fn world_kernel<const L: usize>(
    dst: &mut [u8],
    depth: &mut [f32],
    ctx: &WorldCtx,
) -> u32 {
    let lanes = Simd::<f32, L>::from_array(core::array::from_fn(|i| i as f32));
    let iw = Simd::splat(ctx.acc_iw) + Simd::splat(ctx.step_iw) * lanes;
    // One reciprocal feeds every channel. The rounding difference
    // against per-channel division is about 1e-7 relative, far
    // inside the color guard band.
    let inv_iw = Simd::splat(1.) / iw;
    let mut src = [Simd::<i32, L>::splat(0); 3];
    for c in 0..3 {
        let straight = (Simd::splat(ctx.acc_cw[c]) + Simd::splat(ctx.step_cw[c]) * lanes) * inv_iw;
        let straight = straight
            .simd_max(Simd::splat(0.))
            .simd_min(Simd::splat(255.));
        // SAFETY: the clamp above bounds every lane to [0, 255], so
        // the scaled value stays inside the i32 conversion range
        // and the truncating cast is exact in range.
        src[c] = unsafe { (straight * Simd::splat(65_536.) + Simd::splat(0.5)).to_int_unchecked() };
    }
    // acc_cw rides in byte units, so the alpha lane needs its
    // 255 scale removed before the [0, 1] clamp.
    let alpha01 = ((Simd::splat(ctx.acc_cw[3]) + Simd::splat(ctx.step_cw[3]) * lanes) * inv_iw
        / Simd::splat(255.))
    .simd_max(Simd::splat(0.))
    .simd_min(Simd::splat(1.));
    let (alpha_q, premultiplied, opaque) = match ctx.blend {
        BlendMode::Opaque => (Simd::splat(1 << 24), true, true),
        BlendMode::ConstAlpha => {
            // Premultiply in kernel by the shared alpha. src lanes
            // hold straight Q16 bytes in [0, 255 << 16], so the i64
            // product cannot overflow.
            let factor = Simd::<i64, L>::splat(i64::from(ctx.const_alpha_q));
            for lane_src in &mut src {
                *lane_src = (((*lane_src).cast::<i64>() * factor) >> 24).cast::<i32>();
            }
            (Simd::splat(ctx.const_alpha_q), true, false)
        }
        BlendMode::General => {
            // SAFETY: alpha01 is clamped to [0, 1] above, so the
            // scaled value stays inside the i32 conversion range.
            let q: Simd<i32, L> = unsafe {
                (alpha01 * Simd::splat(16_777_216.) + Simd::splat(0.5)).to_int_unchecked()
            };
            (q, false, false)
        }
    };
    // Depth candidates are evaluated in f64 pairs and narrowed
    // to f32, matching the scalar reference depth (the f32 cast
    // of its f64 affine candidate) up to carried-weight rounding
    // far below the tie band. Storing a stepped f32 candidate
    // instead could round up past the reference depth and let
    // an identical later fragment through the tie fallback.
    let mut depth_arr = [0f32; L];
    let mut pair = 0usize;
    while pair < L {
        let lane_pair = Simd::<f64, 2>::from_array([pair as f64, (pair + 1) as f64]);
        let narrowed: Simd<f32, 2> =
            (Simd::splat(ctx.acc_zw) + Simd::splat(ctx.step_zw) * lane_pair).cast::<f32>();
        let values = narrowed.to_array();
        depth_arr[pair] = values[0];
        depth_arr[pair + 1] = values[1];
        pair += 2;
    }
    let candidate = Simd::<f32, L>::from_array(depth_arr);
    let stored = Simd::<f32, L>::from_array(core::array::from_fn(|i| depth[i]));
    let pass = candidate.simd_lt(stored)
        & candidate.simd_ge(Simd::splat(0.))
        & candidate.simd_le(Simd::splat(1.));
    let eps = Simd::splat(1e-5f32);
    let diff = candidate - stored;
    let tie = candidate.simd_eq(stored)
        | (diff.simd_lt(eps) & Simd::splat(-1e-5f32).simd_lt(diff))
        | (candidate.simd_gt(Simd::splat(-1e-5f32)) & candidate.simd_lt(eps))
        | ((Simd::splat(1.) - candidate).simd_gt(Simd::splat(-1e-5f32))
            & (Simd::splat(1.) - candidate).simd_lt(eps))
        | iw.simd_le(Simd::splat(0.));
    let (blended, color_fallback) = match (premultiplied, opaque) {
        (true, true) => blend_core::<L, true, true>(dst, src, alpha_q),
        (true, false) => blend_core::<L, true, false>(dst, src, alpha_q),
        _ => blend_core::<L, false, false>(dst, src, alpha_q),
    };
    let packed_dst = load_packed(dst);
    store_packed(dst, pass.select(blended, packed_dst));
    let kept_depth = pass.select(candidate, stored);
    depth.copy_from_slice(&kept_depth.to_array());
    mask_bits(tie | color_fallback)
}

#[cfg(all(target_arch = "x86_64", any(feature = "std", target_feature = "avx2")))]
#[target_feature(enable = "avx2")]
unsafe fn flat_kernel_avx2(dst: &mut [u8], ctx: &FlatCtx) -> u32 {
    flat_kernel::<8>(dst, ctx)
}

#[cfg(all(
    target_arch = "x86_64",
    any(feature = "std", target_feature = "avx512f")
))]
#[target_feature(enable = "avx512f")]
unsafe fn flat_kernel_avx512(dst: &mut [u8], ctx: &FlatCtx) -> u32 {
    flat_kernel::<16>(dst, ctx)
}

#[cfg(all(target_arch = "x86_64", any(feature = "std", target_feature = "avx2")))]
#[target_feature(enable = "avx2")]
unsafe fn world_kernel_avx2(dst: &mut [u8], depth: &mut [f32], ctx: &WorldCtx) -> u32 {
    world_kernel::<8>(dst, depth, ctx)
}

#[cfg(all(
    target_arch = "x86_64",
    any(feature = "std", target_feature = "avx512f")
))]
#[target_feature(enable = "avx512f")]
unsafe fn world_kernel_avx512(dst: &mut [u8], depth: &mut [f32], ctx: &WorldCtx) -> u32 {
    world_kernel::<16>(dst, depth, ctx)
}

/// Pick the lane width for this process or target.
pub(crate) fn pick_lanes() -> u8 {
    #[cfg(all(target_arch = "x86_64", feature = "std"))]
    {
        if is_x86_feature_detected!("avx512f") {
            16
        } else if is_x86_feature_detected!("avx2") {
            8
        } else {
            4
        }
    }
    #[cfg(not(all(target_arch = "x86_64", feature = "std")))]
    {
        if cfg!(target_feature = "avx512f") {
            16
        } else if cfg!(target_feature = "avx2") {
            8
        } else {
            4
        }
    }
}

/// Width-selected flat block. The const comparisons fold away in
/// each generic instantiation.
#[inline(always)]
pub(crate) fn flat_block_for<const L: usize>(dst: &mut [u8], ctx: &FlatCtx) -> u32 {
    if L >= 16 {
        flat_block_w16(dst, ctx)
    } else if L >= 8 {
        flat_block_w8(dst, ctx)
    } else {
        flat_block_w4(dst, ctx)
    }
}

#[inline(always)]
pub(crate) fn world_block_for<const L: usize>(
    dst: &mut [u8],
    depth: &mut [f32],
    ctx: &WorldCtx,
) -> u32 {
    if L >= 16 {
        world_block_w16(dst, depth, ctx)
    } else if L >= 8 {
        world_block_w8(dst, depth, ctx)
    } else {
        world_block_w4(dst, depth, ctx)
    }
}

pub(crate) fn flat_block_w4(dst: &mut [u8], ctx: &FlatCtx) -> u32 {
    flat_kernel::<4>(dst, ctx)
}

pub(crate) fn flat_block_w8(dst: &mut [u8], ctx: &FlatCtx) -> u32 {
    #[cfg(all(target_arch = "x86_64", feature = "std"))]
    if is_x86_feature_detected!("avx2") {
        // SAFETY: the AVX2 check above just passed on this process.
        return unsafe { flat_kernel_avx2(dst, ctx) };
    }
    #[cfg(all(target_arch = "x86_64", not(feature = "std"), target_feature = "avx2"))]
    {
        // SAFETY: the compiler enabled AVX2 for this target, so the
        // instructions in the AVX2 instantiation are valid here.
        return unsafe { flat_kernel_avx2(dst, ctx) };
    }
    flat_kernel::<8>(dst, ctx)
}

pub(crate) fn flat_block_w16(dst: &mut [u8], ctx: &FlatCtx) -> u32 {
    #[cfg(all(target_arch = "x86_64", feature = "std"))]
    if is_x86_feature_detected!("avx512f") {
        // SAFETY: the AVX-512F check above just passed on this process.
        return unsafe { flat_kernel_avx512(dst, ctx) };
    }
    #[cfg(all(
        target_arch = "x86_64",
        not(feature = "std"),
        target_feature = "avx512f"
    ))]
    {
        // SAFETY: the compiler enabled AVX-512F for this target.
        return unsafe { flat_kernel_avx512(dst, ctx) };
    }
    flat_kernel::<16>(dst, ctx)
}

pub(crate) fn world_block_w4(dst: &mut [u8], depth: &mut [f32], ctx: &WorldCtx) -> u32 {
    world_kernel::<4>(dst, depth, ctx)
}

pub(crate) fn world_block_w8(dst: &mut [u8], depth: &mut [f32], ctx: &WorldCtx) -> u32 {
    #[cfg(all(target_arch = "x86_64", feature = "std"))]
    if is_x86_feature_detected!("avx2") {
        // SAFETY: the AVX2 check above just passed on this process.
        return unsafe { world_kernel_avx2(dst, depth, ctx) };
    }
    #[cfg(all(target_arch = "x86_64", not(feature = "std"), target_feature = "avx2"))]
    {
        // SAFETY: the compiler enabled AVX2 for this target.
        return unsafe { world_kernel_avx2(dst, depth, ctx) };
    }
    world_kernel::<8>(dst, depth, ctx)
}

pub(crate) fn world_block_w16(dst: &mut [u8], depth: &mut [f32], ctx: &WorldCtx) -> u32 {
    #[cfg(all(target_arch = "x86_64", feature = "std"))]
    if is_x86_feature_detected!("avx512f") {
        // SAFETY: the AVX-512F check above just passed on this process.
        return unsafe { world_kernel_avx512(dst, depth, ctx) };
    }
    #[cfg(all(
        target_arch = "x86_64",
        not(feature = "std"),
        target_feature = "avx512f"
    ))]
    {
        // SAFETY: the compiler enabled AVX-512F for this target.
        return unsafe { world_kernel_avx512(dst, depth, ctx) };
    }
    world_kernel::<16>(dst, depth, ctx)
}

/// One projected vertex: screen position in pixels, inverse clip
/// w, and Vulkan NDC depth.
pub(crate) struct Projected {
    pub(crate) screen: [f64; 2],
    pub(crate) inv_w: f64,
    pub(crate) depth: f64,
}

/// How world vertices reach clip space.
#[derive(Clone, Copy)]
pub(crate) enum Projection {
    Camera(Camera),
    #[cfg(feature = "mesh3d")]
    View(Transform3D),
}

impl Projection {
    pub(crate) fn stamp(&self) -> ProjStamp {
        match self {
            Self::Camera(camera) => ProjStamp::new(
                0,
                &[camera.distance.to_bits(), camera.pitch_degrees.to_bits()],
            ),
            #[cfg(feature = "mesh3d")]
            Self::View(view) => {
                let mut values = [0u32; 16];
                for (i, column) in view.columns().iter().enumerate() {
                    for (j, value) in column.iter().enumerate() {
                        values[i * 4 + j] = value.to_bits();
                    }
                }
                ProjStamp::new(1, &values)
            }
        }
    }
}

/// Project one vertex. Returns `None` when the vertex sits behind
/// the camera plane (`w <= 0`), when any clip component is not
/// finite, or when the target has a zero dimension. The caller
/// pairs the result with the vertex color.
pub(crate) fn project_vertex(
    projection: &Projection,
    width: u32,
    height: u32,
    position: [f32; 3],
) -> Option<Projected> {
    if width == 0 || height == 0 {
        return None;
    }
    let matrix = match projection {
        Projection::Camera(camera) => crate::perspective_matrix(width, height, *camera),
        #[cfg(feature = "mesh3d")]
        Projection::View(view) => crate::projected_matrix(width, height, view),
    };
    project_with_matrix(&matrix, width, height, position)
}

/// Project one vertex through a composed matrix. The matrix
/// entries are f32 (composed on the CPU side exactly as the
/// Vulkan pipelines compose them), the vertex transform itself
/// runs in f64.
pub(crate) fn project_with_matrix(
    matrix: &[[f32; 4]; 4],
    width: u32,
    height: u32,
    position: [f32; 3],
) -> Option<Projected> {
    if width == 0 || height == 0 {
        return None;
    }
    let point = [
        f64::from(position[0]),
        f64::from(position[1]),
        f64::from(position[2]),
        1.,
    ];
    let mut clip = [0f64; 4];
    for row in 0..4 {
        clip[row] = (0..4)
            .map(|col| f64::from(matrix[col][row]) * point[col])
            .sum();
    }
    let w = clip[3];
    if !w.is_finite() || w <= 0. || !clip[..3].iter().all(|v| v.is_finite()) {
        return None;
    }
    let ndc = [clip[0] / w, clip[1] / w, clip[2] / w];
    if !ndc.iter().all(|v| v.is_finite()) {
        return None;
    }
    Some(Projected {
        screen: [
            (ndc[0] * 0.5 + 0.5) * f64::from(width),
            (ndc[1] * 0.5 + 0.5) * f64::from(height),
        ],
        inv_w: 1. / w,
        depth: ndc[2],
    })
}

/// Straight f64 color of one vertex, the same conversion the flat
/// scalar path applies to packed bytes.
pub(crate) fn color01(color: Color) -> [f64; 4] {
    core::array::from_fn(|i| f64::from(f32::from(color[i]) / 255.))
}

/// Retained plan cache capacity in entries. Compositions draw a
/// handful of retained batches per frame in practice. Four entries
/// keep alternating batches resident; more than that falls back to
/// rebuilding, which stays correct and allocates only on a miss.
const PLAN_CACHE_ENTRIES: usize = 4;

impl Target<'_> {
    #[cfg(feature = "soft")]
    fn kernel_width(&self) -> u8 {
        #[cfg(test)]
        if let Some(lanes) = self.lanes_override {
            return lanes;
        }
        crate::soft::pick_lanes()
    }

    /// Try the slim-plan kernel for one general triangle. The
    /// batch guard is monotonic: the first triangle whose plan
    /// fails turns the rest of the batch scalar. Triangles that
    /// already drew passed their own plan proofs.
    #[cfg(feature = "soft")]
    pub(crate) fn try_rasterize_soft(&mut self, span: &Span) -> bool {
        #[cfg(test)]
        if self.skip_simd {
            return false;
        }
        if !self.simd_batch_ok || span.uniform_color.is_some() {
            return false;
        }
        if span.x_end - span.x_start < 16 {
            return false;
        }
        let xs = [span.tri[0].x, span.tri[1].x, span.tri[2].x];
        let ys = [span.tri[0].y, span.tri[1].y, span.tri[2].y];
        let colors = [span.tri[0].color, span.tri[1].color, span.tri[2].color];
        match crate::soft::SlimTri::try_new(xs, ys, colors, self.width, self.height) {
            crate::soft::Build::Plan(plan) => {
                match self.kernel_width() {
                    8 => self.rasterize_soft_flat::<8>(&span.tri, &plan),
                    16 => self.rasterize_soft_flat::<16>(&span.tri, &plan),
                    _ => self.rasterize_soft_flat::<4>(&span.tri, &plan),
                }
                true
            }
            crate::soft::Build::Skip => false,
            crate::soft::Build::Ineligible => {
                self.simd_batch_ok = false;
                false
            }
        }
    }

    #[cfg(feature = "soft")]
    fn soft_pixel(&mut self, tri: &[Node; 3], top_left: &[bool; 3], area: f64, x: u32, y: u32) {
        let px = f64::from(x) + 0.5;
        let py = f64::from(y) + 0.5;
        if let Some(w) = covered_weights(&tri[0], &tri[1], &tri[2], top_left, px, py) {
            let index = y as usize * self.stride + x as usize * 4;
            self.blend_gradient_at(index, w, area, [&tri[0], &tri[1], &tri[2]]);
        }
    }

    #[cfg(feature = "soft")]
    fn rasterize_soft_flat<const L: usize>(
        &mut self,
        tri: &[Node; 3],
        plan: &crate::soft::SlimTri,
    ) {
        let top_left = plan.top_left();
        let area = plan.area();
        let premultiply = plan.premultiply();
        // Narrow triangles: per-row span setup costs more than the
        // scalar scan over the bounding box, and the scalar path
        // is exact, so small triangles skip the kernel machinery.
        if plan.x_end() - plan.x_start() < 32 {
            for y in plan.y_start()..plan.y_end() {
                for x in plan.x_start()..plan.x_end() {
                    self.soft_pixel(tri, &top_left, area, x, y);
                }
            }
            return;
        }
        let step_w_y = [
            plan.xs()[2] - plan.xs()[1],
            plan.xs()[0] - plan.xs()[2],
            plan.xs()[1] - plan.xs()[0],
        ];
        let mut w0 = weights_at(
            plan.xs(),
            plan.ys(),
            f64::from(plan.x_start()) + 0.5,
            f64::from(plan.y_start()) + 0.5,
        );
        for y in plan.y_start()..plan.y_end() {
            let py = f64::from(y) + 0.5;
            if (y - plan.y_start()) % 256 == 0 {
                w0 = weights_at(plan.xs(), plan.ys(), f64::from(plan.x_start()) + 0.5, py);
            }
            let (outer_first, first, last, outer_last) = interior_span(
                plan.step_w_x(),
                plan.inv_step_w_x(),
                plan.guard_eps(),
                plan.x_start(),
                plan.x_end(),
                &w0,
            );
            let row_w0 = w0;
            for i in 0..3 {
                w0[i] += step_w_y[i];
            }
            // Resync state walks the row left to right across all
            // three segments. Starting it 128 pixels behind the
            // row forces a direct evaluation before the first use.
            let mut resync_x: i64 = i64::from(outer_first) - 128;
            let mut acc = [0i32; 3];
            let mut alpha_acc = 0i32;
            for x in outer_first..first {
                self.soft_fringe(
                    tri,
                    &top_left,
                    area,
                    plan,
                    premultiply,
                    py,
                    y,
                    x,
                    &mut acc,
                    &mut alpha_acc,
                    &mut resync_x,
                    row_w0,
                    plan.x_start(),
                );
            }
            let mut x = first;
            while x < last {
                if i64::from(x) - resync_x >= 128 {
                    let dxw = f64::from(x - plan.x_start());
                    let w_at = core::array::from_fn(|i| row_w0[i] + plan.step_w_x()[i] * dxw);
                    let src = src_from_weights(w_at, area, [&tri[0], &tri[1], &tri[2]]);
                    for c in 0..3 {
                        acc[c] = (src[c] * premultiply * 255. * 65_536.).round() as i32;
                    }
                    alpha_acc = (src[3] * 16_777_216.).round() as i32;
                    resync_x = i64::from(x);
                }
                if last - x < L as u32 {
                    break;
                }
                let dx = i64::from(x) - resync_x;
                let mut acc_block = [0i32; 4];
                for c in 0..3 {
                    let value = i64::from(acc[c]) + i64::from(plan.step_q()[c]) * dx;
                    acc_block[c] = value.clamp(-(255 << 16), 2 * (255 << 16)) as i32;
                }
                let alpha_value = i64::from(alpha_acc) + i64::from(plan.alpha_step_q()) * dx;
                let ctx = crate::soft::FlatCtx {
                    acc: acc_block,
                    step: plan.step_q(),
                    alpha_acc: alpha_value.clamp(0, 1 << 24) as i32,
                    alpha_step: plan.alpha_step_q(),
                    blend: plan.blend(),
                    const_alpha_q: plan.const_alpha_q(),
                };
                let base = y as usize * self.stride + x as usize * 4;
                let mut saved = [0u8; 64];
                saved[..L * 4].copy_from_slice(&self.pixels[base..base + L * 4]);
                let fallback =
                    crate::soft::flat_block_for::<L>(&mut self.pixels[base..base + L * 4], &ctx);
                if fallback != 0 {
                    for lane in 0..L {
                        if (fallback >> lane) & 1 == 1 {
                            let lane_x = x + lane as u32;
                            let index = y as usize * self.stride + lane_x as usize * 4;
                            self.pixels[index..index + 4]
                                .copy_from_slice(&saved[lane * 4..lane * 4 + 4]);
                            let (w, _) = direct_at(
                                &tri[0],
                                &tri[1],
                                &tri[2],
                                f64::from(lane_x) + 0.5,
                                py,
                                area,
                            );
                            let pixel =
                                &mut self.pixels[index..index + 4].as_chunks_mut::<4>().0[0];
                            blend_gradient_pixel(pixel, w, area, [&tri[0], &tri[1], &tri[2]]);
                        }
                    }
                }
                x += L as u32;
            }
            for lane_x in x..outer_last {
                self.soft_fringe(
                    tri,
                    &top_left,
                    area,
                    plan,
                    premultiply,
                    py,
                    y,
                    lane_x,
                    &mut acc,
                    &mut alpha_acc,
                    &mut resync_x,
                    row_w0,
                    plan.x_start(),
                );
            }
        }
    }

    /// One fringe or tail pixel on the fixed-point accumulator
    /// path. Coverage still comes from the exact f64 edge
    /// functions. The blend mirrors the kernel in scalar form and
    /// falls back to direct f64 inside the guard band.
    #[cfg(feature = "soft")]
    #[allow(clippy::too_many_arguments)]
    fn soft_fringe(
        &mut self,
        tri: &[Node; 3],
        top_left: &[bool; 3],
        area: f64,
        plan: &crate::soft::SlimTri,
        premultiply: f64,
        py: f64,
        y: u32,
        x: u32,
        acc: &mut [i32; 3],
        alpha_acc: &mut i32,
        resync_x: &mut i64,
        row_w0: [f64; 3],
        x_start: u32,
    ) {
        let px = f64::from(x) + 0.5;
        if covered_weights(&tri[0], &tri[1], &tri[2], top_left, px, py).is_none() {
            return;
        }
        if i64::from(x) - *resync_x >= 128 {
            let dxw = f64::from(x - x_start);
            let w_at = core::array::from_fn(|i| row_w0[i] + plan.step_w_x()[i] * dxw);
            let src = src_from_weights(w_at, area, [&tri[0], &tri[1], &tri[2]]);
            for c in 0..3 {
                acc[c] = (src[c] * premultiply * 255. * 65_536.).round() as i32;
            }
            *alpha_acc = (src[3] * 16_777_216.).round() as i32;
            *resync_x = i64::from(x);
        }
        let dx = i64::from(x) - *resync_x;
        let mut src = [0i32; 3];
        for c in 0..3 {
            let value = i64::from(acc[c]) + i64::from(plan.step_q()[c]) * dx;
            src[c] = value.clamp(-(255 << 16), 2 * (255 << 16)) as i32;
        }
        let alpha_value = i64::from(*alpha_acc) + i64::from(plan.alpha_step_q()) * dx;
        let alpha_block = alpha_value.clamp(0, 1 << 24) as i32;
        let index = y as usize * self.stride + x as usize * 4;
        let pixel = &mut self.pixels[index..index + 4].as_chunks_mut::<4>().0[0];
        if crate::soft::blend_pixel_fixed(
            pixel,
            src,
            alpha_block,
            plan.blend(),
            plan.const_alpha_q(),
        ) {
            let (w, _) = direct_at(&tri[0], &tri[1], &tri[2], px, py, area);
            blend_gradient_pixel(pixel, w, area, [&tri[0], &tri[1], &tri[2]]);
        }
    }

    /// Retained flat stream. A cache hit replays the saved plans.
    /// A miss builds plans for the whole batch first. A batch with
    /// a rect pair or a Z-crossing triangle stays dynamic, so those
    /// paths keep their specialized handling. A plan-ineligible
    /// triangle replays through the scalar path from its stored
    /// vertices. Building allocates the snapshot and the plan list
    /// once; replay allocates nothing.
    #[cfg(feature = "soft")]
    pub(crate) fn try_stream_flat(&mut self, batch: &Batch) -> bool {
        #[cfg(test)]
        if self.skip_simd {
            return false;
        }
        if !batch.retained() {
            return false;
        }
        let found = self.cache.iter().position(|entry| {
            matches!(entry.kind, crate::soft::CacheKind::Flat(_))
                && entry.width == self.width
                && entry.height == self.height
                && vertices_bit_eq(&entry.snapshot, batch.vertices())
        });
        let index = match found {
            Some(index) => index,
            None => {
                let Some(plans) = self.build_flat_stream(batch) else {
                    return false;
                };
                let mut snapshot = Vec::new();
                if reserve_exact(&mut snapshot, batch.vertices().len()).is_err() {
                    return false;
                }
                snapshot.extend_from_slice(batch.vertices());
                self.cache.insert(
                    0,
                    crate::soft::PlanCache {
                        snapshot,
                        width: self.width,
                        height: self.height,
                        kind: crate::soft::CacheKind::Flat(plans),
                    },
                );
                self.cache.truncate(PLAN_CACHE_ENTRIES);
                0
            }
        };
        let count = match &self.cache[index].kind {
            crate::soft::CacheKind::Flat(plans) => plans.len(),
            crate::soft::CacheKind::World { .. } => return false,
        };
        for entry_index in 0..count {
            let plan = match &self.cache[index].kind {
                crate::soft::CacheKind::Flat(plans) => plans[entry_index],
                crate::soft::CacheKind::World { .. } => return false,
            };
            match plan {
                Some(crate::soft::FlatEntry::Plan(plan)) => {
                    let tri = plan_nodes(&plan);
                    match self.kernel_width() {
                        8 => self.rasterize_soft_flat::<8>(&tri, &plan),
                        16 => self.rasterize_soft_flat::<16>(&tri, &plan),
                        _ => self.rasterize_soft_flat::<4>(&tri, &plan),
                    }
                }
                Some(crate::soft::FlatEntry::Scalar(verts)) => {
                    self.draw_triangle_z::<false>(&verts);
                }
                None => {}
            }
        }
        true
    }

    #[cfg(feature = "soft")]
    fn build_flat_stream(&self, batch: &Batch) -> Option<Vec<Option<crate::soft::FlatEntry>>> {
        use crate::soft::{Build, SlimTri};
        let triangles = batch.vertices().as_chunks::<3>().0;
        // Eligibility first, before allocating. Rect pairs keep
        // their faster span path and Z-crossing triangles keep the
        // scalar clip path, so either one keeps the whole batch
        // dynamic. Checking here keeps repeated draws of such a
        // retained batch allocation-free.
        let mut scan = 0;
        while scan < triangles.len() {
            if scan + 1 < triangles.len()
                && rect_span_z::<false>(
                    &triangles[scan],
                    &triangles[scan + 1],
                    self.width,
                    self.height,
                )
                .is_some()
            {
                return None;
            }
            if triangles[scan]
                .iter()
                .any(|v| v.position[2] < -1. || v.position[2] > 1.)
            {
                return None;
            }
            scan += 1;
        }
        let mut plans = Vec::new();
        reserve_exact(&mut plans, triangles.len()).ok()?;
        let mut index = 0;
        while index < triangles.len() {
            let tri = &triangles[index];
            let positions = [tri[0].position, tri[1].position, tri[2].position];
            if !positions.iter().all(|p| p.iter().all(|v| v.is_finite())) {
                plans.push(None);
                index += 1;
                continue;
            }
            let xs = [
                f64::from(positions[0][0]),
                f64::from(positions[1][0]),
                f64::from(positions[2][0]),
            ];
            let ys = [
                f64::from(positions[0][1]),
                f64::from(positions[1][1]),
                f64::from(positions[2][1]),
            ];
            let min_x = xs.iter().copied().fold(f64::INFINITY, f64::min);
            let max_x = xs.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            let min_y = ys.iter().copied().fold(f64::INFINITY, f64::min);
            let max_y = ys.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            if max_x < 0.5
                || min_x > f64::from(self.width) - 0.5
                || max_y < 0.5
                || min_y > f64::from(self.height) - 0.5
            {
                plans.push(None);
                index += 1;
                continue;
            }
            let colors = core::array::from_fn(|i| tri[i].color.map(|c| f32::from(c) / 255.));
            match SlimTri::try_new(xs, ys, colors, self.width, self.height) {
                Build::Plan(plan) => plans.push(Some(crate::soft::FlatEntry::Plan(plan))),
                Build::Skip => plans.push(None),
                Build::Ineligible => plans.push(Some(crate::soft::FlatEntry::Scalar(*tri))),
            }
            index += 1;
        }
        Some(plans)
    }

    #[cfg(feature = "soft")]
    pub(crate) fn ensure_depth(&mut self) -> DrawResult {
        let count = (self.width as usize)
            .checked_mul(self.height as usize)
            .ok_or(Error::CapacityOverflow)?;
        if self.depth.len() != count {
            if count > self.depth.len() {
                reserve_exact(self.depth, count - self.depth.len())?;
            }
            self.depth.resize(count, 1.);
        }
        Ok(())
    }

    #[cfg(feature = "soft")]
    pub(crate) fn draw_world_batch(&mut self, batch: &Batch, proj: &crate::soft::Projection) {
        self.simd_batch_ok = true;
        let stamp = proj.stamp();
        #[cfg(test)]
        let skip = self.skip_simd;
        #[cfg(not(test))]
        let skip = false;
        if batch.retained() && !skip {
            let found = self.cache.iter().position(|entry| match &entry.kind {
                crate::soft::CacheKind::World {
                    stamp: cached,
                    plans: _,
                } => {
                    entry.width == self.width
                        && entry.height == self.height
                        && *cached == stamp
                        && vertices_bit_eq(&entry.snapshot, batch.vertices())
                }
                crate::soft::CacheKind::Flat(_) => false,
            });
            let index = match found {
                Some(index) => Some(index),
                None => match self.build_world_stream(batch, proj) {
                    Some(plans) => {
                        let mut snapshot = Vec::new();
                        if reserve_exact(&mut snapshot, batch.vertices().len()).is_ok() {
                            snapshot.extend_from_slice(batch.vertices());
                            self.cache.insert(
                                0,
                                crate::soft::PlanCache {
                                    snapshot,
                                    width: self.width,
                                    height: self.height,
                                    kind: crate::soft::CacheKind::World { stamp, plans },
                                },
                            );
                            self.cache.truncate(PLAN_CACHE_ENTRIES);
                            Some(0)
                        } else {
                            None
                        }
                    }
                    None => None,
                },
            };
            if let Some(index) = index {
                self.stream_world(index);
                return;
            }
        }
        for tri in batch.vertices().as_chunks::<3>().0 {
            self.draw_world_triangle(tri, proj);
        }
    }

    #[cfg(feature = "soft")]
    fn stream_world(&mut self, cache_index: usize) {
        let count = match &self.cache[cache_index].kind {
            crate::soft::CacheKind::World { plans, .. } => plans.len(),
            crate::soft::CacheKind::Flat(_) => return,
        };
        for index in 0..count {
            let plan = match &self.cache[cache_index].kind {
                crate::soft::CacheKind::World { plans, .. } => plans[index],
                crate::soft::CacheKind::Flat(_) => return,
            };
            match plan {
                Some(crate::soft::WorldEntry::Plan(plan)) => {
                    let area_px = (plan.x_end() - plan.x_start()) as u64
                        * (plan.y_end() - plan.y_start()) as u64;
                    let cand_min = plan
                        .raw()
                        .depth
                        .iter()
                        .copied()
                        .fold(f64::INFINITY, f64::min);
                    if area_px >= 8192
                        && self.depth_rejects_all(
                            plan.x_start(),
                            plan.x_end(),
                            plan.y_start(),
                            plan.y_end(),
                            cand_min,
                        )
                    {
                        continue;
                    }
                    match self.kernel_width() {
                        8 => self.rasterize_world_simd::<8>(&plan),
                        16 => self.rasterize_world_simd::<16>(&plan),
                        _ => self.rasterize_world_simd::<4>(&plan),
                    }
                }
                Some(crate::soft::WorldEntry::Scalar(raw)) => {
                    let (raw, top_left, area) = crate::soft::normalize_world(&raw);
                    self.rasterize_world_scalar(&raw, &top_left, area);
                }
                None => {}
            }
        }
    }

    #[cfg(feature = "soft")]
    fn build_world_stream(
        &self,
        batch: &Batch,
        proj: &crate::soft::Projection,
    ) -> Option<Vec<Option<crate::soft::WorldEntry>>> {
        use crate::soft::{Build, SlimWorldTri};
        let triangles = batch.vertices().as_chunks::<3>().0;
        let mut plans = Vec::new();
        reserve_exact(&mut plans, triangles.len()).ok()?;
        for tri in triangles {
            match project_raw(tri, proj, self.width, self.height) {
                None => plans.push(None),
                Some(raw) => match SlimWorldTri::try_new(&raw, self.width, self.height) {
                    Build::Plan(plan) => plans.push(Some(crate::soft::WorldEntry::Plan(plan))),
                    Build::Skip => plans.push(None),
                    Build::Ineligible => plans.push(Some(crate::soft::WorldEntry::Scalar(raw))),
                },
            }
        }
        Some(plans)
    }

    #[cfg(feature = "soft")]
    /// True when every candidate depth at or past `cand_min`
    /// fails strict LESS against the stored depths over the
    /// bounds, with a margin wider than quantization rounding.
    #[cfg(feature = "soft")]
    fn depth_rejects_all(&self, x0: u32, x1: u32, y0: u32, y1: u32, cand_min: f64) -> bool {
        let limit = (cand_min - 1e-5) as f32;
        let mut stored_max = 0f32;
        for y in y0..y1 {
            let base = y as usize * self.width as usize;
            for &stored in &self.depth[base + x0 as usize..base + x1 as usize] {
                if stored >= limit {
                    // Some pixel can pass. The caller draws.
                    return false;
                }
                if stored > stored_max {
                    stored_max = stored;
                }
            }
        }
        cand_min > f64::from(stored_max) + 1e-5
    }

    fn draw_world_triangle(&mut self, tri: &[Vertex; 3], proj: &crate::soft::Projection) {
        let Some(raw) = project_raw(tri, proj, self.width, self.height) else {
            return;
        };
        self.draw_world_triangle_raw(raw);
    }

    fn draw_world_triangle_raw(&mut self, raw: crate::soft::WorldTriRaw) {
        // Early depth reject for large triangles. Depth is affine
        // over the triangle in screen space, so the vertex depth
        // range bounds every fragment. When that range sits past
        // the farthest stored depth over the bounds by more than
        // the tie margin, no fragment can pass strict LESS and
        // one stored-buffer scan replaces the whole pipeline.
        {
            let xs = [raw.screen[0][0], raw.screen[1][0], raw.screen[2][0]];
            let ys = [raw.screen[0][1], raw.screen[1][1], raw.screen[2][1]];
            let x0 = clamp_floor_u32(xs.iter().copied().fold(f64::INFINITY, f64::min), self.width);
            let x1 = clamp_ceil_u32(
                xs.iter().copied().fold(f64::NEG_INFINITY, f64::max),
                self.width,
            );
            let y0 = clamp_floor_u32(
                ys.iter().copied().fold(f64::INFINITY, f64::min),
                self.height,
            );
            let y1 = clamp_ceil_u32(
                ys.iter().copied().fold(f64::NEG_INFINITY, f64::max),
                self.height,
            );
            let cand_min = raw.depth.iter().copied().fold(f64::INFINITY, f64::min);
            let area_px = (x1 - x0) as u64 * (y1 - y0) as u64;
            if area_px >= 8192 && self.depth_rejects_all(x0, x1, y0, y1, cand_min) {
                return;
            }
        }
        #[cfg(test)]
        let skip = self.skip_simd;
        #[cfg(not(test))]
        let skip = false;
        match crate::soft::SlimWorldTri::try_new(&raw, self.width, self.height) {
            crate::soft::Build::Plan(plan) => {
                if self.simd_batch_ok && !skip {
                    match self.kernel_width() {
                        8 => self.rasterize_world_simd::<8>(&plan),
                        16 => self.rasterize_world_simd::<16>(&plan),
                        _ => self.rasterize_world_simd::<4>(&plan),
                    }
                } else {
                    let (raw, top_left, area) = crate::soft::normalize_world(plan.raw());
                    self.rasterize_world_scalar(&raw, &top_left, area);
                }
            }
            crate::soft::Build::Skip => {}
            crate::soft::Build::Ineligible => {
                self.simd_batch_ok = false;
                let (raw, top_left, area) = crate::soft::normalize_world(&raw);
                self.rasterize_world_scalar(&raw, &top_left, area);
            }
        }
    }

    #[cfg(feature = "soft")]
    fn rasterize_world_scalar(
        &mut self,
        raw: &crate::soft::WorldTriRaw,
        top_left: &[bool; 3],
        area: f64,
    ) {
        let xs = [raw.screen[0][0], raw.screen[1][0], raw.screen[2][0]];
        let ys = [raw.screen[0][1], raw.screen[1][1], raw.screen[2][1]];
        let x_start = clamp_floor_u32(xs.iter().copied().fold(f64::INFINITY, f64::min), self.width);
        let x_end = clamp_ceil_u32(
            xs.iter().copied().fold(f64::NEG_INFINITY, f64::max),
            self.width,
        );
        let y_start = clamp_floor_u32(
            ys.iter().copied().fold(f64::INFINITY, f64::min),
            self.height,
        );
        let y_end = clamp_ceil_u32(
            ys.iter().copied().fold(f64::NEG_INFINITY, f64::max),
            self.height,
        );
        for y in y_start..y_end {
            for x in x_start..x_end {
                self.world_pixel(raw, top_left, area, x, y);
            }
        }
    }

    #[cfg(feature = "soft")]
    fn world_pixel(
        &mut self,
        raw: &crate::soft::WorldTriRaw,
        top_left: &[bool; 3],
        area: f64,
        x: u32,
        y: u32,
    ) {
        let Some((src, depth)) = crate::soft::eval_world_pixel(
            raw,
            *top_left,
            area,
            f64::from(x) + 0.5,
            f64::from(y) + 0.5,
        ) else {
            return;
        };
        if !(0. ..=1.).contains(&depth) {
            return;
        }
        // Quantize to the stored precision before comparing. An
        // unquantized f64 candidate below a rounded-up stored f32
        // would pass a strict LESS test against an identical
        // fragment, breaking the tie rule.
        let depth32 = depth as f32;
        let depth_index = y as usize * self.width as usize + x as usize;
        if depth32 >= self.depth[depth_index] {
            return;
        }
        let index = y as usize * self.stride + x as usize * 4;
        let pixel = &mut self.pixels[index..index + 4].as_chunks_mut::<4>().0[0];
        crate::soft::blend_src_over(pixel, src);
        self.depth[depth_index] = depth32;
    }

    #[cfg(feature = "soft")]
    fn rasterize_world_simd<const L: usize>(&mut self, plan: &crate::soft::SlimWorldTri) {
        let raw = plan.raw();
        let top_left = plan.top_left();
        let area = plan.area();
        // Very narrow triangles take the exact scalar scan. Per-row
        // span setup would cost more than it saves below one
        // kernel block pair, and the scan stays exact.
        if plan.x_end() - plan.x_start() < 8 {
            for y in plan.y_start()..plan.y_end() {
                for x in plan.x_start()..plan.x_end() {
                    self.world_pixel(raw, &top_left, area, x, y);
                }
            }
            return;
        }
        let step_iw = plan.step_iw_x() as f32;
        let step_zw = plan.step_zw_x();
        let step_cw: [f32; 4] = core::array::from_fn(|c| (plan.step_cw_x()[c] * 255.) as f32);
        let step_w_y = [
            plan.xs()[2] - plan.xs()[1],
            plan.xs()[0] - plan.xs()[2],
            plan.xs()[1] - plan.xs()[0],
        ];
        let mut w0 = weights_at(
            plan.xs(),
            plan.ys(),
            f64::from(plan.x_start()) + 0.5,
            f64::from(plan.y_start()) + 0.5,
        );
        for y in plan.y_start()..plan.y_end() {
            let py = f64::from(y) + 0.5;
            if (y - plan.y_start()) % 256 == 0 {
                w0 = weights_at(plan.xs(), plan.ys(), f64::from(plan.x_start()) + 0.5, py);
            }
            let (outer_first, first, last, outer_last) = interior_span(
                plan.step_w_x(),
                plan.inv_step_w_x(),
                plan.guard_eps(),
                plan.x_start(),
                plan.x_end(),
                &w0,
            );
            let row_w0 = w0;
            for i in 0..3 {
                w0[i] += step_w_y[i];
            }
            let mut resync_x: i64 = i64::from(outer_first) - 128;
            let mut acc_iw = 0f32;
            let mut acc_zw = 0f64;
            let mut acc_cw = [0f32; 4];
            for x in outer_first..first {
                self.world_fringe(
                    plan,
                    py,
                    y,
                    x,
                    step_iw,
                    step_zw,
                    step_cw,
                    &mut acc_iw,
                    &mut acc_zw,
                    &mut acc_cw,
                    &mut resync_x,
                    row_w0,
                    plan.x_start(),
                );
            }
            let mut x = first;
            while x < last {
                if i64::from(x) - resync_x >= 128 {
                    let dxw = f64::from(x - plan.x_start());
                    let w_at = core::array::from_fn(|i| row_w0[i] + plan.step_w_x()[i] * dxw);
                    let (iw, cw, zw) = plan.eval_weights(w_at);
                    acc_iw = iw as f32;
                    acc_zw = zw;
                    for c in 0..4 {
                        acc_cw[c] = (cw[c] * 255.) as f32;
                    }
                    resync_x = i64::from(x);
                }
                if last - x < L as u32 {
                    break;
                }
                let dx = (x as i64 - resync_x) as f32;
                let dx64 = (x as i64 - resync_x) as f64;
                let ctx = crate::soft::WorldCtx {
                    acc_iw: acc_iw + step_iw * dx,
                    step_iw,
                    acc_cw: core::array::from_fn(|c| acc_cw[c] + step_cw[c] * dx),
                    step_cw,
                    acc_zw: acc_zw + step_zw * dx64,
                    step_zw,
                    blend: plan.blend(),
                    const_alpha_q: plan.const_alpha_q(),
                };
                let base = y as usize * self.stride + x as usize * 4;
                let depth_base = y as usize * self.width as usize + x as usize;
                let mut saved = [0u8; 64];
                saved[..L * 4].copy_from_slice(&self.pixels[base..base + L * 4]);
                let mut saved_depth = [0f32; 16];
                saved_depth[..L].copy_from_slice(&self.depth[depth_base..depth_base + L]);
                let fallback = crate::soft::world_block_for::<L>(
                    &mut self.pixels[base..base + L * 4],
                    &mut self.depth[depth_base..depth_base + L],
                    &ctx,
                );
                if fallback != 0 {
                    for lane in 0..L {
                        if (fallback >> lane) & 1 == 1 {
                            let lane_x = x + lane as u32;
                            let index = y as usize * self.stride + lane_x as usize * 4;
                            self.pixels[index..index + 4]
                                .copy_from_slice(&saved[lane * 4..lane * 4 + 4]);
                            self.depth[depth_base + lane] = saved_depth[lane];
                            self.world_pixel(raw, &top_left, area, lane_x, y);
                        }
                    }
                }
                x += L as u32;
            }
            for lane_x in x..outer_last {
                self.world_fringe(
                    plan,
                    py,
                    y,
                    lane_x,
                    step_iw,
                    step_zw,
                    step_cw,
                    &mut acc_iw,
                    &mut acc_zw,
                    &mut acc_cw,
                    &mut resync_x,
                    row_w0,
                    plan.x_start(),
                );
            }
        }
    }

    /// One world fringe or tail pixel on the f32 accumulator path
    /// with the integer blend. Coverage, depth ties and color
    /// guard-band lanes go back to the scalar f64 pixel, so the
    /// stored bytes and depth match the reference exactly.
    #[cfg(feature = "soft")]
    #[allow(clippy::too_many_arguments)]
    fn world_fringe(
        &mut self,
        plan: &crate::soft::SlimWorldTri,
        py: f64,
        y: u32,
        x: u32,
        step_iw: f32,
        step_zw: f64,
        step_cw: [f32; 4],
        acc_iw: &mut f32,
        acc_zw: &mut f64,
        acc_cw: &mut [f32; 4],
        resync_x: &mut i64,
        row_w0: [f64; 3],
        x_start: u32,
    ) {
        let raw = plan.raw();
        let top_left = plan.top_left();
        let area = plan.area();
        let px = f64::from(x) + 0.5;
        let w = crate::soft::weights_at(plan.xs(), plan.ys(), px, py);
        for i in 0..3 {
            if !(w[i] > 0. || (w[i] == 0. && top_left[i])) {
                return;
            }
        }
        if i64::from(x) - *resync_x >= 128 {
            let dxw = f64::from(x - x_start);
            let w_at = core::array::from_fn(|i| row_w0[i] + plan.step_w_x()[i] * dxw);
            let (iw, cw, zw) = plan.eval_weights(w_at);
            *acc_iw = iw as f32;
            *acc_zw = zw;
            for c in 0..4 {
                acc_cw[c] = (cw[c] * 255.) as f32;
            }
            *resync_x = i64::from(x);
        }
        let dx = (i64::from(x) - *resync_x) as f32;
        let iw = *acc_iw + step_iw * dx;
        if !(iw.is_finite() && iw > 0.) {
            self.world_pixel(raw, &top_left, area, x, y);
            return;
        }
        let depth64 = *acc_zw + step_zw * (i64::from(x) - *resync_x) as f64;
        let depth_index = y as usize * self.width as usize + x as usize;
        let stored = self.depth[depth_index];
        let near_tie = (depth64 - f64::from(stored)).abs() <= 1e-5
            || depth64.abs() <= 1e-5
            || (1. - depth64).abs() <= 1e-5;
        if near_tie {
            self.world_pixel(raw, &top_left, area, x, y);
            return;
        }
        if !(0. ..=1.).contains(&depth64) || (depth64 as f32) >= stored {
            return;
        }
        let depth = depth64 as f32;
        let inv_iw = 1. / iw;
        let mut src = [0i32; 3];
        for c in 0..3 {
            let straight = ((acc_cw[c] + step_cw[c] * dx) * inv_iw).clamp(0., 255.);
            src[c] = (straight * 65_536. + 0.5) as i32;
        }
        if plan.blend() == crate::soft::BlendMode::ConstAlpha {
            let factor = i64::from(plan.const_alpha_q());
            for lane_src in &mut src {
                *lane_src = ((i64::from(*lane_src) * factor) >> 24) as i32;
            }
        }
        let alpha01 = (((acc_cw[3] + step_cw[3] * dx) * inv_iw) / 255.).clamp(0., 1.);
        let alpha_q = (alpha01 * 16_777_216. + 0.5) as i32;
        let index = y as usize * self.stride + x as usize * 4;
        let pixel = &mut self.pixels[index..index + 4].as_chunks_mut::<4>().0[0];
        if crate::soft::blend_pixel_fixed(pixel, src, alpha_q, plan.blend(), plan.const_alpha_q()) {
            self.world_pixel(raw, &top_left, area, x, y);
        } else {
            self.depth[depth_index] = depth;
        }
    }

    #[cfg(all(feature = "soft", feature = "mesh3d"))]
    pub(crate) fn draw_indexed_world(
        &mut self,
        mesh: &crate::Mesh,
        instances: &[crate::Transform3D],
        proj: &crate::soft::Projection,
    ) {
        self.simd_batch_ok = true;
        // Compose projection times instance once per instance, as
        // the Vulkan indexed path does, instead of materializing
        // f32 world positions. At large translations the rounded
        // intermediate positions would collapse local geometry
        // before the view could cancel the offset.
        let base = match proj {
            crate::soft::Projection::Camera(camera) => {
                crate::perspective_matrix(self.width, self.height, *camera)
            }
            #[cfg(feature = "mesh3d")]
            crate::soft::Projection::View(view) => {
                crate::projected_matrix(self.width, self.height, view)
            }
        };
        for instance in instances {
            let composed = crate::multiply_matrix(&base, &instance.columns());
            for indices in mesh.indices().as_chunks::<3>().0 {
                let tri = indices.map(|index| mesh.vertices()[index as usize]);
                if let Some(raw) = project_raw_matrix(&composed, &tri, self.width, self.height) {
                    self.draw_world_triangle_raw(raw);
                }
            }
        }
    }

    /// Backdrop with depth: test at the far-plane step below the
    /// clear value without writing depth. When every stored depth
    /// passes, the flat path draws unchanged (an OR-fold over the
    /// depth buffer bits decides). Otherwise pixels test on the
    /// scalar path.
    #[cfg(feature = "soft")]
    pub(crate) fn draw_backdrop(&mut self, batch: &Batch) {
        const BACKDROP_DEPTH: f32 = 65534. / 65535.;
        let passes = self.depth.is_empty()
            || self
                .depth
                .iter()
                .map(|d| d.to_bits())
                .min()
                .is_some_and(|bits| bits > BACKDROP_DEPTH.to_bits());
        if passes {
            self.draw_batch_z::<true>(batch);
            return;
        }
        for tri in batch.vertices().as_chunks::<3>().0 {
            self.draw_backdrop_triangle(tri);
        }
    }

    #[cfg(feature = "soft")]
    fn draw_backdrop_triangle(&mut self, tri: &[Vertex; 3]) {
        // Same f32 step the OR-fold path compares against. An f64
        // literal sits a hair below the f32 value and would let
        // the backdrop overwrite fragments stored exactly at the
        // threshold, breaking the strict tie behavior.
        const BACKDROP_DEPTH: f32 = 65534. / 65535.;
        let flattened = tri.map(|mut vertex| {
            if vertex.position[2].is_finite() {
                vertex.position[2] = 0.;
            }
            vertex
        });
        if !flattened
            .iter()
            .all(|v| v.position.iter().all(|c| c.is_finite()))
        {
            return;
        }
        let (nodes, top_left, area) = ordered_nodes(&flattened);
        if area == 0. {
            return;
        }
        let xs = [nodes[0].x, nodes[1].x, nodes[2].x];
        let ys = [nodes[0].y, nodes[1].y, nodes[2].y];
        let x_start = clamp_floor_u32(xs.iter().copied().fold(f64::INFINITY, f64::min), self.width);
        let x_end = clamp_ceil_u32(
            xs.iter().copied().fold(f64::NEG_INFINITY, f64::max),
            self.width,
        );
        let y_start = clamp_floor_u32(
            ys.iter().copied().fold(f64::INFINITY, f64::min),
            self.height,
        );
        let y_end = clamp_ceil_u32(
            ys.iter().copied().fold(f64::NEG_INFINITY, f64::max),
            self.height,
        );
        for y in y_start..y_end {
            let py = f64::from(y) + 0.5;
            for x in x_start..x_end {
                let depth_index = y as usize * self.width as usize + x as usize;
                if self.depth[depth_index] <= BACKDROP_DEPTH {
                    continue;
                }
                let px = f64::from(x) + 0.5;
                if let Some(w) = covered_weights(&nodes[0], &nodes[1], &nodes[2], &top_left, px, py)
                {
                    let index = y as usize * self.stride + x as usize * 4;
                    self.blend_gradient_at(index, w, area, [&nodes[0], &nodes[1], &nodes[2]]);
                }
            }
        }
    }
}

/// Exact snapshot equality for stream cache keys. Compares bit
/// patterns so NaN-carrying vertices (which the builders skip)
/// still match their snapshot instead of rebuilding every frame.
/// A -0.0 against 0.0 mismatch only rebuilds, which is safe.
#[cfg(feature = "soft")]
fn vertices_bit_eq(a: &[Vertex], b: &[Vertex]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(x, y)| {
            x.color == y.color && x.position.map(f32::to_bits) == y.position.map(f32::to_bits)
        })
}

/// Rebuild scalar nodes from a flat plan for the stream path.
#[cfg(feature = "soft")]
fn plan_nodes(plan: &crate::soft::SlimTri) -> [Node; 3] {
    core::array::from_fn(|i| Node {
        x: plan.xs()[i],
        y: plan.ys()[i],
        z: 0.,
        color: plan.colors()[i],
    })
}

/// Proven interior span of one row for the soft kernels. The
/// caller carries edge weights at the row start across rows by
/// the exact y steps and recomputes them every 256 rows, which
/// bounds the accumulated rounding far below the guard epsilon.
/// Edge weights are affine in x, so the minimum on an interval
/// sits at an end. The returned interior pixels have every edge
/// weight above the guard epsilon at both ends, which proves
/// coverage for the whole span. The outer bounds come from the
/// same crossings at minus the epsilon, so every covered pixel
/// lies inside them. Callers draw fringe pixels inside the outer
/// bounds, outside the interior, with the scalar path.
#[cfg(feature = "soft")]
fn interior_span(
    step_w_x: [f64; 3],
    inv_step_w_x: [f64; 3],
    guard_eps: f64,
    x_start: u32,
    x_end: u32,
    w0: &[f64; 3],
) -> (u32, u32, u32, u32) {
    let start_c = f64::from(x_start) + 0.5;
    let w0 = *w0;
    let mut lower = f64::NEG_INFINITY;
    let mut upper = f64::INFINITY;
    let mut lower_outer = f64::NEG_INFINITY;
    let mut upper_outer = f64::INFINITY;
    for i in 0..3 {
        let step = step_w_x[i];
        if step > 0. {
            lower = lower.max(start_c + (guard_eps - w0[i]) * inv_step_w_x[i]);
            lower_outer = lower_outer.max(start_c + (-guard_eps - w0[i]) * inv_step_w_x[i]);
        } else if step < 0. {
            upper = upper.min(start_c + (guard_eps - w0[i]) * inv_step_w_x[i]);
            upper_outer = upper_outer.min(start_c + (-guard_eps - w0[i]) * inv_step_w_x[i]);
        } else if w0[i] <= -guard_eps {
            return (x_start, x_start, x_start, x_start);
        }
    }
    let ceil_to_end = |value: f64| -> u32 {
        if value.is_nan() || value <= 0. {
            0
        } else if value >= f64::from(x_end) {
            x_end
        } else {
            value.ceil() as u32
        }
    };
    let outer_first = ceil_to_end(lower_outer - 0.5).clamp(x_start, x_end);
    let outer_last = ceil_to_end(upper_outer - 0.5).clamp(x_start, x_end);
    let mut first = ceil_to_end(lower - 0.5).max(x_start);
    let mut last = ceil_to_end(upper - 0.5).min(x_end);
    if first > last {
        return (outer_first, x_start, x_start, outer_last.max(x_start));
    }
    // Ends verify from the row-start weights plus the exact x
    // steps. The accumulated rounding stays orders below the
    // guard epsilon, which carries the same margin proof as the
    // crossing computation itself.
    let above = |x: u32| {
        let dx = f64::from(x - x_start);
        (0..3).all(|i| w0[i] + step_w_x[i] * dx > guard_eps)
    };
    while first < last && !above(first) {
        first += 1;
    }
    while last > first && !above(last - 1) {
        last -= 1;
    }
    if first > last {
        return (outer_first, x_start, x_start, outer_last.max(x_start));
    }
    (outer_first.min(first), first, last, outer_last.max(last))
}

/// Project one batch triangle into the raw world form, or `None`
/// when any vertex sits behind the camera or is not finite.
#[cfg(feature = "soft")]
fn project_raw_matrix(
    matrix: &[[f32; 4]; 4],
    tri: &[Vertex; 3],
    width: u32,
    height: u32,
) -> Option<crate::soft::WorldTriRaw> {
    let mut screen = [[0.; 2]; 3];
    let mut inv_w = [0.; 3];
    let mut depth = [0.; 3];
    let mut colors = [[0.; 4]; 3];
    for i in 0..3 {
        let projected = crate::soft::project_with_matrix(matrix, width, height, tri[i].position)?;
        screen[i] = projected.screen;
        inv_w[i] = projected.inv_w;
        depth[i] = projected.depth;
        colors[i] = crate::soft::color01(tri[i].color);
    }
    Some(crate::soft::WorldTriRaw {
        screen,
        inv_w,
        colors,
        depth,
    })
}

fn project_raw(
    tri: &[Vertex; 3],
    proj: &crate::soft::Projection,
    width: u32,
    height: u32,
) -> Option<crate::soft::WorldTriRaw> {
    let mut screen = [[0.; 2]; 3];
    let mut inv_w = [0.; 3];
    let mut depth = [0.; 3];
    let mut colors = [[0.; 4]; 3];
    for i in 0..3 {
        let projected = crate::soft::project_vertex(proj, width, height, tri[i].position)?;
        screen[i] = projected.screen;
        inv_w[i] = projected.inv_w;
        depth[i] = projected.depth;
        colors[i] = crate::soft::color01(tri[i].color);
    }
    Some(crate::soft::WorldTriRaw {
        screen,
        inv_w,
        colors,
        depth,
    })
}
