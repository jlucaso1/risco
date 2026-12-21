//! Slim triangle plans and their validated constructors.

#[cfg(all(not(feature = "std"), not(test)))]
use crate::float::Float as _;
use crate::offscreen::{clamp_ceil_u32, clamp_floor_u32, edge_xy, top_left_xy, weights_at};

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

/// `f64::round` as i64 without the libm call. The sign-aware
/// half shift matches `round` (half away from zero) for every
/// finite input, and the saturating cast matches at the
/// extremes. Callers check finiteness first, so the NaN case
/// never reaches the cast.
fn round_i64(value: f64) -> i64 {
    if value >= 0. {
        (value + 0.5) as i64
    } else {
        (value - 0.5) as i64
    }
}

/// Per-pixel x gradient of one attribute. One expression shared
/// by the constructor check and [`SlimWorldTri::steps_x`] so the
/// derived value matches the validated one bit for bit.
fn grad_x(values: [f64; 3], step_w_x: [f64; 3], inv_area: f64) -> f64 {
    (0..3).map(|i| values[i] * step_w_x[i]).sum::<f64>() * inv_area
}

/// Outcome of a plan constructor. `Skip` draws exactly what the
/// scalar path draws for a culled or degenerate triangle (nothing).
/// `Ineligible` keeps the whole triangle on the scalar path.
pub(crate) enum Build<T> {
    Plan(T),
    Skip,
    Ineligible,
}

/// Shared ordered geometry for both plan constructors: winding
/// normalization, sliver guard, bounds and edge steps. The flat
/// plan stores its edge steps because the rasterizer asks for
/// them every row. Top-left flags are recomputed from `xs` and
/// `ys` by the accessors that need them.
struct PlanGeometry {
    xs: [f64; 3],
    ys: [f64; 3],
    order: [usize; 3],
    area: f64,
    span_prod: f64,
    x_start: u32,
    x_end: u32,
    y_start: u32,
    y_end: u32,
    step_w_x: [f64; 3],
    inv_step_w_x: [f64; 3],
    guard_eps: f64,
}

fn plan_geometry(xs_in: [f64; 3], ys_in: [f64; 3], width: u32, height: u32) -> Build<PlanGeometry> {
    let signed = edge_xy(xs_in[0], ys_in[0], xs_in[1], ys_in[1], xs_in[2], ys_in[2]);
    if signed == 0. {
        return Build::Skip;
    }
    let order = if signed < 0. { [0, 2, 1] } else { [0, 1, 2] };
    let xs = [xs_in[order[0]], xs_in[order[1]], xs_in[order[2]]];
    let ys = [ys_in[order[0]], ys_in[order[1]], ys_in[order[2]]];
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
    let x_start = clamp_floor_u32(min_x, width);
    let x_end = clamp_ceil_u32(max_x, width);
    let y_start = clamp_floor_u32(min_y, height);
    let y_end = clamp_ceil_u32(max_y, height);
    if x_start >= x_end || y_start >= y_end {
        return Build::Skip;
    }
    let step_w_x = [-(ys[2] - ys[1]), -(ys[0] - ys[2]), -(ys[1] - ys[0])];
    let inv_step_w_x = step_w_x.map(|step| if step == 0. { 0. } else { 1. / step });
    Build::Plan(PlanGeometry {
        xs,
        ys,
        order,
        area,
        span_prod,
        x_start,
        x_end,
        y_start,
        y_end,
        step_w_x,
        inv_step_w_x,
        guard_eps: span_prod * (1. / 1_099_511_627_776.),
    })
}

/// One flat triangle as a slim plan. Fields stay private and the
/// only constructor is [`SlimTri::try_new`], so every value of this
/// type has passed the guards the affine kernel relies on. Area,
/// top-left flags and the shared alpha are derived from the
/// stored ordinates and colors by the accessors, bit for bit, so
/// the plan carries only what derivation cannot recover cheaply:
/// the edge steps the rasterizer asks for every row, the
/// fixed-point steps and the span guard.
#[derive(Clone, Copy)]
pub(crate) struct SlimTri {
    xs: [f64; 3],
    ys: [f64; 3],
    colors: [[f32; 4]; 3],
    guard_eps: f64,
    x_start: u32,
    x_end: u32,
    y_start: u32,
    y_end: u32,
    step_w_x: [f64; 3],
    inv_step_w_x: [f64; 3],
    step_q: [i32; 4],
    alpha_step_q: i32,
    step_q_y: [i32; 4],
    alpha_step_q_y: i32,
    blend: BlendMode,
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
        let geom = match plan_geometry(xs_in, ys_in, width, height) {
            Build::Plan(geom) => geom,
            Build::Skip => return Build::Skip,
            Build::Ineligible => return Build::Ineligible,
        };
        Self::from_geometry(geom, colors_in)
    }

    /// Build a plan from geometry the caller already computed
    /// for the same ordered triangle. The scalar rasterizer
    /// derives area, bounds and span product for its span walk;
    /// feeding those here keeps both paths on bit-identical
    /// geometry (the products and folds run in the same operand
    /// order) without recomputing them. `xs` and `ys` are
    /// winding-ordered, colors already match that order, and
    /// the bounds are the raw clamped bounds before any strip
    /// intersection. The sliver and span-product guards run
    /// here exactly as in `plan_geometry`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn try_new_ordered(
        xs: [f64; 3],
        ys: [f64; 3],
        colors: [[f32; 4]; 3],
        area: f64,
        span_prod: f64,
        x_start: u32,
        x_end: u32,
        y_start: u32,
        y_end: u32,
    ) -> Build<Self> {
        if !xs.iter().chain(&ys).all(|v| v.is_finite())
            || !colors
                .iter()
                .flatten()
                .all(|c| c.is_finite() && (0. ..=1.).contains(c))
        {
            return Build::Skip;
        }
        if !span_prod.is_finite() {
            return Build::Ineligible;
        }
        if area * 16_777_216. < span_prod {
            return Build::Ineligible;
        }
        let step_w_x = [-(ys[2] - ys[1]), -(ys[0] - ys[2]), -(ys[1] - ys[0])];
        let inv_step_w_x = step_w_x.map(|step| if step == 0. { 0. } else { 1. / step });
        let geom = PlanGeometry {
            xs,
            ys,
            order: [0, 1, 2],
            area,
            span_prod,
            x_start,
            x_end,
            y_start,
            y_end,
            step_w_x,
            inv_step_w_x,
            guard_eps: span_prod * (1. / 1_099_511_627_776.),
        };
        Self::from_geometry(geom, colors)
    }

    fn from_geometry(geom: PlanGeometry, colors_in: [[f32; 4]; 3]) -> Build<Self> {
        let PlanGeometry {
            xs,
            ys,
            order,
            area,
            span_prod,
            x_start,
            x_end,
            y_start,
            y_end,
            step_w_x,
            inv_step_w_x,
            guard_eps,
        } = geom;
        let colors = [
            colors_in[order[0]],
            colors_in[order[1]],
            colors_in[order[2]],
        ];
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
        let step_w_y = [xs[2] - xs[1], xs[0] - xs[2], xs[1] - xs[0]];
        let mut step_src_y = [0f64; 4];
        for (i, step) in step_w_y.iter().enumerate() {
            let weight_step = step / area;
            for channel in 0..4 {
                step_src_y[channel] += weight_step * f64::from(colors[i][channel]);
            }
        }
        // Bound each per-pixel fixed-point step to one full byte
        // range. The rasterizer multiplies steps by run lengths
        // in i64 and clamps the lane sums, and this bound keeps
        // every lane sum inside i32 with wide margin. The width
        // bound caps the accumulated step rounding along a row
        // at a quarter byte: each step rounds by at most half a
        // Q16 unit, and the row accumulator resyncs from direct
        // evaluation every 256 rows, so the total drift stays
        // far under the half byte that could move a blended
        // byte by more than the one-step contract allows.
        if x_end - x_start > 32_768 {
            return Build::Ineligible;
        }
        let step_bound = 255 * 65_536;
        let mut step_q = [0i32; 4];
        let mut step_q_y = [0i32; 4];
        for channel in 0..3 {
            let raw = step_src_x[channel] * premultiply * 255. * 65_536.;
            if !raw.is_finite() {
                return Build::Ineligible;
            }
            let value = round_i64(raw);
            if value > i64::from(step_bound) || value < -i64::from(step_bound) {
                return Build::Ineligible;
            }
            step_q[channel] = value as i32;
            let raw_y = step_src_y[channel] * premultiply * 255. * 65_536.;
            if !raw_y.is_finite() {
                return Build::Ineligible;
            }
            let value_y = round_i64(raw_y);
            if value_y > i64::from(step_bound) || value_y < -i64::from(step_bound) {
                return Build::Ineligible;
            }
            step_q_y[channel] = value_y as i32;
        }
        let alpha_step = match blend {
            BlendMode::General => {
                let raw = step_src_x[3] * 16_777_216.;
                if !raw.is_finite() {
                    return Build::Ineligible;
                }
                round_i64(raw)
            }
            _ => 0,
        };
        if !(-16_777_216..=16_777_216).contains(&alpha_step) {
            return Build::Ineligible;
        }
        let alpha_step_y = match blend {
            BlendMode::General => {
                let raw = step_src_y[3] * 16_777_216.;
                if !raw.is_finite() {
                    return Build::Ineligible;
                }
                round_i64(raw)
            }
            _ => 0,
        };
        if !(-16_777_216..=16_777_216).contains(&alpha_step_y) {
            return Build::Ineligible;
        }
        Build::Plan(Self {
            xs,
            ys,
            colors,
            guard_eps,
            x_start,
            x_end,
            y_start,
            y_end,
            step_w_x,
            inv_step_w_x,
            step_q,
            alpha_step_q: alpha_step as i32,
            step_q_y,
            alpha_step_q_y: alpha_step_y as i32,
            blend,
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
        let (xs, ys) = (self.xs, self.ys);
        [
            top_left_xy(xs[1], ys[1], xs[2], ys[2]),
            top_left_xy(xs[2], ys[2], xs[0], ys[0]),
            top_left_xy(xs[0], ys[0], xs[1], ys[1]),
        ]
    }

    pub(crate) fn area(&self) -> f64 {
        edge_xy(
            self.xs[0], self.ys[0], self.xs[1], self.ys[1], self.xs[2], self.ys[2],
        )
        .abs()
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

    pub(crate) fn step_q_y(&self) -> [i32; 4] {
        self.step_q_y
    }

    pub(crate) fn alpha_step_q_y(&self) -> i32 {
        self.alpha_step_q_y
    }

    pub(crate) fn blend(&self) -> BlendMode {
        self.blend
    }

    pub(crate) fn const_alpha_q(&self) -> i32 {
        self.blend.const_alpha_q(self.colors[0][3])
    }

    /// Premultiply factor for accumulator resyncs, matching the
    /// scalar stepped path.
    pub(crate) fn premultiply(&self) -> f64 {
        match self.blend {
            BlendMode::ConstAlpha => f64::from(self.colors[0][3]),
            _ => 1.,
        }
    }
}

/// One projected world triangle before planning. Colors are
/// straight f32 fractions of packed bytes, widened to f64 at
/// evaluation. Depths are Vulkan-style NDC z in `[0, 1]` at the
/// vertices (values outside stay possible and the per-pixel
/// range test discards those fragments).
#[derive(Clone, Copy)]
pub(crate) struct WorldTriRaw {
    pub(crate) screen: [[f64; 2]; 3],
    pub(crate) inv_w: [f64; 3],
    pub(crate) colors: [[f32; 4]; 3],
    pub(crate) depth: [f64; 3],
}

/// Straight f64 fraction of each packed byte, widened from the
/// f32 division the scalar path applies to packed bytes, so a
/// stored byte reconstructs the original f64 bit for bit.
const BYTE_FRACTION: [f64; 256] = {
    let mut table = [0.0; 256];
    let mut i = 0;
    while i < 256 {
        table[i] = (i as f32 / 255.) as f64;
        i += 1;
    }
    table
};

fn byte_fraction(byte: u8) -> f64 {
    BYTE_FRACTION[byte as usize]
}

/// The byte whose f32 fraction is bit-identical to `value`.
/// The rounded product only nominates a candidate; the bit
/// comparison decides, so a miss keeps the triangle scalar.
fn byte_color(value: f32) -> Option<u8> {
    let byte = (value * 255. + 0.5) as u8;
    ((f32::from(byte) / 255.).to_bits() == value.to_bits()).then_some(byte)
}

/// A world triangle as a slim plan with perspective-correct
/// gradients. Same constructor-only invariant as [`SlimTri`].
/// Area, top-left flags and the shared alpha are derived from
/// the stored ordinates and color bytes by the accessors, bit
/// for bit. A shared color is read back from the stored bytes
/// the same way, so no uniform copy rides along.
#[derive(Clone, Copy)]
pub(crate) struct SlimWorldTri {
    xs: [f64; 3],
    ys: [f64; 3],
    inv_w: [f64; 3],
    colors: [[u8; 4]; 3],
    zw: [f64; 3],
    guard_eps: f64,
    x_start: u32,
    x_end: u32,
    y_start: u32,
    y_end: u32,
    /// Per-row attribute steps, premultiplied exactly as the
    /// rasterizer scales them. The attribute anchor at a
    /// segment's 256-row anchor and the span-walk slope and
    /// crossings are derived there from one direct evaluation
    /// of the edge weights at that anchor, with the same
    /// arithmetic the rasterizer's direct seed already used,
    /// so no per-triangle copy of either is stored.
    step_iw_y: f64,
    step_zw_y: f64,
    step_cw_y: [f64; 4],
    blend: BlendMode,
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
        let xs_in = [
            raw_in.screen[0][0],
            raw_in.screen[1][0],
            raw_in.screen[2][0],
        ];
        let ys_in = [
            raw_in.screen[0][1],
            raw_in.screen[1][1],
            raw_in.screen[2][1],
        ];
        let geom = match plan_geometry(xs_in, ys_in, width, height) {
            Build::Plan(geom) => geom,
            Build::Skip => return Build::Skip,
            Build::Ineligible => return Build::Ineligible,
        };
        let PlanGeometry {
            xs,
            ys,
            order,
            area,
            x_start,
            x_end,
            y_start,
            y_end,
            step_w_x,
            guard_eps,
            ..
        } = geom;
        let raw = ordered(raw_in, order);
        // Perspective interpolation is a convex combination with
        // positive weights inside the triangle, so a depth range
        // fully outside [0, 1] at the vertices covers nothing.
        let depth_min = raw.depth.iter().copied().fold(f64::INFINITY, f64::min);
        let depth_max = raw.depth.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        if depth_max < 0. || depth_min > 1. {
            return Build::Skip;
        }
        // The plan stores packed bytes only. A color that is not
        // bit-identical to a byte fraction stays on the scalar
        // path rather than widening the stored form.
        let mut stored_colors = [[0u8; 4]; 3];
        for i in 0..3 {
            for c in 0..4 {
                match byte_color(raw.colors[i][c]) {
                    Some(byte) => stored_colors[i][c] = byte,
                    None => return Build::Ineligible,
                }
            }
        }
        let cw: [[f64; 4]; 3] = core::array::from_fn(|i| {
            core::array::from_fn(|c| f64::from(raw.colors[i][c]) * raw.inv_w[i])
        });
        let zw = raw.depth;
        // One reciprocal feeds every gradient: the rounding
        // difference against per-term division is about 1e-16
        // relative, far inside the color bound and the depth tie
        // band the kernel already absorbs.
        let inv_area = 1. / area;
        let step_iw_x = grad_x(raw.inv_w, step_w_x, inv_area);
        let step_zw_x = grad_x(zw, step_w_x, inv_area);
        let step_cw_x: [f64; 4] = core::array::from_fn(|c| {
            grad_x(core::array::from_fn(|i| cw[i][c]), step_w_x, inv_area)
        });
        let iw_max = raw.inv_w.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let iw_min = raw.inv_w.iter().copied().fold(f64::INFINITY, f64::min);
        // Perspective color steps lose precision when inverse-w
        // values span orders of magnitude: the f32 lane error then
        // escapes the one-step color bound. Reject those plans here;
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
        let alphas = [raw.colors[0][3], raw.colors[1][3], raw.colors[2][3]];
        let (blend, const_alpha) = BlendMode::classify(alphas);
        // Per-row steps, computed once here with the
        // rasterizer's own expressions and operand order and
        // premultiply scaling, so stepping an anchor down from
        // a direct evaluation matches the direct values.
        let premultiply_raster = if blend == BlendMode::ConstAlpha {
            blend.const_alpha_q(const_alpha) as f64 / 16_777_216.
        } else {
            1.
        };
        let step_w_y = [xs[2] - xs[1], xs[0] - xs[2], xs[1] - xs[0]];
        let grad_y = |values: [f64; 3]| (0..3).map(|i| values[i] * step_w_y[i] / area).sum::<f64>();
        let step_iw_y = grad_y(raw.inv_w);
        let step_zw_y = grad_y(raw.depth);
        let mut step_cw_y = core::array::from_fn(|c| grad_y([cw[0][c], cw[1][c], cw[2][c]]));
        for channel in step_cw_y[..3].iter_mut() {
            *channel *= 255. * premultiply_raster;
        }
        Build::Plan(Self {
            xs,
            ys,
            inv_w: raw.inv_w,
            colors: stored_colors,
            zw,
            guard_eps,
            x_start,
            x_end,
            y_start,
            y_end,
            step_iw_y,
            step_zw_y,
            step_cw_y,
            blend,
        })
    }

    /// The ordered source triangle this plan was built from,
    /// reassembled from the stored fields. Every field is the
    /// value the constructor received after ordering, so the
    /// result matches the original raw triangle exactly.
    pub(crate) fn raw(&self) -> WorldTriRaw {
        WorldTriRaw {
            screen: [
                [self.xs[0], self.ys[0]],
                [self.xs[1], self.ys[1]],
                [self.xs[2], self.ys[2]],
            ],
            inv_w: self.inv_w,
            colors: core::array::from_fn(|i| {
                core::array::from_fn(|c| f32::from(self.colors[i][c]) / 255.)
            }),
            depth: self.zw,
        }
    }

    /// Vertex depths without rebuilding the raw triangle, for
    /// callers that only need the depth range.
    pub(crate) fn depths(&self) -> [f64; 3] {
        self.zw
    }

    pub(crate) fn xs(&self) -> [f64; 3] {
        self.xs
    }

    pub(crate) fn ys(&self) -> [f64; 3] {
        self.ys
    }

    pub(crate) fn top_left(&self) -> [bool; 3] {
        let (xs, ys) = (self.xs, self.ys);
        [
            top_left_xy(xs[1], ys[1], xs[2], ys[2]),
            top_left_xy(xs[2], ys[2], xs[0], ys[0]),
            top_left_xy(xs[0], ys[0], xs[1], ys[1]),
        ]
    }

    pub(crate) fn area(&self) -> f64 {
        edge_xy(
            self.xs[0], self.ys[0], self.xs[1], self.ys[1], self.xs[2], self.ys[2],
        )
        .abs()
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

    /// Per-pixel edge-weight steps along x, derived from the
    /// stored ordinates with the same expressions the geometry
    /// pass used, so the values match bit for bit.
    pub(crate) fn step_w_x(&self) -> [f64; 3] {
        [
            -(self.ys[2] - self.ys[1]),
            -(self.ys[0] - self.ys[2]),
            -(self.ys[1] - self.ys[0]),
        ]
    }

    pub(crate) fn inv_step_w_x(&self) -> [f64; 3] {
        self.step_w_x()
            .map(|step| if step == 0. { 0. } else { 1. / step })
    }

    pub(crate) fn blend(&self) -> BlendMode {
        self.blend
    }

    pub(crate) fn const_alpha_q(&self) -> i32 {
        // The constructor classified the alpha of the widened
        // byte fraction, and widening that byte back gives the
        // same f32 bits, so the shared alpha needs no stored copy.
        self.blend
            .const_alpha_q(byte_fraction(self.colors[0][3]) as f32)
    }

    /// Packed framebuffer pixel for an opaque triangle whose
    /// vertices share one straight color, else `None`. The pack
    /// matches `load_packed` byte order (red in the low byte).
    /// A shared color interpolates to itself at every pixel, so
    /// its perspective division cancels. The stored bytes are
    /// the scalar blend's rounded bytes: the constructor only
    /// admits colors bit-identical to a widened byte fraction,
    /// and that fraction times 255 rounds back to its byte.
    pub(crate) fn uniform_opaque_packed(&self) -> Option<u32> {
        if self.blend != BlendMode::Opaque
            || self.colors[0] != self.colors[1]
            || self.colors[1] != self.colors[2]
        {
            return None;
        }
        let rgb = self.colors[0];
        Some(u32::from(rgb[0]) | (u32::from(rgb[1]) << 8) | (u32::from(rgb[2]) << 16) | 0xFF00_0000)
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
        let area = self.area();
        for i in 0..3 {
            let lambda = w[i] / area;
            iw += lambda * self.inv_w[i];
            zw += lambda * self.zw[i];
            for c in 0..4 {
                cw[c] += lambda * (byte_fraction(self.colors[i][c]) * self.inv_w[i]);
            }
        }
        (iw, cw, zw)
    }

    /// Per-pixel x steps of inverse w, color over w and depth,
    /// derived from the stored vertices. The constructor already
    /// validated these exact values, so storing them again would
    /// only repeat what `xs`/`ys`/`inv_w`/`colors`/`zw` imply.
    pub(crate) fn steps_x(&self) -> (f64, [f64; 4], f64) {
        let step_w_x = self.step_w_x();
        let inv_area = 1. / self.area();
        let iw = grad_x(self.inv_w, step_w_x, inv_area);
        let zw = grad_x(self.zw, step_w_x, inv_area);
        let cw = core::array::from_fn(|c| {
            grad_x(
                core::array::from_fn(|i| byte_fraction(self.colors[i][c]) * self.inv_w[i]),
                step_w_x,
                inv_area,
            )
        });
        (iw, cw, zw)
    }

    pub(crate) fn step_iw_y(&self) -> f64 {
        self.step_iw_y
    }

    pub(crate) fn step_zw_y(&self) -> f64 {
        self.step_zw_y
    }

    pub(crate) fn step_cw_y(&self) -> [f64; 4] {
        self.step_cw_y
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
            src[c] += lambda * f64::from(raw.colors[i][c]) * raw.inv_w[i];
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

#[cfg(test)]
mod tests {
    use super::*;

    fn raw_with_colors(colors: [[f32; 4]; 3]) -> WorldTriRaw {
        WorldTriRaw {
            screen: [[10., 10.], [110., 10.], [10., 110.]],
            inv_w: [0.5, 1., 2.],
            colors,
            depth: [0.2, 0.4, 0.6],
        }
    }

    fn byte_colors(bytes: [[u8; 4]; 3]) -> [[f32; 4]; 3] {
        core::array::from_fn(|i| core::array::from_fn(|c| f32::from(bytes[i][c]) / 255.))
    }

    #[test]
    fn byte_fraction_cycle_repeats_for_every_byte() {
        for _ in 0..3 {
            for byte in 0..=255u8 {
                let value = f32::from(byte) / 255.;
                assert_eq!(byte_color(value), Some(byte));
                assert_eq!(
                    (f32::from(byte_color(value).unwrap()) / 255.).to_bits(),
                    value.to_bits()
                );
            }
        }
        for value in [0.5f32, -0., -0.25, 2.] {
            assert_eq!(byte_color(value), None, "{value}");
        }
        // 85/255 and 1/3 are the same rational, so the correctly
        // rounded f32 quotient is a byte fraction too.
        assert_eq!(byte_color(1. / 3.), Some(85));
    }

    #[test]
    fn plan_round_trip_keeps_color_bits_over_repeated_cycles() {
        let colors = byte_colors([[0, 128, 255, 255], [37, 200, 10, 90], [255, 3, 99, 160]]);
        let mut raw = raw_with_colors(colors);
        for _ in 0..3 {
            let Build::Plan(plan) = SlimWorldTri::try_new(&raw, 128, 128) else {
                panic!("byte colors must plan");
            };
            assert_eq!(plan.depths(), raw.depth);
            let back = plan.raw();
            for i in 0..3 {
                for c in 0..4 {
                    assert_eq!(
                        back.colors[i][c].to_bits(),
                        colors[i][c].to_bits(),
                        "{i} {c}"
                    );
                }
            }
            raw = back;
        }
    }

    #[test]
    fn non_byte_color_stays_on_the_scalar_path() {
        let mut colors = byte_colors([[255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255]]);
        colors[1][0] = 0.5;
        assert!(matches!(
            SlimWorldTri::try_new(&raw_with_colors(colors), 128, 128),
            Build::Ineligible
        ));
    }

    #[cfg(target_pointer_width = "64")]
    #[test]
    fn world_plan_keeps_the_byte_color_size() {
        assert_eq!(core::mem::size_of::<SlimWorldTri>(), 184);
        assert_eq!(core::mem::size_of::<Option<crate::soft::WorldEntry>>(), 184);
        assert_eq!(core::mem::size_of::<crate::soft::WorldTriRaw>(), 144);
        assert_eq!(core::mem::size_of::<SlimTri>(), 216);
        assert_eq!(core::mem::size_of::<Option<crate::soft::FlatEntry>>(), 216);
    }
}
