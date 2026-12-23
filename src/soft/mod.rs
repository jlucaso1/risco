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
//! uses, and fringe pixels stay on the scalar path. Inside a span
//! the blend runs in fixed point. Color contract: soft output is
//! near-identical to the scalar reference, differing by at most one
//! byte step per channel. World accumulators resync from direct
//! f64 evaluation at least every 512 pixels, backdrop accumulators
//! every 128. The flat
//! rasterizer steps a row accumulator in fixed point, resyncs it
//! every 256 rows, and the plan width guard bounds the drift
//! along a row to a quarter byte, so rounding can differ by at
//! most one. Depth and coverage keep their exact
//! bands and fallbacks: for world triangles a lane whose f32
//! candidate sits within the tie band of the stored depth or of
//! the range ends goes back to the scalar f64 test, so ties
//! resolve exactly as the scalar path resolves them.
//!
//! Textured triangles take the direct-eval path in `textured`:
//! linear filtering with clamp to edge over straight texels, tint
//! multiplied per fragment, flat UVs affine and world UVs and
//! tints perspective-correct. They draw on the calling thread, so
//! their pixels cannot depend on the strip count.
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
use crate::{Camera, Color, Vertex};
use alloc::vec::Vec;

mod kernel;
mod plan;
#[cfg(any(feature = "std", feature = "soft-executor"))]
pub(crate) mod pool;
mod target;
#[cfg(feature = "textures")]
mod textured;

#[cfg(feature = "soft-executor")]
pub use pool::SoftExecutor;
#[cfg(any(feature = "std", feature = "soft-executor"))]
pub(crate) use pool::StripPool;

pub(crate) use kernel::{
    FlatBlend, FlatCtx, WorldBlend, WorldCtx, WorldSegment, backdrop_verdict_for, flat_block_for,
    flat_block_tail_for, flat_row_opaque_for, flat_tail_opaque_for, pick_lanes, world_block_for,
    world_block_tail_for, world_segment_for, world_tail_opaque_for,
};
pub(crate) use plan::{
    BlendMode, Build, SlimTri, SlimWorldTri, WorldTriRaw, eval_world_pixel, normalize_world,
};
#[cfg(all(any(feature = "std", feature = "soft-executor"), feature = "mesh3d"))]
pub(crate) use target::WORLD_DISPATCH_MIN_TRIS;
pub(crate) use target::ensure_depth_buffer;
#[cfg(any(feature = "std", feature = "soft-executor"))]
pub(crate) use target::{
    BACKDROP_DISPATCH_MIN_WORK, FLAT_DISPATCH_MIN_WORK, WORLD_DISPATCH_MIN_WORK,
    backdrop_work_estimate, flat_work_estimate, world_work_estimate,
};
#[cfg(feature = "textures")]
pub(crate) use textured::{SoftTexture, SoftTextureKind, resolve_texture};

/// A stamp for cached world plans. Holds the exact f32 bits of the
/// projection inputs so a changed camera or view rebuilds. Fixed
/// size, so stamping a draw allocates nothing: the camera pair or
/// the 16 view column words, tagged by the variant itself.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProjStamp {
    Camera([u32; 2]),
    #[cfg(feature = "mesh3d")]
    View([u32; 16]),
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
        /// Row-band index over `plans`, built once beside the
        /// stream under `std`. `None` when banding was
        /// unavailable, and strip runners fall back to scanning
        /// every entry per chunk then.
        bands: Option<RowBands>,
    },
}

/// Row-band index over one entry stream: band offsets (one entry
/// per band plus a final total) and the entry references in each
/// band, in batch order.
pub(crate) struct RowBands {
    pub(crate) offsets: Vec<u32>,
    pub(crate) entries: Vec<u32>,
}

/// Reusable strip-job plan storage for dynamic batches. The
/// calling thread projects and plans the batch once here, and
/// every strip rasterizes from the same entries instead of
/// repeating projection and plan construction per strip.
/// Capacity persists across draws, so steady state allocates
/// nothing. Retained batches keep their cache streams instead.
///
/// World entries live in fixed-size triangle segments holding
/// only drawable entries, in batch order within each segment,
/// so culled triangles cost no slot. A segment is built by one
/// worker invocation, which keeps its entries in batch order
/// without a compaction copy. Segment headers past the active
/// count keep their buffers for later, larger batches.
#[cfg(any(feature = "std", feature = "soft-executor"))]
pub(crate) struct ScratchPlans {
    pub(crate) world_segments: Vec<Vec<Option<WorldEntry>>>,
    /// Triangle count the active world segments were built for.
    pub(crate) world_total: usize,
    /// Active segment count, `world_total` rounded up to whole
    /// segments.
    pub(crate) world_segment_count: usize,
    pub(crate) flat: Vec<Option<FlatEntry>>,
    /// Row-band index over the world segments: band offsets
    /// (one entry per band plus a final total) and the packed
    /// segment references in each band, in batch order. Strip
    /// runners visit only the bands their chunk overlaps.
    pub(crate) world_bands: Vec<u32>,
    pub(crate) world_band_entries: Vec<u32>,
    pub(crate) band_cursors: Vec<u32>,
    /// Simulated loop steps of one dynamic batch for the BatchZ
    /// strip job: the triangle index each step starts at, in
    /// order. A step advances to the next step's index (or the
    /// triangle count past the last), which reproduces the
    /// serial loop's rect-pair consumption exactly, so strips
    /// skip steps outside their rows without re-running the
    /// rect geometry per chunk. Empty when the simulation was
    /// unavailable; the strip runner then scans every triangle.
    /// Capacity persists across draws.
    pub(crate) batch_steps: Vec<u32>,
    /// Simulated turn-time depth scratch for the band pass:
    /// one scalar rect at a time, or one full frame when the
    /// localized evaluation switches to the full simulation.
    /// Capacity is sized to one frame on first use and persists
    /// across draws, so the guard re-evaluation stays
    /// allocation-free after warmup. Only touched when a build
    /// contains an ineligible entry.
    pub(crate) sim_depth: Vec<f32>,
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
            Self::Camera(camera) => {
                ProjStamp::Camera([camera.distance.to_bits(), camera.pitch_degrees.to_bits()])
            }
            #[cfg(feature = "mesh3d")]
            Self::View(view) => {
                let mut values = [0u32; 16];
                for (i, column) in view.columns().iter().enumerate() {
                    for (j, value) in column.iter().enumerate() {
                        values[i * 4 + j] = value.to_bits();
                    }
                }
                ProjStamp::View(values)
            }
        }
    }
}

/// Composed projection matrix for one draw. Composing it once per
/// batch instead of once per vertex keeps the per-vertex transform
/// to the matrix multiply alone; the matrix bits are identical
/// either way because the composition is a pure function of the
/// projection and the target size.
pub(crate) fn projection_matrix(projection: &Projection, width: u32, height: u32) -> [[f32; 4]; 4] {
    match projection {
        Projection::Camera(camera) => crate::perspective_matrix(width, height, *camera),
        #[cfg(feature = "mesh3d")]
        Projection::View(view) => crate::projected_matrix(width, height, view),
    }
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

/// Straight f32 color of one vertex, the same conversion the flat
/// scalar path applies to packed bytes. Consumers widen to f64
/// where the scalar path evaluates in f64, which reconstructs
/// the widened value bit for bit.
pub(crate) fn color01(color: Color) -> [f32; 4] {
    core::array::from_fn(|i| f32::from(color[i]) / 255.)
}

#[cfg(test)]
mod tests {
    #[test]
    fn proj_stamp_keeps_the_tagged_layout_size() {
        #[cfg(feature = "mesh3d")]
        assert_eq!(core::mem::size_of::<super::ProjStamp>(), 68);
        #[cfg(not(feature = "mesh3d"))]
        assert_eq!(core::mem::size_of::<super::ProjStamp>(), 8);
    }
}
