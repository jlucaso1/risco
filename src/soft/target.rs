//! Rasterization onto the CPU target: span walking, fringe
//! handling, retained streams and world drawing.

use crate::PixelFormat;
#[cfg(all(feature = "soft-executor", not(feature = "std"), not(test)))]
use crate::float::Float as _;
use crate::offscreen::{
    Node, Span, Target, blend_over_stored_straight, clamp_ceil_u32, clamp_floor_u32,
    covered_weights, ordered_nodes, rect_span_z, src_from_weights, weights_at,
};
#[cfg(any(feature = "std", feature = "soft-executor"))]
use crate::offscreen::{batch_z_steps, tri_rows_overlap};
use crate::{BACKDROP_DEPTH, Batch, DrawResult, Error, Vertex, reserve_exact};

use alloc::vec::Vec;
#[cfg(all(target_arch = "x86_64", any(feature = "std", target_feature = "avx2")))]
use core::simd::Simd;
#[cfg(all(target_arch = "x86_64", any(feature = "std", target_feature = "avx2")))]
use core::simd::prelude::*;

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

/// Round to the nearest integer with the libm `round` result,
/// without the call. Callers feed it resync values bounded by
/// the plan guards (a convex color combination scaled to Q16,
/// well inside the range where adding a half is exact), so the
/// shift-and-truncate form matches `round` exactly there.
fn round_i32(value: f64) -> i32 {
    if value >= 0. {
        (value + 0.5) as i32
    } else {
        (value - 0.5) as i32
    }
}

/// `f64::round` as i64 without the libm call. The sign-aware
/// half shift matches `round` (half away from zero) for every
/// finite input, and the saturating cast matches for
/// infinities and extremes. Callers feed resync and plan
/// values whose magnitudes the guards already bound.
fn round_i64(value: f64) -> i64 {
    if value >= 0. {
        (value + 0.5) as i64
    } else {
        (value - 0.5) as i64
    }
}

/// One-pixel form of the kernel blend (`blend_core` at lane
/// width one), with the same integer operations in the same
/// order, so fringe bytes match the block kernel exactly. The
/// generic lane machinery costs more per pixel than the blend
/// itself at this width.
fn blend_one(
    pixel: &mut [u8],
    src: [i32; 3],
    alpha_q: i32,
    blend: super::BlendMode,
    const_alpha_q: i32,
) {
    let alpha_in = match blend {
        super::BlendMode::Opaque => 1 << 24,
        super::BlendMode::ConstAlpha => const_alpha_q,
        super::BlendMode::General => alpha_q,
    };
    let alpha = alpha_in.clamp(0, 1 << 24);
    let rest = ((1 << 24) - alpha) as u32;
    let opaque = blend == super::BlendMode::Opaque;
    for c in 0..3 {
        let source = if blend == super::BlendMode::General {
            ((i64::from(src[c]) * i64::from(alpha)) >> 24) as i32
        } else {
            src[c]
        };
        let mut value = if opaque {
            source
        } else {
            source + (((u32::from(pixel[c]) * rest) >> 8) as i32)
        };
        if !opaque {
            value = value.clamp(0, 255 << 16);
        }
        pixel[c] = ((value + 32768) >> 16) as u8;
    }
    if opaque {
        pixel[3] = 255;
    } else {
        let mut value =
            (((alpha as u32) * 255) >> 8) as i32 + (((u32::from(pixel[3]) * rest) >> 8) as i32);
        value = value.clamp(0, 255 << 16);
        pixel[3] = ((value + 32768) >> 16) as u8;
    }
}

/// Retained plan cache capacity in entries. Compositions draw a
/// handful of retained batches per frame in practice. Four entries
/// keep alternating batches resident; more than that falls back to
/// rebuilding, which stays correct and allocates only on a miss.
const PLAN_CACHE_ENTRIES: usize = 4;

/// Ceiling on retained snapshot plus plan bytes across all cache
/// entries. An entry that alone exceeds the ceiling is refused
/// before its snapshot is copied and draws through the dynamic
/// path instead, so retained bytes never pass the ceiling.
const CACHE_MAX_BYTES: usize = 64 * 1024 * 1024;

/// Bounds width past which the world reject proof scans covered
/// row spans instead of the full bounding rectangle. The span
/// proof pays one span computation per row, so narrow triangles
/// keep the rectangle scan.
const SPAN_REJECT_MIN_WIDTH: u32 = 128;

/// Minimum flat work, in capped bounding-box pixels, before a
/// batch dispatches to the pool. Below it the parked-worker wake
/// costs more than the parallel saving. Each triangle contributes
/// at most 4,096 pixels so a few wide spans on the rect copy path
/// cannot push a small batch over the line.
#[cfg(any(feature = "std", feature = "soft-executor"))]
pub(crate) const FLAT_DISPATCH_MIN_WORK: u64 = 600_000;

/// Second flat dispatch floor for batches the rect-span copy path
/// does not cover. Strip jobs rescan every triangle per chunk, so
/// a batch of solid rect pairs pays more in rescans than the
/// serial draw saves, while general triangles cost the serial
/// span walk per row and win from the split far sooner.
#[cfg(any(feature = "std", feature = "soft-executor"))]
pub(crate) const FLAT_DISPATCH_MIXED_MIN_WORK: u64 = 150_000;

/// Mixed-batch dispatch floor while the pool workers are parked
/// past their spin budget. A cold publish then pays the full
/// futex wake latency before any strip work starts, and that
/// latency measured larger than the parallel saving below this
/// floor: at eight threads with 16.7 ms between frames, a
/// single-triangle deck at 300,000 estimated work drew slower
/// dispatched (0.247 ms) than serial (0.205 ms), while at
/// 416,000 the dispatch won (0.277 ms against 0.350 ms). The
/// floor sits at the top of that crossover bracket. Jobs that
/// follow a recent job keep the hot floor above, where the
/// wake is already paid.
#[cfg(any(feature = "std", feature = "soft-executor"))]
pub(crate) const FLAT_DISPATCH_MIXED_COLD_MIN_WORK: u64 = 400_000;

/// Minimum world triangles before an indexed draw dispatches to
/// the pool, on the same wake-cost argument. Indexed setup runs
/// per triangle through the composed instance matrix, so the
/// count estimates work without sampling projections. At 48 the
/// Sunward crystal layer (60 triangles) measured faster
/// dispatched at eight threads.
#[cfg(all(any(feature = "std", feature = "soft-executor"), feature = "mesh3d"))]
pub(crate) const WORLD_DISPATCH_MIN_TRIS: usize = 48;

/// Minimum sampled projected bounding-box pixels before a world
/// batch dispatches to the pool. A few huge triangles cost as
/// much serially as many small ones, so the gate measures area,
/// not count.
#[cfg(any(feature = "std", feature = "soft-executor"))]
pub(crate) const WORLD_DISPATCH_MIN_WORK: u64 = 200_000;

/// Minimum target pixels before a standalone clear dispatches to
/// the pool on its own. A composition whose layers will dispatch
/// anyway wakes the workers once for the clear beside them.
/// Owned targets with a pool defer the standalone clear into
/// the next dispatched draw instead, so this floor governs
/// borrowed surfaces and composition clears without a
/// dispatched layer ahead.
#[cfg(any(feature = "std", feature = "soft-executor"))]
const CLEAR_DISPATCH_MIN_PIXELS: u64 = 1 << 20;

/// Minimum visible bounding-box pixels before a backdrop batch
/// dispatches to the pool. Unlike the flat gate, triangles are
/// not area-capped here: the backdrop rasterizer walks each
/// triangle's visible span, so one full-screen triangle costs as
/// much serially as a dense small batch. Capping at a few
/// thousand pixels per triangle kept a handful of huge backdrop
/// triangles on the serial path while they dominated the frame.
#[cfg(any(feature = "std", feature = "soft-executor"))]
pub(crate) const BACKDROP_DISPATCH_MIN_WORK: u64 = 200_000;

/// Stride that samples at most 48 triangles evenly across a
/// batch for the dispatch estimates. Sampling keeps the gate
/// near-free on large batches.
#[cfg(any(feature = "std", feature = "soft-executor"))]
fn estimate_stride(count: usize) -> usize {
    count.div_ceil(48).max(1)
}

/// Scale a sampled area sum back to the whole batch. Non-finite
/// extents count as unbounded work, which keeps hostile batches
/// on the dispatched path they had before.
#[cfg(any(feature = "std", feature = "soft-executor"))]
fn scaled_work(sample_sum: f64, samples: u64, count: u64) -> u64 {
    if !sample_sum.is_finite() {
        return u64::MAX;
    }
    if samples == 0 {
        return 0;
    }
    (sample_sum * count as f64 / samples as f64).round() as u64
}

/// Whether the samples taken so far already prove the scaled
/// estimate reaches `min_work`: remaining samples add
/// non-negative area, so the final scaled value is at least
/// `sample_sum * count / planned`. Lets the gates stop sampling
/// once the dispatch decision is positive. Callers compare the
/// returned estimate against the same threshold, so returning
/// `min_work` on this path preserves every decision.
#[cfg(any(feature = "std", feature = "soft-executor"))]
fn estimate_reached(sample_sum: f64, planned: f64, count: usize, min_work: u64) -> bool {
    sample_sum * count as f64 / planned >= min_work as f64
}

/// Capped bounding-box work of a flat batch for the dispatch
/// gate, estimated from evenly spaced samples. Stops sampling
/// once the estimate provably reaches `min_work`.
#[cfg(any(feature = "std", feature = "soft-executor"))]
pub(crate) fn flat_work_estimate(batch: &Batch, min_work: u64) -> u64 {
    let triangles = batch.vertices().as_chunks::<3>().0;
    let stride = estimate_stride(triangles.len());
    let planned = triangles.len().div_ceil(stride) as f64;
    let mut sample_sum = 0f64;
    let mut samples = 0u64;
    let mut index = 0;
    while index < triangles.len() {
        let tri = &triangles[index];
        let mut min_x = tri[0].position[0];
        let mut max_x = min_x;
        let mut min_y = tri[0].position[1];
        let mut max_y = min_y;
        for vertex in &tri[1..] {
            min_x = min_x.min(vertex.position[0]);
            max_x = max_x.max(vertex.position[0]);
            min_y = min_y.min(vertex.position[1]);
            max_y = max_y.max(vertex.position[1]);
        }
        let width = max_x - min_x;
        let height = max_y - min_y;
        if !(width >= 0. && height >= 0.) {
            return u64::MAX;
        }
        sample_sum += (f64::from(width) * f64::from(height)).min(4096.);
        samples += 1;
        index += stride;
        if estimate_reached(sample_sum, planned, triangles.len(), min_work) {
            return min_work;
        }
    }
    scaled_work(sample_sum, samples, triangles.len() as u64)
}

/// Whether sampled consecutive pairs of a flat batch all form
/// axis-aligned rects. One pair per block of the batch, aligned
/// to even indices the way the draw loop pairs triangles, keeps
/// the check at most 48 rect tests. Mixed batches answer false
/// as soon as a sampled pair is a general triangle.
#[cfg(any(feature = "std", feature = "soft-executor"))]
fn flat_samples_all_rect_pairs<const IGNORE_Z: bool>(
    batch: &Batch,
    width: u32,
    height: u32,
) -> bool {
    let triangles = batch.vertices().as_chunks::<3>().0;
    if triangles.len() < 2 {
        return false;
    }
    let block = triangles.len().div_ceil(48).max(2);
    let mut start = 0usize;
    while start < triangles.len() {
        let pair = start & !1;
        if pair + 1 >= triangles.len() {
            break;
        }
        if rect_span_z::<IGNORE_Z>(&triangles[pair], &triangles[pair + 1], width, height).is_none()
        {
            return false;
        }
        start += block;
    }
    true
}

/// Sampled projected bounding-box work of a world batch for the
/// dispatch gate. Behind-camera samples project to nothing and
/// contribute no area. Stops sampling once the estimate provably
/// reaches `min_work`.
#[cfg(any(feature = "std", feature = "soft-executor"))]
pub(crate) fn world_work_estimate(
    batch: &Batch,
    proj: &super::Projection,
    width: u32,
    height: u32,
    min_work: u64,
) -> u64 {
    let triangles = batch.vertices().as_chunks::<3>().0;
    if triangles.is_empty() || width == 0 || height == 0 {
        return 0;
    }
    let matrix = super::projection_matrix(proj, width, height);
    let stride = estimate_stride(triangles.len());
    let planned = triangles.len().div_ceil(stride) as f64;
    let mut sample_sum = 0f64;
    let mut samples = 0u64;
    let mut index = 0;
    while index < triangles.len() {
        if let Some(raw) = project_raw_matrix(&matrix, &triangles[index], width, height) {
            let mut min_x = raw.screen[0][0];
            let mut max_x = min_x;
            let mut min_y = raw.screen[0][1];
            let mut max_y = min_y;
            for point in &raw.screen[1..] {
                min_x = min_x.min(point[0]);
                max_x = max_x.max(point[0]);
                min_y = min_y.min(point[1]);
                max_y = max_y.max(point[1]);
            }
            sample_sum += (max_x - min_x) * (max_y - min_y);
        }
        samples += 1;
        index += stride;
        if estimate_reached(sample_sum, planned, triangles.len(), min_work) {
            return min_work;
        }
    }
    scaled_work(sample_sum, samples, triangles.len() as u64)
}

/// Visible bounding-box work of a backdrop batch for its
/// dispatch gate, estimated from evenly spaced samples with the
/// same early exit as the flat gate. Areas clamp to the target
/// extent the rasterizer walks, so offscreen triangles cost
/// nothing here. Unlike [`flat_work_estimate`] there is no
/// per-triangle cap.
#[cfg(any(feature = "std", feature = "soft-executor"))]
pub(crate) fn backdrop_work_estimate(batch: &Batch, width: u32, height: u32, min_work: u64) -> u64 {
    let triangles = batch.vertices().as_chunks::<3>().0;
    if triangles.is_empty() || width == 0 || height == 0 {
        return 0;
    }
    let stride = estimate_stride(triangles.len());
    let planned = triangles.len().div_ceil(stride) as f64;
    let (width_f, height_f) = (f64::from(width), f64::from(height));
    let mut sample_sum = 0f64;
    let mut samples = 0u64;
    let mut index = 0;
    while index < triangles.len() {
        let tri = &triangles[index];
        let mut min_x = tri[0].position[0];
        let mut max_x = min_x;
        let mut min_y = tri[0].position[1];
        let mut max_y = min_y;
        for vertex in &tri[1..] {
            min_x = min_x.min(vertex.position[0]);
            max_x = max_x.max(vertex.position[0]);
            min_y = min_y.min(vertex.position[1]);
            max_y = max_y.max(vertex.position[1]);
        }
        let span_w = max_x - min_x;
        let span_h = max_y - min_y;
        if !(span_w >= 0. && span_h >= 0.) {
            return u64::MAX;
        }
        let visible_w = (f64::from(max_x).min(width_f) - f64::from(min_x).max(0.)).max(0.);
        let visible_h = (f64::from(max_y).min(height_f) - f64::from(min_y).max(0.)).max(0.);
        sample_sum += visible_w * visible_h;
        samples += 1;
        index += stride;
        if estimate_reached(sample_sum, planned, triangles.len(), min_work) {
            return min_work;
        }
    }
    scaled_work(sample_sum, samples, triangles.len() as u64)
}

/// Checked retained size of one entry from its parts. `None` on
/// overflow, which admission treats as over the ceiling.
fn retention_bytes(
    snapshot_vertices: usize,
    plan_entries: usize,
    entry_bytes: usize,
    band_elems: usize,
) -> Option<usize> {
    snapshot_vertices
        .checked_mul(size_of::<Vertex>())?
        .checked_add(plan_entries.checked_mul(entry_bytes)?)?
        .checked_add(band_elems.checked_mul(size_of::<u32>())?)
}

/// Whether one retained entry fits the ceiling on its own.
/// Callers check before building plans and again after building
/// them, so an oversized entry is refused before its snapshot
/// is copied and never enters the cache.
fn retention_fits(bytes: Option<usize>) -> bool {
    matches!(bytes, Some(bytes) if bytes <= CACHE_MAX_BYTES)
}

fn cache_entry_bytes(entry: &super::PlanCache) -> usize {
    let (plan_entries, entry_bytes, band_elems) = match &entry.kind {
        super::CacheKind::Flat(plans) => (plans.len(), size_of::<Option<super::FlatEntry>>(), 0),
        super::CacheKind::World { plans, bands, .. } => (
            plans.len(),
            size_of::<Option<super::WorldEntry>>(),
            bands
                .as_ref()
                .map_or(0, |bands| bands.offsets.len() + bands.entries.len()),
        ),
    };
    retention_bytes(entry.snapshot.len(), plan_entries, entry_bytes, band_elems)
        .unwrap_or(usize::MAX)
}

fn cache_enforce_cap(cache: &mut Vec<super::PlanCache>) {
    cache.truncate(PLAN_CACHE_ENTRIES);
    while cache.len() > 1
        && cache
            .iter()
            .map(cache_entry_bytes)
            .fold(0usize, usize::saturating_add)
            > CACHE_MAX_BYTES
    {
        cache.pop();
    }
}

/// One batch draw split over row strips. Payloads borrow the
/// batch and projection for the duration of the pool job.
#[cfg(any(feature = "std", feature = "soft-executor"))]
enum StripJob<'x> {
    BatchZ {
        batch: &'x Batch,
        ignore_z: bool,
    },
    FlatStream {
        index: usize,
    },
    WorldStream {
        index: usize,
    },
    ScratchWorld,
    ScratchFlat,
    BuildWorld {
        batch: &'x Batch,
        proj: &'x super::Projection,
    },
    #[cfg(feature = "mesh3d")]
    BuildIndexed {
        mesh: &'x crate::Mesh,
        instances: &'x [crate::Transform3D],
        base: [[f32; 4]; 4],
    },
    BuildFlat {
        batch: &'x Batch,
    },
    WorldBatch {
        batch: &'x Batch,
        proj: &'x super::Projection,
    },
    #[cfg(feature = "mesh3d")]
    IndexedWorld {
        mesh: &'x crate::Mesh,
        instances: &'x [crate::Transform3D],
        base: [[f32; 4]; 4],
    },
    Backdrop {
        batch: &'x Batch,
    },
    Clear {
        color: crate::Color,
        fill_depth: bool,
    },
}

/// Shared read data plus the disjoint pixel and depth bases for
/// one strip job. Lives on the calling thread stack while
/// the pool job blocks, so raw pointers stay valid.
#[cfg(any(feature = "std", feature = "soft-executor"))]
struct StripCtx<'x> {
    pixels_base: *mut u8,
    depth_base: *mut f32,
    depth_len: usize,
    cache: *const core::cell::UnsafeCell<Vec<super::PlanCache>>,
    scratch: *const core::cell::UnsafeCell<super::ScratchPlans>,
    scratch_world_segments_base: *mut Vec<Option<super::WorldEntry>>,
    scratch_flat_base: *mut Option<super::FlatEntry>,
    width: u32,
    height: u32,
    format: PixelFormat,
    stride: usize,
    mins: *mut f32,
    oks: *mut bool,
    track_depth_min: bool,
    // Deferred clear color for raster jobs: each strip fills
    // its rows with it before drawing its batch content.
    // Clear and plan-build jobs carry `None`.
    pending_clear: Option<crate::Color>,
    #[cfg(test)]
    lanes_override: Option<u8>,
    #[cfg(test)]
    skip_simd: bool,
    job: StripJob<'x>,
}

#[cfg(any(feature = "std", feature = "soft-executor"))]
impl StripCtx<'_> {
    fn subtarget(&self, top: u32, bottom: u32) -> Target<'_> {
        // SAFETY: Strip row ranges are disjoint and cover the
        // target height once, so the pixel slice for `[top,
        // bottom)` and the depth slice of the same rows never
        // alias another strip. The base pointers come from the
        // owning target, which outlives the job.
        let pixels = if bottom > top {
            let offset = top as usize * self.stride;
            let len = (bottom - 1 - top) as usize * self.stride + self.width as usize * 4;
            unsafe { core::slice::from_raw_parts_mut(self.pixels_base.add(offset), len) }
        } else {
            unsafe { core::slice::from_raw_parts_mut(self.pixels_base, 0) }
        };
        let depth =
            if self.depth_len < self.width as usize * self.height as usize || self.depth_len == 0 {
                // A stale depth buffer from before a resize does not
                // match this target extent, and an unsized buffer has
                // no base pointer to slice. Hand out an empty slice:
                // flat jobs never read depth, and world jobs arrive
                // only after the public wrapper sized the buffer.
                unsafe { core::slice::from_raw_parts_mut(self.depth_base, 0) }
            } else {
                let offset = top as usize * self.width as usize;
                let len = (bottom - top) as usize * self.width as usize;
                unsafe { core::slice::from_raw_parts_mut(self.depth_base.add(offset), len) }
            };
        Target {
            pixels,
            width: self.width,
            height: self.height,
            format: self.format,
            pending_clear: None,
            stride: self.stride,
            // Textured layers draw on the calling thread only, so
            // strips never resolve a handle. The empty store keeps
            // that unreachable rather than silently valid.
            #[cfg(all(feature = "soft", feature = "textures"))]
            textures: &[],
            #[cfg(all(feature = "soft", feature = "textures"))]
            texture_session: 0,
            depth,
            // SAFETY: Strips only read the cache through
            // `cache_ref` while a job runs. Mutation happens on
            // the calling thread before dispatch and after the
            // pool returns.
            cache: unsafe { &*self.cache },
            scratch: unsafe { &*self.scratch },
            pool: None,
            simd_batch_ok: true,
            depth_min: 1.,
            track_depth_min: self.track_depth_min,
            y_offset: top,
            strip_top: top,
            strip_bottom: bottom,
            #[cfg(test)]
            lanes_override: self.lanes_override,
            #[cfg(test)]
            skip_simd: self.skip_simd,
        }
    }

    fn fill_pending(&self, sub: &mut Target<'_>) {
        if let Some(color) = self.pending_clear {
            sub.clear_serial(color);
        }
    }

    fn scratch_world_bands(&self) -> (&[u32], &[u32]) {
        // SAFETY: Same contract as `scratch_world`.
        unsafe {
            let scratch = &*(*self.scratch).get();
            (&scratch.world_bands, &scratch.world_band_entries)
        }
    }

    fn scratch_world_segments(&self) -> &[Vec<Option<super::WorldEntry>>] {
        // SAFETY: Same contract as `cache_ref`. The calling
        // thread fills the scratch before dispatch and the pool
        // blocks until every strip finishes, so reads here never
        // race a mutation. Only the active segments are handed
        // out; later headers keep buffers for larger batches.
        unsafe {
            let scratch = &*(*self.scratch).get();
            &scratch.world_segments[..scratch.world_segment_count]
        }
    }

    fn scratch_flat(&self) -> &[Option<super::FlatEntry>] {
        // SAFETY: Same contract as `scratch_world`.
        unsafe { &(*(*self.scratch).get()).flat }
    }

    fn scratch_batch_steps(&self) -> &[u32] {
        // SAFETY: Same contract as `scratch_world`.
        unsafe { &(*(*self.scratch).get()).batch_steps }
    }

    fn scratch_world_segments_ptr(&self) -> *mut Vec<Option<super::WorldEntry>> {
        // The publishing thread obtained this base pointer from
        // exclusive access before dispatch. Workers only offset
        // it into their assigned segment ranges; nobody
        // re-borrows the vec headers concurrently.
        self.scratch_world_segments_base
    }

    fn scratch_flat_ptr(&self) -> *mut Option<super::FlatEntry> {
        self.scratch_flat_base
    }

    fn finish(&self, id: usize, top: u32, bottom: u32, sub: &Target<'_>) {
        // SAFETY: `mins` and `oks` are the pool result buffers
        // with one slot per worker. Each worker writes only its
        // own slot, reset to neutral by `run` before the job,
        // and the calling thread reads them after the pool job
        // completes. A worker may finish several chunks in one
        // job, so results accumulate with min and AND.
        unsafe {
            let min_slot = self.mins.add(id);
            let sub_min = if top < bottom {
                sub.depth_min
            } else {
                f32::INFINITY
            };
            *min_slot = (*min_slot).min(sub_min);
            let ok_slot = self.oks.add(id);
            *ok_slot = *ok_slot && sub.simd_batch_ok;
        }
    }
}

#[cfg(any(feature = "std", feature = "soft-executor"))]
fn strip_ctx(ptr: *mut core::ffi::c_void) -> &'static StripCtx<'static> {
    // SAFETY: The context lives on the dispatching thread stack
    // for the whole pool job. The job blocks until every strip
    // reports done, so references derived here cannot outlive it.
    unsafe { &*ptr.cast::<StripCtx<'static>>() }
}

#[cfg(any(feature = "std", feature = "soft-executor"))]
fn flat_entry_overlaps(entry: &super::FlatEntry, top: u32, bottom: u32, height: u32) -> bool {
    match entry {
        super::FlatEntry::Plan(plan) => plan.y_start() < bottom && plan.y_end() > top,
        super::FlatEntry::Scalar(verts) => tri_rows_overlap(
            [
                verts[0].position[1],
                verts[1].position[1],
                verts[2].position[1],
            ],
            top,
            bottom,
            height,
        ),
    }
}

#[cfg(any(feature = "std", feature = "soft-executor"))]
fn strip_run_clear(ptr: *mut core::ffi::c_void, top: u32, bottom: u32, id: usize) {
    let ctx = strip_ctx(ptr);
    let StripJob::Clear { color, fill_depth } = ctx.job else {
        return;
    };
    let mut sub = ctx.subtarget(top, bottom);
    sub.clear(color);
    if fill_depth {
        sub.depth.fill(1.);
    }
    ctx.finish(id, top, bottom, &sub);
}

#[cfg(any(feature = "std", feature = "soft-executor"))]
fn strip_run_batch_z(ptr: *mut core::ffi::c_void, top: u32, bottom: u32, id: usize) {
    let ctx = strip_ctx(ptr);
    let StripJob::BatchZ { batch, ignore_z } = ctx.job else {
        return;
    };
    let mut sub = ctx.subtarget(top, bottom);
    ctx.fill_pending(&mut sub);
    let steps = ctx.scratch_batch_steps();
    if ignore_z {
        if steps.is_empty() {
            sub.draw_batch_z_loop::<true>(batch);
        } else {
            sub.draw_batch_z_steps::<true>(batch, steps);
        }
    } else if steps.is_empty() {
        sub.draw_batch_z_loop::<false>(batch);
    } else {
        sub.draw_batch_z_steps::<false>(batch, steps);
    }
    ctx.finish(id, top, bottom, &sub);
}

/// Replay one flat entry list over a strip, skipping entries
/// whose rows the strip cannot touch. Shared by the retained
/// stream and scratch runners so both visit entries in batch
/// order with the same overlap test.
#[cfg(any(feature = "std", feature = "soft-executor"))]
fn strip_run_flat_entries(
    ctx: &StripCtx<'_>,
    plans: &[Option<super::FlatEntry>],
    top: u32,
    bottom: u32,
    id: usize,
) {
    let mut sub = ctx.subtarget(top, bottom);
    ctx.fill_pending(&mut sub);
    for entry in plans.iter().flatten() {
        if flat_entry_overlaps(entry, top, bottom, sub.height) {
            sub.draw_flat_entry_ref(entry);
        }
    }
    ctx.finish(id, top, bottom, &sub);
}

#[cfg(any(feature = "std", feature = "soft-executor"))]
fn strip_run_flat_stream(ptr: *mut core::ffi::c_void, top: u32, bottom: u32, id: usize) {
    let ctx = strip_ctx(ptr);
    let StripJob::FlatStream { index } = ctx.job else {
        return;
    };
    // SAFETY: Same read-only cache contract as the subtarget
    // cache field. Reading the plans through the context
    // pointer (not through a subtarget) keeps the slice
    // independent of the mutable subtarget borrow inside the
    // shared runner.
    let cache: &Vec<super::PlanCache> = unsafe { &*(*ctx.cache).get() };
    let plans: &[Option<super::FlatEntry>] = match &cache[index].kind {
        super::CacheKind::Flat(plans) => plans,
        super::CacheKind::World { .. } => &[],
    };
    strip_run_flat_entries(ctx, plans, top, bottom, id);
}

/// Replay one world entry list over a strip through its row-band
/// index. Shared by the retained stream and scratch runners,
/// which resolve a band reference to its entry differently: the
/// retained stream indexes its plan list directly, the scratch
/// segments decode a packed segment and local position. Without
/// a band index the runner scans every entry instead. Band lists
/// preserve batch order, so per-pixel order matches serial replay
/// either way.
#[cfg(any(feature = "std", feature = "soft-executor"))]
#[allow(clippy::too_many_arguments)]
fn strip_run_world_entries<'a, R, I>(
    ctx: &StripCtx<'_>,
    resolve: R,
    fallback: I,
    bands: Option<(&[u32], &[u32])>,
    top: u32,
    bottom: u32,
    id: usize,
) where
    R: Fn(u32) -> Option<&'a super::WorldEntry>,
    I: Iterator<Item = &'a super::WorldEntry>,
{
    let Some((bands, band_entries)) = bands else {
        let mut sub = ctx.subtarget(top, bottom);
        ctx.fill_pending(&mut sub);
        for entry in fallback {
            sub.draw_world_entry_ref(entry);
        }
        ctx.finish(id, top, bottom, &sub);
        return;
    };
    // Visit only the bands this chunk overlaps, with the
    // subtarget clamped to each band so an entry spanning two
    // bands draws each row exactly once.
    let first_band = (top / BAND_ROWS) as usize;
    let last_band = (bottom.div_ceil(BAND_ROWS) as usize).min(bands.len() - 1);
    for band in first_band..last_band {
        let band_top = top.max(band as u32 * BAND_ROWS);
        let band_bottom = bottom.min((band as u32 + 1) * BAND_ROWS);
        if band_top >= band_bottom {
            continue;
        }
        let mut sub = ctx.subtarget(band_top, band_bottom);
        ctx.fill_pending(&mut sub);
        for &reference in &band_entries[bands[band] as usize..bands[band + 1] as usize] {
            if let Some(entry) = resolve(reference) {
                sub.draw_world_entry_ref(entry);
            }
        }
        ctx.finish(id, band_top, band_bottom, &sub);
    }
}

#[cfg(any(feature = "std", feature = "soft-executor"))]
fn strip_run_world_stream(ptr: *mut core::ffi::c_void, top: u32, bottom: u32, id: usize) {
    let ctx = strip_ctx(ptr);
    let StripJob::WorldStream { index } = ctx.job else {
        return;
    };
    // SAFETY: Same read-only cache contract as the subtarget
    // cache field and `scratch_world_segments`. No `&mut` cache lives
    // during the run: mutation happens only on the calling
    // thread in the resolve_* paths before dispatch, and
    // `pool.run` blocks the publisher until every worker
    // reports done, so the slices borrowed here cannot alias a
    // mutation. `ctx.finish` writes only the per-worker
    // depth-minimum and guard-flag slots, never the cache.
    let cache: &Vec<super::PlanCache> = unsafe { &*(*ctx.cache).get() };
    let (plans, bands) = match &cache[index].kind {
        super::CacheKind::World { plans, bands, .. } => (
            plans.as_slice(),
            bands
                .as_ref()
                .map(|bands| (bands.offsets.as_slice(), bands.entries.as_slice())),
        ),
        super::CacheKind::Flat(_) => (&[][..], None),
    };
    strip_run_world_entries(
        ctx,
        |reference| plans.get(reference as usize).and_then(Option::as_ref),
        plans.iter().flatten(),
        bands,
        top,
        bottom,
        id,
    );
}

#[cfg(any(feature = "std", feature = "soft-executor"))]
fn strip_run_world_batch(ptr: *mut core::ffi::c_void, top: u32, bottom: u32, id: usize) {
    let ctx = strip_ctx(ptr);
    let StripJob::WorldBatch { batch, proj } = ctx.job else {
        return;
    };
    let mut sub = ctx.subtarget(top, bottom);
    ctx.fill_pending(&mut sub);
    let matrix = super::projection_matrix(proj, ctx.width, ctx.height);
    for tri in batch.vertices().as_chunks::<3>().0 {
        if let Some(raw) = project_raw_matrix(&matrix, tri, sub.width, sub.height) {
            sub.draw_world_triangle_raw(raw);
        }
    }
    ctx.finish(id, top, bottom, &sub);
}

#[cfg(all(any(feature = "std", feature = "soft-executor"), feature = "mesh3d"))]
fn strip_run_indexed(ptr: *mut core::ffi::c_void, top: u32, bottom: u32, id: usize) {
    let ctx = strip_ctx(ptr);
    let StripJob::IndexedWorld {
        mesh,
        instances,
        base,
    } = ctx.job
    else {
        return;
    };
    let mut sub = ctx.subtarget(top, bottom);
    ctx.fill_pending(&mut sub);
    for instance in instances {
        let composed = crate::multiply_matrix(&base, &instance.columns());
        for indices in mesh.indices().as_chunks::<3>().0 {
            let tri = indices.map(|index| mesh.vertices()[index as usize]);
            if let Some(raw) = project_raw_matrix(&composed, &tri, sub.width, sub.height) {
                sub.draw_world_triangle_raw(raw);
            }
        }
    }
    ctx.finish(id, top, bottom, &sub);
}

#[cfg(any(feature = "std", feature = "soft-executor"))]
fn strip_run_backdrop(ptr: *mut core::ffi::c_void, top: u32, bottom: u32, id: usize) {
    let ctx = strip_ctx(ptr);
    let StripJob::Backdrop { batch } = ctx.job else {
        return;
    };
    let mut sub = ctx.subtarget(top, bottom);
    ctx.fill_pending(&mut sub);
    for tri in batch.vertices().as_chunks::<3>().0 {
        if !tri_rows_overlap(
            [tri[0].position[1], tri[1].position[1], tri[2].position[1]],
            top,
            bottom,
            sub.height,
        ) {
            continue;
        }
        sub.draw_backdrop_triangle(tri);
    }
    ctx.finish(id, top, bottom, &sub);
}

/// Rectangle depth reject over a full-frame depth slice,
/// mirroring [`Target::depth_rejects_all`] without strip
/// clamping. Build-time classification only. Returns false
/// (never rejects) when the slice cannot cover the bounds, so
/// callers fall back to the scalar entry, the safe direction
/// for the guard policy below.
#[cfg(any(feature = "std", feature = "soft-executor"))]
fn depth_rejects_rect(
    depth: &[f32],
    width: u32,
    x0: u32,
    x1: u32,
    y0: u32,
    y1: u32,
    cand_min: f64,
) -> bool {
    let limit = (cand_min - 1e-5) as f32;
    let mut stored_max = 0f32;
    for y in y0..y1 {
        let base = y as usize * width as usize;
        let Some(row) = depth.get(base + x0 as usize..base + x1 as usize) else {
            return false;
        };
        for chunk in row.chunks(16) {
            let chunk_max = chunk.iter().copied().fold(0f32, f32::max);
            if chunk_max >= limit {
                return false;
            }
            if chunk_max > stored_max {
                stored_max = chunk_max;
            }
        }
    }
    cand_min > f64::from(stored_max) + 1e-5
}

/// Rectangle an entry can draw into, as a superset of the
/// pixels its rasterizer touches.
#[cfg(any(feature = "std", feature = "soft-executor"))]
fn world_entry_bounds(entry: super::WorldEntry, width: u32, height: u32) -> (u32, u32, u32, u32) {
    match entry {
        super::WorldEntry::Plan(plan) => {
            (plan.x_start(), plan.x_end(), plan.y_start(), plan.y_end())
        }
        super::WorldEntry::Scalar(raw) => {
            let xs = [raw.screen[0][0], raw.screen[1][0], raw.screen[2][0]];
            let ys = [raw.screen[0][1], raw.screen[1][1], raw.screen[2][1]];
            let fold = |values: [f64; 3], lo: bool, extent: u32| {
                if lo {
                    clamp_floor_u32(values.iter().copied().fold(f64::INFINITY, f64::min), extent)
                } else {
                    clamp_ceil_u32(
                        values.iter().copied().fold(f64::NEG_INFINITY, f64::max),
                        extent,
                    )
                }
            };
            (
                fold(xs, true, width),
                fold(xs, false, width),
                fold(ys, true, height),
                fold(ys, false, height),
            )
        }
    }
}

/// Fold one entry's fragment depths into a simulated depth
/// buffer over the clip rectangle `[clip_x0, clip_x1) x
/// [clip_y0, clip_y1)`, whose origin maps to sim index zero.
/// The band pass uses it to reproduce the depth state the
/// serial path sees at each ineligible entry's turn: the
/// stored depth after any entry sequence is the pointwise
/// minimum of the batch-start depth and every in-range
/// fragment depth drawn so far, and the kernels write exactly
/// the scalar depth narrowed to f32 (up to a cast-boundary ulp),
/// so this fold matches the serial buffer. Coverage, the
/// inverse-w check and the range test mirror
/// `eval_world_pixel`.
#[cfg(any(feature = "std", feature = "soft-executor"))]
fn apply_world_entry_depth(
    entry: super::WorldEntry,
    sim: &mut [f32],
    sim_width: u32,
    clip_x0: u32,
    clip_y0: u32,
    clip_x1: u32,
    clip_y1: u32,
) {
    let (raw, top_left, area, x0, x1, y0, y1) = match entry {
        super::WorldEntry::Plan(plan) => (
            plan.raw(),
            plan.top_left(),
            plan.area(),
            plan.x_start().max(clip_x0),
            plan.x_end().min(clip_x1),
            plan.y_start().max(clip_y0),
            plan.y_end().min(clip_y1),
        ),
        super::WorldEntry::Scalar(raw_in) => {
            let (raw, top_left, area) = super::normalize_world(&raw_in);
            let xs = [raw.screen[0][0], raw.screen[1][0], raw.screen[2][0]];
            let ys = [raw.screen[0][1], raw.screen[1][1], raw.screen[2][1]];
            let x0 = clamp_floor_u32(xs.iter().copied().fold(f64::INFINITY, f64::min), clip_x1)
                .max(clip_x0);
            let x1 = clamp_ceil_u32(
                xs.iter().copied().fold(f64::NEG_INFINITY, f64::max),
                clip_x1,
            )
            .min(clip_x1);
            let y0 = clamp_floor_u32(ys.iter().copied().fold(f64::INFINITY, f64::min), clip_y1)
                .max(clip_y0);
            let y1 = clamp_ceil_u32(
                ys.iter().copied().fold(f64::NEG_INFINITY, f64::max),
                clip_y1,
            )
            .min(clip_y1);
            (raw, top_left, area, x0, x1, y0, y1)
        }
    };
    if !(area.is_finite() && area > 0.) || x1 <= x0 || y1 <= y0 {
        return;
    }
    let xs = [raw.screen[0][0], raw.screen[1][0], raw.screen[2][0]];
    let ys = [raw.screen[0][1], raw.screen[1][1], raw.screen[2][1]];
    for y in y0..y1 {
        let py = f64::from(y) + 0.5;
        for x in x0..x1 {
            let w = weights_at(xs, ys, f64::from(x) + 0.5, py);
            let mut iw = 0.;
            let mut zw = 0.;
            let mut covered = true;
            for i in 0..3 {
                if !(w[i] > 0. || (w[i] == 0. && top_left[i])) {
                    covered = false;
                    break;
                }
                let lambda = w[i] / area;
                iw += lambda * raw.inv_w[i];
                zw += lambda * raw.depth[i];
            }
            if !covered || !(iw.is_finite() && iw > 0.) || !(0. ..=1.).contains(&zw) {
                continue;
            }
            let depth32 = zw as f32;
            let index = (y - clip_y0) as usize * sim_width as usize + (x - clip_x0) as usize;
            if let Some(slot) = sim.get_mut(index)
                && depth32 < *slot
            {
                *slot = depth32;
            }
        }
    }
}

/// Extra margin on the simulated reject test in the band pass.
/// Kernel depth candidates are the scalar f64 depth narrowed
/// to f32 up to a few f64 ulps before the cast, so simulated
/// and serial stored depths differ by at most a cast-boundary
/// f32 ulp. Requiring this much more than the serial margins
/// keeps a simulated reject sound at the serial turn.
#[cfg(any(feature = "std", feature = "soft-executor"))]
const SIM_REJECT_MARGIN: f64 = 2e-7;

/// Classify one projected world triangle into a scratch entry.
/// Matches the retained stream builder: the per-triangle plan
/// proof gates kernel use, an ineligible triangle keeps its own
/// scalar entry, and neighbors are unaffected. The dynamic
/// serial path adds a whole-batch sliver guard on top; planning
/// in parallel ranges cannot reproduce that ordering, and the
/// retained streams establish that per-triangle classification
/// alone keeps the bytes identical to the scalar reference.
#[cfg(any(feature = "std", feature = "soft-executor"))]
fn world_entry_for(
    raw: Option<super::WorldTriRaw>,
    width: u32,
    height: u32,
    #[cfg(any(feature = "std", feature = "soft-executor"))] depth: &[f32],
) -> Option<super::WorldEntry> {
    let raw = raw?;
    // Mirror the serial culling decisions in
    // draw_world_triangle_raw, which returns before tripping
    // simd_batch_ok for culled or depth-rejected triangles.
    // A scratch Scalar entry for such a triangle would trip
    // the build guard and downgrade later plans that the
    // serial path keeps on SIMD, so thread count would change
    // pixels. Bounds culling needs no depth state. The depth
    // reject below runs against the batch-start buffer, which
    // is an upper bound for every later serial state (stored
    // depth only decreases within a batch), so a reject here
    // is also a reject serially at this triangle's turn. The
    // converse needs the turn-time depth, including occluders
    // earlier in this batch, so the band pass re-evaluates
    // each surviving Scalar entry against a simulated depth
    // buffer before applying the guard downgrade.
    let ys = [raw.screen[0][1], raw.screen[1][1], raw.screen[2][1]];
    let y0 = clamp_floor_u32(ys.iter().copied().fold(f64::INFINITY, f64::min), height);
    let y1 = clamp_ceil_u32(ys.iter().copied().fold(f64::NEG_INFINITY, f64::max), height);
    if y1 == 0 || y0 >= height {
        return None;
    }
    match super::SlimWorldTri::try_new(&raw, width, height) {
        super::Build::Plan(plan) => Some(super::WorldEntry::Plan(plan)),
        super::Build::Skip => None,
        super::Build::Ineligible => {
            #[cfg(any(feature = "std", feature = "soft-executor"))]
            {
                let xs = [raw.screen[0][0], raw.screen[1][0], raw.screen[2][0]];
                let x0 = clamp_floor_u32(xs.iter().copied().fold(f64::INFINITY, f64::min), width);
                let x1 =
                    clamp_ceil_u32(xs.iter().copied().fold(f64::NEG_INFINITY, f64::max), width);
                let cand_min = raw.depth.iter().copied().fold(f64::INFINITY, f64::min);
                if depth_rejects_rect(depth, width, x0, x1, y0, y1, cand_min) {
                    return None;
                }
            }
            Some(super::WorldEntry::Scalar(raw))
        }
    }
}

/// Rows spanned by one entry band index. World scratch
/// entries bucket into bands of this many rows so strip
/// runners visit only entries overlapping their chunk
/// instead of rescanning the whole batch per chunk.
#[cfg(any(feature = "std", feature = "soft-executor"))]
const BAND_ROWS: u32 = 16;

/// Triangles per scratch world segment. One build invocation
/// owns a whole segment, so its entries stay in batch order by
/// construction and culled triangles never take a slot. The
/// size is a power of two so a band reference packs its segment
/// and local position into one word with a shift.
#[cfg(any(feature = "std", feature = "soft-executor"))]
const WORLD_SEGMENT_TRIS: usize = 64;

#[cfg(any(feature = "std", feature = "soft-executor"))]
const WORLD_SEGMENT_SHIFT: u32 = 6;

#[cfg(any(feature = "std", feature = "soft-executor"))]
const _: () = assert!(WORLD_SEGMENT_TRIS == (1usize << WORLD_SEGMENT_SHIFT));

/// Pack a scratch segment position into a band reference.
#[cfg(any(feature = "std", feature = "soft-executor"))]
fn pack_world_segment_ref(segment: usize, local: usize) -> u32 {
    debug_assert!(local < WORLD_SEGMENT_TRIS);
    ((segment as u32) << WORLD_SEGMENT_SHIFT) | local as u32
}

/// Decode a packed scratch segment reference.
#[cfg(any(feature = "std", feature = "soft-executor"))]
fn unpack_world_segment_ref(reference: u32) -> (usize, usize) {
    (
        (reference >> WORLD_SEGMENT_SHIFT) as usize,
        (reference as usize) & (WORLD_SEGMENT_TRIS - 1),
    )
}

/// Entry at a dense scratch position: segments in order, then
/// local order. Positions past a segment's stored entries
/// (culled triangles and segment tails) read as `None`, which
/// keeps batch order across the gaps.
#[cfg(any(feature = "std", feature = "soft-executor"))]
fn scratch_world_slot(
    segments: &[Vec<Option<super::WorldEntry>>],
    position: usize,
) -> Option<super::WorldEntry> {
    let (segment, local) = (position / WORLD_SEGMENT_TRIS, position % WORLD_SEGMENT_TRIS);
    segments
        .get(segment)
        .and_then(|entries| entries.get(local))
        .copied()
        .flatten()
}

/// Mutable form of [`scratch_world_slot`].
#[cfg(any(feature = "std", feature = "soft-executor"))]
fn scratch_world_slot_mut(
    segments: &mut [Vec<Option<super::WorldEntry>>],
    position: usize,
) -> Option<&mut Option<super::WorldEntry>> {
    let (segment, local) = (position / WORLD_SEGMENT_TRIS, position % WORLD_SEGMENT_TRIS);
    segments
        .get_mut(segment)
        .and_then(|entries| entries.get_mut(local))
}

/// Append one entry to a segment under construction. Growth
/// reserves in small blocks instead of doubling, so retained
/// capacity tracks the segment's dense count within one block
/// rather than holding the whole segment size. On allocation
/// failure the caller abandons the build and falls back.
#[cfg(any(feature = "std", feature = "soft-executor"))]
fn push_scratch_world_entry(
    segment: &mut Vec<Option<super::WorldEntry>>,
    entry: super::WorldEntry,
) -> Result<(), ()> {
    if segment.len() == segment.capacity() {
        segment.try_reserve_exact(16).map_err(|_| ())?;
    }
    segment.push(Some(entry));
    Ok(())
}

/// Row range source for the band builder: one stored entry
/// and the rows it can draw into. `None` rows draw nothing.
#[cfg(any(feature = "std", feature = "soft-executor"))]
trait WorldBandEntry {
    fn band_rows(&self, height: u32) -> Option<(u32, u32)>;
}

#[cfg(any(feature = "std", feature = "soft-executor"))]
impl WorldBandEntry for super::WorldEntry {
    fn band_rows(&self, height: u32) -> Option<(u32, u32)> {
        world_entry_rows(self, height)
    }
}

#[cfg(any(feature = "std", feature = "soft-executor"))]
impl WorldBandEntry for Option<super::WorldEntry> {
    fn band_rows(&self, height: u32) -> Option<(u32, u32)> {
        match self {
            Some(entry) => entry.band_rows(height),
            None => None,
        }
    }
}

/// Row range an entry can draw into, as a superset of the
/// rows its rasterizer touches. `None` draws nothing.
#[cfg(any(feature = "std", feature = "soft-executor"))]
fn world_entry_rows(entry: &super::WorldEntry, height: u32) -> Option<(u32, u32)> {
    match entry {
        super::WorldEntry::Plan(plan) => Some((plan.y_start(), plan.y_end())),
        super::WorldEntry::Scalar(raw) => {
            let ys = [raw.screen[0][1], raw.screen[1][1], raw.screen[2][1]];
            let y0 = clamp_floor_u32(ys.iter().copied().fold(f64::INFINITY, f64::min), height);
            let y1 = clamp_ceil_u32(ys.iter().copied().fold(f64::NEG_INFINITY, f64::max), height);
            Some((y0, y1))
        }
    }
}

/// Build the row-band index over one entry source into
/// caller-owned buffers, so the scratch path reuses its vecs
/// across draws and steady state allocates nothing. The
/// source factory hands out a fresh iterator of (band
/// reference, entry) pairs in batch order; calling it twice
/// runs the counting and fill passes over the same entries.
/// Returns false on capacity failure; the buffers then hold
/// partial state and the caller owns the fallback policy (the
/// retained wrapper stores empty bands and strip runners scan
/// every entry, the scratch dispatch abandons the banded job).
/// Entry order inside each band is batch order, so per-pixel
/// blend and depth order matches serial replay.
///
/// Counting uses a difference array: each entry adds one at
/// its first band and subtracts one past its last, so a tall
/// entry costs two updates in the counting pass instead of
/// one visit per band spanned. The prefix transform turns
/// the differences into band offsets in place; difference
/// arithmetic wraps modulo 2^32, which is exact for every
/// count that fits the u32 offsets this index stores. The
/// fill pass still visits every band an entry spans to write
/// its reference there in batch order.
#[cfg(any(feature = "std", feature = "soft-executor"))]
fn build_world_bands_into<'a, E, I, F>(
    mut entries: F,
    height: u32,
    bands: &mut Vec<u32>,
    band_entries: &mut Vec<u32>,
    cursors: &mut Vec<u32>,
) -> bool
where
    E: WorldBandEntry + 'a,
    I: Iterator<Item = (u32, &'a E)> + 'a,
    F: FnMut() -> I,
{
    let bands_count = height.div_ceil(BAND_ROWS) as usize;
    bands.clear();
    if reserve_exact(bands, bands_count + 1).is_err() {
        return false;
    }
    bands.resize(bands_count + 1, 0);
    if bands_count == 0 {
        band_entries.clear();
        cursors.clear();
        return true;
    }
    for (_, entry) in entries() {
        if let Some((y0, y1)) = entry.band_rows(height)
            && y1 > y0
        {
            let first = (y0 / BAND_ROWS) as usize;
            let last = ((y1 - 1) / BAND_ROWS) as usize;
            bands[first] = bands[first].wrapping_add(1);
            bands[last + 1] = bands[last + 1].wrapping_sub(1);
        }
    }
    let mut count = 0u32;
    let mut offset = 0u32;
    for slot in bands.iter_mut().take(bands_count) {
        count = count.wrapping_add(*slot);
        *slot = offset;
        offset = offset.wrapping_add(count);
    }
    bands[bands_count] = offset;
    let total = offset as usize;
    band_entries.clear();
    // The prefix sum above is this frame's exact total, so
    // reserve exactly it instead of the theoretical bound of
    // one slot per entry per band. Capacity grows only when
    // a later total beats every total seen so far; once the
    // largest total has passed, steady state allocates
    // nothing.
    if reserve_exact(band_entries, total).is_err() {
        return false;
    }
    band_entries.resize(total, 0);
    cursors.clear();
    if reserve_exact(cursors, bands_count).is_err() {
        return false;
    }
    cursors.extend_from_slice(&bands[..bands_count]);
    for (reference, entry) in entries() {
        let Some((y0, y1)) = entry.band_rows(height) else {
            continue;
        };
        if y1 <= y0 {
            continue;
        }
        let first = (y0 / BAND_ROWS) as usize;
        let last = ((y1 - 1) / BAND_ROWS) as usize;
        for cursor in cursors.iter_mut().skip(first).take(last + 1 - first) {
            band_entries[*cursor as usize] = reference;
            *cursor += 1;
        }
    }
    true
}

/// Row-band index for one retained world stream, built once
/// beside the plans into fresh buffers. `None` on any builder
/// failure, and the strip runner falls back to scanning every
/// entry per chunk then. References are plan indices, the
/// same values the retained runner resolves through its list.
#[cfg(any(feature = "std", feature = "soft-executor"))]
fn build_world_bands(plans: &[Option<super::WorldEntry>], height: u32) -> Option<super::RowBands> {
    if height == 0 || plans.len() > u32::MAX as usize {
        return None;
    }
    let mut bands = Vec::new();
    let mut band_entries = Vec::new();
    let mut cursors = Vec::new();
    if build_world_bands_into(
        || {
            plans
                .iter()
                .enumerate()
                .map(|(index, entry)| (index as u32, entry))
        },
        height,
        &mut bands,
        &mut band_entries,
        &mut cursors,
    ) {
        Some(super::RowBands {
            offsets: bands,
            entries: band_entries,
        })
    } else {
        None
    }
}

/// Build one scratch segment from a batch triangle range, in
/// batch order. Returns false when a segment allocation fails;
/// the caller then abandons the whole build.
#[cfg(any(feature = "std", feature = "soft-executor"))]
#[allow(clippy::too_many_arguments)]
fn fill_scratch_world_segment_batch(
    segment: &mut Vec<Option<super::WorldEntry>>,
    triangles: &[[Vertex; 3]],
    matrix: &[[f32; 4]; 4],
    start: usize,
    end: usize,
    width: u32,
    height: u32,
    depth: &[f32],
) -> bool {
    segment.clear();
    for tri in &triangles[start..end] {
        if let Some(entry) = world_entry_for(
            project_raw_matrix(matrix, tri, width, height),
            width,
            height,
            depth,
        ) && push_scratch_world_entry(segment, entry).is_err()
        {
            return false;
        }
    }
    true
}

#[cfg(any(feature = "std", feature = "soft-executor"))]
fn strip_run_build_world(ptr: *mut core::ffi::c_void, top: u32, bottom: u32, id: usize) {
    let ctx = strip_ctx(ptr);
    let StripJob::BuildWorld { batch, proj } = ctx.job else {
        return;
    };
    let triangles = batch.vertices().as_chunks::<3>().0;
    let total = triangles.len();
    let segments = ctx.scratch_world_segments_ptr();
    let matrix = super::projection_matrix(proj, ctx.width, ctx.height);
    // SAFETY: The depth buffer is read-only during the build
    // job. The publisher blocks until every worker reports
    // done, and no raster job runs concurrently.
    let depth = unsafe { core::slice::from_raw_parts(ctx.depth_base, ctx.depth_len) };
    for segment_id in top..bottom {
        let start = segment_id as usize * WORLD_SEGMENT_TRIS;
        let end = (start + WORLD_SEGMENT_TRIS).min(total);
        // SAFETY: The pool partitioned the segment range into
        // disjoint ranges, the caller sized the segment headers
        // before dispatch, and this invocation owns segments
        // [top, bottom). The headers vec cannot reallocate while
        // the job runs: growth happens on the calling thread
        // before dispatch and the publisher blocks in this job
        // until every worker reports done. The oks slot write
        // follows the per-worker slot contract of `ctx.finish`.
        let built = unsafe {
            let segment = &mut *segments.add(segment_id as usize);
            let built = fill_scratch_world_segment_batch(
                segment, triangles, &matrix, start, end, ctx.width, ctx.height, depth,
            );
            if !built {
                *ctx.oks.add(id) = false;
            }
            built
        };
        if !built {
            return;
        }
    }
}

/// Build one scratch segment from flattened instance ranges,
/// in flattened order. Returns false when a segment allocation
/// fails; the caller then abandons the whole build.
#[cfg(all(any(feature = "std", feature = "soft-executor"), feature = "mesh3d"))]
#[allow(clippy::too_many_arguments)]
fn fill_scratch_world_segment_indexed(
    segment: &mut Vec<Option<super::WorldEntry>>,
    mesh: &crate::Mesh,
    instances: &[crate::Transform3D],
    base: &[[f32; 4]; 4],
    start: usize,
    end: usize,
    width: u32,
    height: u32,
    depth: &[f32],
) -> bool {
    segment.clear();
    let triangles = mesh.indices().as_chunks::<3>().0;
    let per_instance = triangles.len();
    if per_instance == 0 {
        return true;
    }
    let mut index = start;
    while index < end {
        let instance = index / per_instance;
        let offset = index % per_instance;
        let take = (per_instance - offset).min(end - index);
        let composed = crate::multiply_matrix(base, &instances[instance].columns());
        for step in 0..take {
            let indices = triangles[offset + step];
            let tri = indices.map(|i| mesh.vertices()[i as usize]);
            if let Some(entry) = world_entry_for(
                project_raw_matrix(&composed, &tri, width, height),
                width,
                height,
                depth,
            ) && push_scratch_world_entry(segment, entry).is_err()
            {
                return false;
            }
        }
        index += take;
    }
    true
}

#[cfg(all(any(feature = "std", feature = "soft-executor"), feature = "mesh3d"))]
fn strip_run_build_indexed(ptr: *mut core::ffi::c_void, top: u32, bottom: u32, id: usize) {
    let ctx = strip_ctx(ptr);
    let StripJob::BuildIndexed {
        mesh,
        instances,
        base,
    } = ctx.job
    else {
        return;
    };
    let total = mesh
        .indices()
        .as_chunks::<3>()
        .0
        .len()
        .saturating_mul(instances.len());
    let segments = ctx.scratch_world_segments_ptr();
    // SAFETY: Same read-only depth contract as the batch
    // build runner.
    let depth = unsafe { core::slice::from_raw_parts(ctx.depth_base, ctx.depth_len) };
    for segment_id in top..bottom {
        let start = segment_id as usize * WORLD_SEGMENT_TRIS;
        let end = (start + WORLD_SEGMENT_TRIS).min(total);
        // SAFETY: Same disjoint segment-range contract as the
        // batch build runner.
        let built = unsafe {
            let segment = &mut *segments.add(segment_id as usize);
            let built = fill_scratch_world_segment_indexed(
                segment, mesh, instances, &base, start, end, ctx.width, ctx.height, depth,
            );
            if !built {
                *ctx.oks.add(id) = false;
            }
            built
        };
        if !built {
            return;
        }
    }
}

#[cfg(any(feature = "std", feature = "soft-executor"))]
fn strip_run_build_flat(ptr: *mut core::ffi::c_void, top: u32, bottom: u32, id: usize) {
    let _ = id;
    let ctx = strip_ctx(ptr);
    let StripJob::BuildFlat { batch } = ctx.job else {
        return;
    };
    let sub = ctx.subtarget(0, 0);
    let triangles = batch.vertices().as_chunks::<3>().0;
    let entries = ctx.scratch_flat_ptr();
    for index in top..bottom {
        let entry = sub.flat_entry_for(&triangles[index as usize]);
        // SAFETY: Same disjoint-range contract as the batch
        // build runner.
        unsafe {
            entries.add(index as usize).write(entry);
        }
    }
}

#[cfg(any(feature = "std", feature = "soft-executor"))]
fn strip_run_scratch_world(ptr: *mut core::ffi::c_void, top: u32, bottom: u32, id: usize) {
    let ctx = strip_ctx(ptr);
    if !matches!(ctx.job, StripJob::ScratchWorld) {
        return;
    }
    let segments = ctx.scratch_world_segments();
    let (offsets, entries) = ctx.scratch_world_bands();
    // The scratch build proved the index before dispatch, so an
    // empty offsets vec here can only mean the pre-build state.
    let bands = (!offsets.is_empty()).then_some((offsets, entries));
    strip_run_world_entries(
        ctx,
        |reference| {
            let (segment, local) = unpack_world_segment_ref(reference);
            segments
                .get(segment)
                .and_then(|entries| entries.get(local))
                .and_then(Option::as_ref)
        },
        segments.iter().flat_map(|entries| entries.iter()).flatten(),
        bands,
        top,
        bottom,
        id,
    );
}

#[cfg(any(feature = "std", feature = "soft-executor"))]
fn strip_run_scratch_flat(ptr: *mut core::ffi::c_void, top: u32, bottom: u32, id: usize) {
    let ctx = strip_ctx(ptr);
    if !matches!(ctx.job, StripJob::ScratchFlat) {
        return;
    }
    strip_run_flat_entries(ctx, ctx.scratch_flat(), top, bottom, id);
}

impl Target<'_> {
    #[cfg(feature = "soft")]
    fn kernel_width(&self) -> u8 {
        #[cfg(test)]
        if let Some(lanes) = self.lanes_override {
            return lanes;
        }
        super::pick_lanes()
    }

    /// Dispatch one batch over the pool strips. Returns false on
    /// the single-thread path, where callers keep the serial code
    /// unchanged. Small targets and empty batches stay serial so
    /// dispatch cost never dominates. Depth minima and guard
    /// flags merge back after the join.
    /// Publish one pool job over `[0, y1)` and wait for every
    /// worker. Row jobs pass the target height. Plan-build jobs
    /// pass a triangle count instead and read the range as
    /// triangle indices; the pool only splits ranges.
    #[cfg(any(feature = "std", feature = "soft-executor"))]
    fn run_ranges(
        &mut self,
        job: StripJob<'_>,
        run: super::pool::StripRun,
        y1: u32,
        chunks_per_thread: u32,
        min_chunk: u32,
    ) {
        let pool = self.pool.expect("run_ranges requires a pool");
        // SAFETY: The publishing thread owns the scratch here.
        // Build jobs sized the vecs before dispatch and the
        // previous job joined, so no worker aliases them.
        // Workers receive only these base pointers and write
        // disjoint ranges through computed offsets.
        let (scratch_world_segments_base, scratch_flat_base) = unsafe {
            let scratch = &mut *self.scratch.get();
            (
                scratch.world_segments.as_mut_ptr(),
                scratch.flat.as_mut_ptr(),
            )
        };
        // Raster jobs fill their rows with a deferred clear
        // color before drawing. Clear jobs paint their own
        // rows and build jobs write scratch entries only, so
        // both carry no pending color.
        let pending_clear = match &job {
            StripJob::Clear { .. } | StripJob::BuildWorld { .. } | StripJob::BuildFlat { .. } => {
                None
            }
            #[cfg(feature = "mesh3d")]
            StripJob::BuildIndexed { .. } => None,
            _ => self.pending_clear,
        };
        let mut ctx = StripCtx {
            pixels_base: self.pixels.as_mut_ptr(),
            depth_base: self.depth.as_mut_ptr(),
            depth_len: self.depth.len(),
            cache: self.cache as *const _,
            scratch: self.scratch as *const _,
            scratch_world_segments_base,
            scratch_flat_base,
            width: self.width,
            height: self.height,
            format: self.format,
            stride: self.stride,
            mins: pool.result_ptrs().0,
            oks: pool.result_ptrs().1,
            track_depth_min: self.track_depth_min,
            pending_clear,
            #[cfg(test)]
            lanes_override: self.lanes_override,
            #[cfg(test)]
            skip_simd: self.skip_simd,
            job,
        };
        pool.run(
            &mut ctx as *mut StripCtx<'_> as *mut core::ffi::c_void,
            run,
            0,
            y1,
            chunks_per_thread,
            min_chunk,
        );
    }

    #[cfg(any(feature = "std", feature = "soft-executor"))]
    fn run_strips(&mut self, job: StripJob<'_>, run: super::pool::StripRun) {
        let threads = self.pool.expect("run_strips requires a pool").threads();
        // BatchZ span jobs visit the simulated loop steps per
        // chunk and skip the ones outside their rows, so the
        // per-chunk scan is a row test per step instead of the
        // full rect geometry. Measured on the integrated tree,
        // the coarsest split still lost strip balance on
        // fallback and depth class batches (fallback draw up
        // 27 percent at eight threads), while two chunks per
        // thread kept the rescan saving and measured neutral
        // or better on every bench mode, so BatchZ keeps the
        // two-chunk split below with the sixteen row minimum.
        // The retained stream,
        // flat scratch and backdrop runners also visit every
        // entry per chunk. At the eight row minimum they rescan
        // the whole entry list once per chunk, which for long
        // lists measured far more instructions than the balance
        // the fine split bought, while short lists (a handful of
        // depth quads) gain nothing from the rescan saving and
        // lose balance to coarse chunks. So the coarse split
        // applies only once the entry list is long enough for
        // rescans to dominate.
        let entries = match &job {
            StripJob::FlatStream { index } => match &self.cache_ref()[*index].kind {
                super::CacheKind::Flat(plans) => plans.len(),
                super::CacheKind::World { .. } => 0,
            },
            StripJob::WorldStream { index } => match &self.cache_ref()[*index].kind {
                super::CacheKind::World { plans, .. } => plans.len(),
                super::CacheKind::Flat(_) => 0,
            },
            // SAFETY: Only the calling thread touches the scratch
            // here, before dispatch.
            StripJob::ScratchFlat => unsafe { (*self.scratch.get()).flat.len() },
            StripJob::Backdrop { batch } => batch.vertices().as_chunks::<3>().0.len(),
            _ => 0,
        };
        let (chunks_per_thread, min_chunk) = match &job {
            // One chunk on a single-thread pool: large triangles
            // overlap every row band, so a second chunk on the
            // only worker repeats their setup serially (measured
            // sunward draw up 48 percent at one thread), while
            // wider pools keep the balance the split buys.
            StripJob::BatchZ { .. } => (u32::from(threads > 1) + 1, 16),
            StripJob::FlatStream { .. }
            | StripJob::WorldStream { .. }
            | StripJob::ScratchFlat
            | StripJob::Backdrop { .. }
                if entries >= 512 =>
            {
                (4, 16)
            }
            // The banded world runners visit only entries
            // overlapping their chunk, but each visit still
            // pays the per-entry raster setup for the rows it
            // draws. At the old fine split a triangle spanning
            // several chunks paid that setup once per chunk; at
            // four chunks per thread with a 16-row floor it
            // pays once per 16-row band it spans, near the
            // minimum the band index allows, while enough
            // chunks remain for dynamic balance. Measured on
            // the Sunward scene at eight threads, this split
            // cut instructions 8 percent and draw time 7
            // percent against the fine split, and two chunks
            // per thread gave the balance back.
            StripJob::ScratchWorld => (4, 16),
            StripJob::WorldStream { index }
                if entries >= 512
                    && matches!(&self.cache_ref()[*index].kind, super::CacheKind::World { bands, .. } if bands.is_some()) =>
            {
                (4, 16)
            }
            // Clear fill work is uniform across rows, so coarse
            // chunks keep balance while fine splits pay per-chunk
            // setup and atomic grabs. Measured at 800 by 520 and
            // eight threads, 32-row chunks beat the fine split on
            // both the clear alone and clear plus draw.
            StripJob::Clear { .. } => (2, 32),
            _ => (8, 8),
        };
        let consumes_pending = !matches!(job, StripJob::Clear { .. });
        self.run_ranges(job, run, self.height, chunks_per_thread, min_chunk);
        if consumes_pending {
            // The strips filled their rows with the deferred
            // color before drawing, so it is fully applied.
            self.pending_clear = None;
        }
        let pool = self.pool.expect("run_strips requires a pool");
        let mut min_depth = f32::INFINITY;
        let mut all_ok = true;
        for id in 0..threads {
            // Idle workers keep the neutral slot values the pool
            // reset at publish, so they cannot move the merge.
            min_depth = min_depth.min(pool.mins()[id]);
            all_ok &= pool.oks()[id];
        }
        if min_depth < self.depth_min {
            self.depth_min = min_depth;
        }
        self.simd_batch_ok = all_ok;
    }

    #[cfg(any(feature = "std", feature = "soft-executor"))]
    #[cfg(not(test))]
    fn strips_enabled(&self) -> bool {
        // Strip jobs replay premultiplied RGBA8 writers. Other
        // formats stay on the calling thread.
        self.format == PixelFormat::Rgba8Premultiplied && self.pool.is_some() && self.height >= 64
    }

    #[cfg(all(test, any(feature = "std", feature = "soft-executor")))]
    fn strips_enabled(&self) -> bool {
        self.format == PixelFormat::Rgba8Premultiplied
            && self.pool.is_some()
            && self.height >= 64
            && !self.skip_simd
    }

    #[cfg(any(feature = "std", feature = "soft-executor"))]
    pub(crate) fn dispatch_batch_z<const IGNORE_Z: bool>(&mut self, batch: &Batch) -> bool {
        if !self.strips_enabled() || batch.vertices().is_empty() {
            return false;
        }
        // Small batches stay serial: waking parked workers costs
        // more than the draw saves when the covered area is tiny.
        // The estimate caps each triangle's bounding box so wide
        // spans on the fast rect path cannot dominate it. A mixed
        // batch dispatches sooner: its general triangles pay the
        // serial span walk, while rect-only batches would pay
        // more in per-strip rescans than the split saves.
        let est = flat_work_estimate(batch, FLAT_DISPATCH_MIN_WORK);
        // A parked pool pays the wake latency on this job, so a
        // mixed batch under the cold floor draws inline on the
        // calling thread instead of waking workers it would not
        // repay. A pool that just finished a job still has its
        // workers spinning, and the hot floor applies.
        let mixed_min = if self
            .pool
            .expect("dispatch requires a pool")
            .workers_parked()
        {
            FLAT_DISPATCH_MIXED_COLD_MIN_WORK
        } else {
            FLAT_DISPATCH_MIXED_MIN_WORK
        };
        if est < FLAT_DISPATCH_MIN_WORK
            && (est < mixed_min
                || flat_samples_all_rect_pairs::<IGNORE_Z>(batch, self.width, self.height))
        {
            return false;
        }
        self.simd_batch_ok = true;
        if batch.retained() && self.resolve_flat_stream(batch) {
            self.run_strips(StripJob::FlatStream { index: 0 }, strip_run_flat_stream);
            return true;
        }
        if !IGNORE_Z && self.build_scratch_flat(batch) {
            self.run_strips(StripJob::ScratchFlat, strip_run_scratch_flat);
            return true;
        }
        // Simulate the serial loop's rect-pair consumption once
        // here, so strips skip steps outside their rows instead
        // of re-running the rect geometry per chunk. On capacity
        // failure the steps stay empty and strips scan as before.
        let _ = self.build_batch_steps::<IGNORE_Z>(batch);
        self.run_strips(
            StripJob::BatchZ {
                batch,
                ignore_z: IGNORE_Z,
            },
            strip_run_batch_z,
        );
        true
    }

    /// Simulate one dynamic batch's loop steps into the scratch
    /// for the BatchZ strip job. Runs on the calling thread
    /// before dispatch; capacity persists across draws.
    #[cfg(any(feature = "std", feature = "soft-executor"))]
    fn build_batch_steps<const IGNORE_Z: bool>(&mut self, batch: &Batch) -> bool {
        // SAFETY: Only the calling thread touches the scratch
        // here; no strip job runs while it builds.
        let scratch = unsafe { &mut *self.scratch.get() };
        batch_z_steps::<IGNORE_Z>(batch, self.width, self.height, &mut scratch.batch_steps)
    }

    #[cfg(any(feature = "std", feature = "soft-executor"))]
    fn dispatch_world_batch(&mut self, batch: &Batch, proj: &super::Projection) -> bool {
        if !self.strips_enabled() || batch.vertices().is_empty() {
            return false;
        }
        // Sampled projected area estimates serial work: a handful
        // of huge triangles costs as much as a dense small batch,
        // and both stay off the pool only below the threshold.
        if world_work_estimate(
            batch,
            proj,
            self.width,
            self.height,
            WORLD_DISPATCH_MIN_WORK,
        ) < WORLD_DISPATCH_MIN_WORK
        {
            return false;
        }
        if batch.retained() && self.resolve_world_stream(batch, proj).is_some() {
            self.run_strips(StripJob::WorldStream { index: 0 }, strip_run_world_stream);
            return true;
        }
        if self.build_scratch_world(batch, proj) {
            self.run_strips(StripJob::ScratchWorld, strip_run_scratch_world);
            return true;
        }
        self.run_strips(StripJob::WorldBatch { batch, proj }, strip_run_world_batch);
        true
    }

    #[cfg(all(any(feature = "std", feature = "soft-executor"), feature = "mesh3d"))]
    fn dispatch_indexed(
        &mut self,
        mesh: &crate::Mesh,
        instances: &[crate::Transform3D],
        base: &[[f32; 4]; 4],
    ) -> bool {
        if !self.strips_enabled() || instances.is_empty() || mesh.indices().is_empty() {
            return false;
        }
        let total = instances
            .len()
            .saturating_mul(mesh.indices().as_chunks::<3>().0.len());
        if total < WORLD_DISPATCH_MIN_TRIS {
            return false;
        }
        if self.build_scratch_indexed(mesh, instances, base) {
            self.run_strips(StripJob::ScratchWorld, strip_run_scratch_world);
            return true;
        }
        self.run_strips(
            StripJob::IndexedWorld {
                mesh,
                instances,
                base: *base,
            },
            strip_run_indexed,
        );
        true
    }

    #[cfg(any(feature = "std", feature = "soft-executor"))]
    pub(crate) fn dispatch_clear(
        &mut self,
        color: crate::Color,
        fill_depth: bool,
        parallel_ahead: bool,
    ) -> bool {
        if !self.strips_enabled() || self.y_offset != 0 {
            return false;
        }
        // Waking parked workers costs more than a small fill
        // saves, so a standalone clear stays serial below the
        // pixel threshold. When dispatched draws follow in the
        // same composition, the wake is already paid and the
        // parallel fill is pure win.
        if !parallel_ahead
            && u64::from(self.width) * u64::from(self.height) < CLEAR_DISPATCH_MIN_PIXELS
        {
            return false;
        }
        self.run_strips(StripJob::Clear { color, fill_depth }, strip_run_clear);
        true
    }

    #[cfg(any(feature = "std", feature = "soft-executor"))]
    fn dispatch_backdrop(&mut self, batch: &Batch) -> bool {
        if !self.strips_enabled() || batch.vertices().is_empty() {
            return false;
        }
        if backdrop_work_estimate(batch, self.width, self.height, BACKDROP_DISPATCH_MIN_WORK)
            < BACKDROP_DISPATCH_MIN_WORK
        {
            return false;
        }
        self.run_strips(StripJob::Backdrop { batch }, strip_run_backdrop);
        true
    }

    /// Size the world scratch segments for `total` triangles.
    /// Only the calling thread touches the scratch here; no
    /// strip job runs while it sizes. Capacity persists across
    /// draws, so steady state allocates nothing. Segment
    /// headers past the active count keep their buffers, and
    /// active segments keep their stale entries: both build
    /// jobs clear their segment before appending, so stale
    /// contents are never read.
    #[cfg(any(feature = "std", feature = "soft-executor"))]
    fn scratch_world_size(&mut self, total: usize) -> bool {
        if u32::try_from(total).is_err() {
            return false;
        }
        let segments = total.div_ceil(WORLD_SEGMENT_TRIS);
        // SAFETY: Only the calling thread touches the scratch
        // here; no strip job runs while it sizes.
        let scratch = unsafe { &mut *self.scratch.get() };
        if scratch.world_segments.len() < segments {
            if reserve_exact(&mut scratch.world_segments, segments).is_err() {
                return false;
            }
            scratch.world_segments.resize(segments, Vec::new());
        }
        scratch.world_total = total;
        scratch.world_segment_count = segments;
        true
    }

    /// Whether the last build job reported no allocation
    /// failure. Build jobs write only their worker's oks slot,
    /// which the pool reset before the job, so any false slot
    /// here is a failed segment append.
    #[cfg(any(feature = "std", feature = "soft-executor"))]
    fn scratch_build_ok(&self) -> bool {
        self.pool
            .expect("scratch build requires a pool")
            .oks()
            .iter()
            .all(|ok| *ok)
    }

    /// Size the flat scratch for `total` entries and clear it.
    /// Same calling-thread contract as `scratch_world_size`.
    #[cfg(any(feature = "std", feature = "soft-executor"))]
    fn scratch_flat_size(&mut self, total: usize) -> bool {
        if u32::try_from(total).is_err() {
            return false;
        }
        // SAFETY: Only the calling thread touches the scratch
        // here; no strip job runs while it sizes.
        let scratch = unsafe { &mut *self.scratch.get() };
        scratch.flat.clear();
        if reserve_exact(&mut scratch.flat, total).is_err() {
            return false;
        }
        scratch.flat.resize(total, None);
        true
    }

    /// Bucket the built world entries into row bands on the
    /// calling thread. Entry order inside each band is batch
    /// order, so per-pixel blend and depth order matches the
    /// serial draw exactly. Returns false on capacity failure.
    #[cfg(any(feature = "std", feature = "soft-executor"))]
    fn band_scratch_world(&mut self) -> bool {
        let height = self.height;
        // SAFETY: Only the calling thread touches the scratch
        // here; no strip job runs while it buckets.
        let scratch = unsafe { &mut *self.scratch.get() };
        // Serial guard parity: the single-threaded path turns
        // every entry after the first ineligible one scalar.
        // Mirror that ordering here so thread count cannot
        // change pixels. Build-time classification tested
        // ineligible entries against the batch-start depth, so
        // an entry an earlier same-batch occluder rejects at
        // its serial turn still looks drawable here. Re-evaluate
        // each Scalar entry against the turn-time depth instead:
        // fold earlier entries into a buffer over just this
        // entry's rect, seeded from the batch-start depth, and
        // drop the entry when the serial reject proof fires on
        // it, so it cannot trip the guard. The first entry the
        // simulation cannot reject trips the guard exactly as
        // serial drawing does, and no later entry needs
        // simulating.
        let width = self.width;
        let pixels = width as usize * height as usize;
        // Dense position range over the active segments,
        // segment tails included: positions past a segment's
        // stored entries read as empty, so batch order scans
        // below stay simple index loops.
        let positions = scratch.world_segment_count * WORLD_SEGMENT_TRIS;
        // Stored entries only: segment tails past the stored
        // entries read empty in every scan below either way.
        let any_scalar = scratch.world_segments[..scratch.world_segment_count]
            .iter()
            .flatten()
            .any(|entry| matches!(entry, Some(super::WorldEntry::Scalar(_))));
        if any_scalar && self.depth.len() == pixels {
            // Localized evaluation may spend at most four
            // full-frame scans of counted overlap visits
            // before switching to the full-frame simulation,
            // which folds each earlier entry once. Both
            // evaluations decide the same reject, so the
            // bound only picks the cheaper path; the exact
            // bounding-box budget it replaces cost an O(n)
            // precompute over every entry, more than the
            // simulation it bounded on dense batches.
            let budget: u64 = (pixels as u64).saturating_mul(4);
            let mut visits: u64 = 0;
            // Once set, `sim_depth` holds the full-frame
            // simulation with this many leading entries folded in.
            let mut full_applied: Option<usize> = None;
            for index in 0..positions {
                let Some(super::WorldEntry::Scalar(raw)) =
                    scratch_world_slot(&scratch.world_segments, index)
                else {
                    continue;
                };
                let (x0, x1, y0, y1) =
                    world_entry_bounds(super::WorldEntry::Scalar(raw), width, height);
                let cand_min = raw.depth.iter().copied().fold(f64::INFINITY, f64::min);
                // An empty rect reads no stored depth in either
                // path, so it needs no simulation margin.
                let cand_eff = if x1 > x0 && y1 > y0 {
                    cand_min - SIM_REJECT_MARGIN
                } else {
                    cand_min
                };
                let mut rejected = x1 <= x0 || y1 <= y0;
                if rejected {
                    rejected = cand_eff > 1e-5;
                }
                if x1 > x0 && y1 > y0 {
                    let mut switch_to_full = full_applied.is_some();
                    if !switch_to_full {
                        let rect_w = (x1 - x0) as usize;
                        let rect_h = (y1 - y0) as usize;
                        // Size once to a full frame, the largest
                        // rect or simulation this target can ask
                        // for, so later growth never allocates.
                        // Clear first: reserving against the
                        // previous rect length would grow past
                        // the frame size on every switch.
                        scratch.sim_depth.clear();
                        if reserve_exact(&mut scratch.sim_depth, pixels).is_ok() {
                            scratch.sim_depth.resize(rect_w * rect_h, 0.);
                            for (row, yy) in (y0..y1).enumerate() {
                                let base = yy as usize * width as usize + x0 as usize;
                                scratch.sim_depth[row * rect_w..(row + 1) * rect_w]
                                    .copy_from_slice(&self.depth[base..base + rect_w]);
                            }
                            rejected = depth_rejects_rect(
                                &scratch.sim_depth,
                                rect_w as u32,
                                0,
                                rect_w as u32,
                                0,
                                rect_h as u32,
                                cand_eff,
                            );
                            for earlier in 0..index {
                                if rejected {
                                    break;
                                }
                                let Some(entry) =
                                    scratch_world_slot(&scratch.world_segments, earlier)
                                else {
                                    continue;
                                };
                                let (ex0, ex1, ey0, ey1) = world_entry_bounds(entry, width, height);
                                let (cx0, cy0) = (ex0.max(x0), ey0.max(y0));
                                let (cx1, cy1) = (ex1.min(x1), ey1.min(y1));
                                if cx1 <= cx0 || cy1 <= cy0 {
                                    continue;
                                }
                                visits = visits
                                    .saturating_add(u64::from(cx1 - cx0) * u64::from(cy1 - cy0));
                                apply_world_entry_depth(
                                    entry,
                                    &mut scratch.sim_depth,
                                    rect_w as u32,
                                    cx0,
                                    cy0,
                                    cx1,
                                    cy1,
                                );
                                if visits > budget {
                                    switch_to_full = true;
                                    break;
                                }
                                rejected = depth_rejects_rect(
                                    &scratch.sim_depth,
                                    rect_w as u32,
                                    0,
                                    rect_w as u32,
                                    0,
                                    rect_h as u32,
                                    cand_eff,
                                );
                            }
                        }
                    }
                    if switch_to_full {
                        if full_applied.is_none() {
                            scratch.sim_depth.clear();
                            if reserve_exact(&mut scratch.sim_depth, pixels).is_ok() {
                                scratch.sim_depth.extend_from_slice(&self.depth[..]);
                                full_applied = Some(0);
                            }
                        }
                        if let Some(applied) = full_applied {
                            for earlier in applied..index {
                                if let Some(entry) =
                                    scratch_world_slot(&scratch.world_segments, earlier)
                                {
                                    apply_world_entry_depth(
                                        entry,
                                        &mut scratch.sim_depth,
                                        width,
                                        0,
                                        0,
                                        width,
                                        height,
                                    );
                                }
                            }
                            full_applied = Some(index + 1);
                            rejected = depth_rejects_rect(
                                &scratch.sim_depth,
                                width,
                                x0,
                                x1,
                                y0,
                                y1,
                                cand_eff,
                            );
                        }
                    }
                }
                if rejected {
                    if let Some(slot) = scratch_world_slot_mut(&mut scratch.world_segments, index) {
                        *slot = None;
                    }
                    continue;
                }
                for later in index + 1..positions {
                    if let Some(slot) = scratch_world_slot_mut(&mut scratch.world_segments, later)
                        && let Some(super::WorldEntry::Plan(plan)) = slot
                    {
                        *slot = Some(super::WorldEntry::Scalar(plan.raw()));
                    }
                }
                break;
            }
        } else if any_scalar {
            let mut guard_tripped = false;
            for position in 0..positions {
                let Some(slot) = scratch_world_slot_mut(&mut scratch.world_segments, position)
                else {
                    continue;
                };
                match slot {
                    Some(super::WorldEntry::Scalar(_)) => guard_tripped = true,
                    Some(super::WorldEntry::Plan(plan)) if guard_tripped => {
                        *slot = Some(super::WorldEntry::Scalar(plan.raw()));
                    }
                    _ => {}
                }
            }
        }
        let segments = &scratch.world_segments[..scratch.world_segment_count];
        build_world_bands_into(
            || {
                segments.iter().enumerate().flat_map(|(segment, entries)| {
                    entries
                        .iter()
                        .enumerate()
                        .map(move |(local, entry)| (pack_world_segment_ref(segment, local), entry))
                })
            },
            height,
            &mut scratch.world_bands,
            &mut scratch.world_band_entries,
            &mut scratch.band_cursors,
        )
    }

    /// Project and plan one dynamic world batch into the
    /// scratch segments in parallel. The pool range counts
    /// segments, one grab per segment, so every segment is
    /// built by a single invocation in batch order. Returns
    /// false when capacity cannot be reserved, leaving the
    /// per-strip batch job as the fallback.
    #[cfg(any(feature = "std", feature = "soft-executor"))]
    fn build_scratch_world(&mut self, batch: &Batch, proj: &super::Projection) -> bool {
        let total = batch.vertices().as_chunks::<3>().0.len();
        if !self.scratch_world_size(total) {
            return false;
        }
        let segments = total.div_ceil(WORLD_SEGMENT_TRIS);
        self.run_ranges(
            StripJob::BuildWorld { batch, proj },
            strip_run_build_world,
            segments as u32,
            32,
            1,
        );
        if !self.scratch_build_ok() {
            return false;
        }
        self.band_scratch_world()
    }

    /// Project and plan one indexed draw into the scratch
    /// segments in parallel over flattened (instance,
    /// triangle) segment ranges. Returns false on capacity
    /// failure, leaving the per-strip indexed job as fallback.
    #[cfg(all(any(feature = "std", feature = "soft-executor"), feature = "mesh3d"))]
    fn build_scratch_indexed(
        &mut self,
        mesh: &crate::Mesh,
        instances: &[crate::Transform3D],
        base: &[[f32; 4]; 4],
    ) -> bool {
        let Some(total) = mesh
            .indices()
            .as_chunks::<3>()
            .0
            .len()
            .checked_mul(instances.len())
        else {
            return false;
        };
        if !self.scratch_world_size(total) {
            return false;
        }
        let segments = total.div_ceil(WORLD_SEGMENT_TRIS);
        self.run_ranges(
            StripJob::BuildIndexed {
                mesh,
                instances,
                base: *base,
            },
            strip_run_build_indexed,
            segments as u32,
            32,
            1,
        );
        if !self.scratch_build_ok() {
            return false;
        }
        self.band_scratch_world()
    }

    /// Plan one dynamic flat batch into the scratch in parallel
    /// triangle ranges. Returns false on the same eligibility
    /// exits as the retained builder, leaving the per-strip span
    /// job as the fallback for rect and z-crossing batches.
    #[cfg(any(feature = "std", feature = "soft-executor"))]
    fn build_scratch_flat(&mut self, batch: &Batch) -> bool {
        if !self.flat_batch_eligible(batch) {
            return false;
        }
        let total = batch.vertices().as_chunks::<3>().0.len();
        if !self.scratch_flat_size(total) {
            return false;
        }
        self.run_ranges(
            StripJob::BuildFlat { batch },
            strip_run_build_flat,
            total as u32,
            32,
            8,
        );
        // Serial guard parity (see band_scratch_world): entries
        // after the first scalar replay scalar here too, so
        // thread count cannot change pixels.
        {
            // SAFETY: Only the calling thread touches the scratch
            // here; no strip job runs while it downgrades.
            let scratch = unsafe { &mut *self.scratch.get() };
            let triangles = batch.vertices().as_chunks::<3>().0;
            let mut guard_tripped = false;
            for (entry, tri) in scratch.flat.iter_mut().zip(triangles.iter()) {
                match entry {
                    Some(super::FlatEntry::Scalar(_)) => guard_tripped = true,
                    Some(super::FlatEntry::Plan(_)) if guard_tripped => {
                        *entry = Some(super::FlatEntry::Scalar(*tri));
                    }
                    _ => {}
                }
            }
        }
        true
    }

    /// Try the slim-plan kernel for one general triangle. The
    /// batch guard is monotonic: the first triangle whose plan
    /// fails turns the rest of the batch scalar. Triangles that
    /// already drew passed their own plan proofs.
    #[cfg(feature = "soft")]
    pub(crate) fn try_rasterize_soft(&mut self, span: &Span) -> bool {
        if self.format != PixelFormat::Rgba8Premultiplied {
            return false;
        }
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
        match super::SlimTri::try_new_ordered(
            xs,
            ys,
            colors,
            span.area,
            span.span_prod,
            span.x_start,
            span.x_end,
            span.y_start_raw,
            span.y_end_raw,
        ) {
            super::Build::Plan(plan) => {
                match self.kernel_width() {
                    8 => self.rasterize_soft_flat::<8>(&span.tri, &plan),
                    16 => self.rasterize_soft_flat::<16>(&span.tri, &plan),
                    _ => self.rasterize_soft_flat::<4>(&span.tri, &plan),
                }
                true
            }
            super::Build::Skip => false,
            super::Build::Ineligible => {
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
            let index = (y - self.y_offset) as usize * self.stride + x as usize * 4;
            self.blend_gradient_at(index, w, area, [&tri[0], &tri[1], &tri[2]]);
        }
    }

    #[cfg(feature = "soft")]
    fn rasterize_soft_flat<const L: usize>(&mut self, tri: &[Node; 3], plan: &super::SlimTri) {
        // The opaque row loop keeps no translucent resync state.
        // Splitting on the blend at compile time drops those
        // branches and their live values from the opaque loop.
        if plan.blend() == super::BlendMode::Opaque {
            self.rasterize_soft_flat_impl::<L, true>(tri, plan);
        } else {
            self.rasterize_soft_flat_impl::<L, false>(tri, plan);
        }
    }

    #[cfg(feature = "soft")]
    fn rasterize_soft_flat_impl<const L: usize, const OPAQUE: bool>(
        &mut self,
        tri: &[Node; 3],
        plan: &super::SlimTri,
    ) {
        let top_left = plan.top_left();
        let area = plan.area();
        let premultiply = plan.premultiply();
        let y_lo = plan.y_start().max(self.strip_top);
        let y_hi = plan.y_end().min(self.strip_bottom);
        if y_lo >= y_hi {
            return;
        }
        let step_q = plan.step_q();
        let alpha_step_q = plan.alpha_step_q();
        let step_q_y = plan.step_q_y();
        let alpha_step_q_y = plan.alpha_step_q_y();
        let blend = if OPAQUE {
            super::BlendMode::Opaque
        } else {
            plan.blend()
        };
        let const_alpha_q = plan.const_alpha_q();
        // Narrow triangles: per-row span setup costs more than the
        // scalar scan over the bounding box, and the scalar path
        // is exact, so small triangles skip the kernel machinery.
        if plan.x_end() - plan.x_start() < 32 {
            for y in y_lo..y_hi {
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
        let mut walk = SpanWalk::new(
            plan.step_w_x(),
            plan.inv_step_w_x(),
            step_w_y,
            plan.guard_eps(),
        );
        let mut w0 = weights_at(
            plan.xs(),
            plan.ys(),
            f64::from(plan.x_start()) + 0.5,
            f64::from(y_lo) + 0.5,
        );
        // Row accumulator anchored at the triangle top, not
        // at this strip's first row. Seeding at the last
        // resync row at or above y_lo and stepping down with
        // the same fixed steps the serial path uses makes the
        // state at every row identical for any strip split, so
        // thread count cannot change pixels. The seed converts
        // straight to i64: the bounding-box corner can lie far
        // outside a thin triangle, where the extrapolated
        // source exceeds i32 range and a saturating cast would
        // lose it before horizontal stepping reaches covered
        // pixels. Plan guards bound the extrapolation far
        // inside i64. Resyncs every 256 rows from the triangle
        // top keep drift under the quarter-byte bound the plan
        // width guard proves.
        let tri_top = plan.y_start();
        let anchor_y = tri_top + ((y_lo - tri_top) / 256) * 256;
        let anchor_w = if anchor_y == y_lo {
            w0
        } else {
            weights_at(
                plan.xs(),
                plan.ys(),
                f64::from(plan.x_start()) + 0.5,
                f64::from(anchor_y) + 0.5,
            )
        };
        let mut acc_row = [0i64; 3];
        let mut alpha_row: i64;
        {
            let src = src_from_weights(anchor_w, area, [&tri[0], &tri[1], &tri[2]]);
            let rows_down = i64::from(y_lo - anchor_y);
            for c in 0..3 {
                acc_row[c] = round_i64(src[c] * premultiply * 255. * 65_536.)
                    + i64::from(step_q_y[c]) * rows_down;
            }
            alpha_row = round_i64(src[3] * 16_777_216.) + i64::from(alpha_step_q_y) * rows_down;
        }
        walk.resync(
            plan.step_w_x(),
            plan.inv_step_w_x(),
            plan.guard_eps(),
            plan.x_start(),
            &anchor_w,
        );
        walk.step_down(i64::from(y_lo - anchor_y));
        for y in y_lo..y_hi {
            let py = f64::from(y) + 0.5;
            if (y - tri_top) % 256 == 0 {
                w0 = weights_at(plan.xs(), plan.ys(), f64::from(plan.x_start()) + 0.5, py);
                if y != y_lo {
                    let src = src_from_weights(w0, area, [&tri[0], &tri[1], &tri[2]]);
                    for c in 0..3 {
                        acc_row[c] = round_i64(src[c] * premultiply * 255. * 65_536.);
                    }
                    alpha_row = round_i64(src[3] * 16_777_216.);
                }
                walk.resync(
                    plan.step_w_x(),
                    plan.inv_step_w_x(),
                    plan.guard_eps(),
                    plan.x_start(),
                    &w0,
                );
            }
            let (outer_first, first, last, outer_last) = walk
                .span(
                    plan.step_w_x(),
                    plan.guard_eps(),
                    plan.x_start(),
                    plan.x_end(),
                    &w0,
                )
                .unwrap_or_else(|| {
                    interior_span(
                        plan.step_w_x(),
                        plan.inv_step_w_x(),
                        plan.guard_eps(),
                        plan.x_start(),
                        plan.x_end(),
                        &w0,
                    )
                });
            walk.step_row();
            let row_w0 = w0;
            for i in 0..3 {
                w0[i] += step_w_y[i];
            }
            // Accumulator state for this row: the row-start
            // value at x_start. Fringe and interior pixels add
            // the horizontal step times their distance from it.
            let mut acc = acc_row;
            let mut alpha_acc = alpha_row;
            let opaque = OPAQUE;
            if !opaque {
                // Translucent blends compound rounding error
                // across overlapping draws, so their row seed
                // comes from direct evaluation every row and
                // the interior resyncs every 128 pixels below.
                // The stepped row accumulator keeps drift to a
                // quarter byte within one draw at maximum
                // width, which repeated source-over draws then
                // compound past the one-step contract.
                let src = src_from_weights(row_w0, area, [&tri[0], &tri[1], &tri[2]]);
                for c in 0..3 {
                    acc[c] = round_i64(src[c] * premultiply * 255. * 65_536.);
                }
                alpha_acc = round_i64(src[3] * 16_777_216.);
            }
            for x in outer_first..first {
                self.soft_fringe::<false>(
                    tri,
                    top_left,
                    plan,
                    py,
                    y,
                    x,
                    acc,
                    row_w0,
                    plan.x_start(),
                    step_q,
                    blend,
                    const_alpha_q,
                );
            }
            let mut x = first;
            // Unclamped accumulator values at the current x,
            // seeded from the row-start value and advanced by
            // exact i64 stepping across segments. Translucent
            // spans seed directly at the first interior pixel
            // and resync every 128 pixels (see the row seed).
            let mut acc_at = [0i64; 3];
            let mut alpha_at: i64;
            let mut resync_x = i64::from(first);
            let mut tail_done = false;
            if opaque {
                let dx0 = i64::from(first) - i64::from(plan.x_start());
                for c in 0..3 {
                    acc_at[c] = acc[c] + i64::from(step_q[c]) * dx0;
                }
                alpha_at = alpha_acc + i64::from(alpha_step_q) * dx0;
            } else {
                let dxw = f64::from(first - plan.x_start());
                let w_at = core::array::from_fn(|i| row_w0[i] + plan.step_w_x()[i] * dxw);
                let src = src_from_weights(w_at, area, [&tri[0], &tri[1], &tri[2]]);
                for c in 0..3 {
                    acc_at[c] = round_i64(src[c] * premultiply * 255. * 65_536.);
                }
                alpha_at = round_i64(src[3] * 16_777_216.);
            }
            while x < last {
                if last - x < L as u32 {
                    break;
                }
                // One segment covers every full block left in
                // the span. The opaque arm steps its accumulator
                // in registers across the segment, which repeats
                // the per-block `acc + step * dx` values in exact
                // integer arithmetic from the same start.
                let seg_blocks = ((last - x) / L as u32) as usize;
                let seg_px = (seg_blocks * L) as i64;
                if opaque {
                    // One row kernel covers the full blocks and,
                    // when it fits inside the row, the masked tail
                    // block too. The fringe band past `last` draws
                    // first (into the destination the tail block
                    // loads), as in the separate tail path below.
                    let tail_x = x + (seg_blocks * L) as u32;
                    let has_tail = tail_x < last && tail_x + L as u32 <= self.width;
                    let mut acc_block = [0i32; 3];
                    for c in 0..3 {
                        acc_block[c] = acc_at[c] as i32;
                        acc_at[c] += i64::from(step_q[c]) * seg_px;
                    }
                    if has_tail {
                        for lane_x in last..outer_last {
                            self.soft_fringe::<false>(
                                tri,
                                top_left,
                                plan,
                                py,
                                y,
                                lane_x,
                                acc,
                                row_w0,
                                plan.x_start(),
                                step_q,
                                blend,
                                const_alpha_q,
                            );
                        }
                        let base = (y - self.y_offset) as usize * self.stride + x as usize * 4;
                        super::flat_row_opaque_for::<L>(
                            &mut self.pixels[base..base + (seg_blocks + 1) * L * 4],
                            [acc_block[0], acc_block[1], acc_block[2]],
                            [step_q[0], step_q[1], step_q[2]],
                            seg_blocks,
                            last - tail_x,
                        );
                        for c in 0..3 {
                            acc_at[c] += i64::from(step_q[c]) * L as i64;
                        }
                        alpha_at += i64::from(alpha_step_q) * L as i64;
                        x = last;
                        tail_done = true;
                    } else {
                        let base = (y - self.y_offset) as usize * self.stride + x as usize * 4;
                        super::flat_row_opaque_for::<L>(
                            &mut self.pixels[base..base + seg_blocks * L * 4],
                            [acc_block[0], acc_block[1], acc_block[2]],
                            [step_q[0], step_q[1], step_q[2]],
                            seg_blocks,
                            L as u32,
                        );
                        x = tail_x;
                    }
                    continue;
                }
                for _ in 0..seg_blocks {
                    if i64::from(x) - resync_x >= 128 {
                        let dxw = f64::from(x - plan.x_start());
                        let w_at = core::array::from_fn(|i| row_w0[i] + plan.step_w_x()[i] * dxw);
                        let src = src_from_weights(w_at, area, [&tri[0], &tri[1], &tri[2]]);
                        for c in 0..3 {
                            acc_at[c] = round_i64(src[c] * premultiply * 255. * 65_536.);
                        }
                        alpha_at = round_i64(src[3] * 16_777_216.);
                        resync_x = i64::from(x);
                    }
                    let mut acc_block = [0i32; 3];
                    for c in 0..3 {
                        acc_block[c] = acc_at[c].clamp(-(255 << 16), 2 * (255 << 16)) as i32;
                        acc_at[c] += i64::from(step_q[c]) * L as i64;
                    }
                    let ctx = super::FlatCtx {
                        acc: acc_block,
                        step: step_q,
                        blend: super::FlatBlend::new(
                            blend,
                            const_alpha_q,
                            alpha_at.clamp(0, 1 << 24) as i32,
                            alpha_step_q,
                        ),
                    };
                    alpha_at += i64::from(alpha_step_q) * L as i64;
                    let base = (y - self.y_offset) as usize * self.stride + x as usize * 4;
                    super::flat_block_for::<L>(&mut self.pixels[base..base + L * 4], &ctx);
                    x += L as u32;
                }
            }
            // Tail pixels inside the proven interior span skip
            // the coverage retest; only the band past `last`
            // still needs it. When the tail block fits inside
            // the row, one masked kernel block covers the tail:
            // the fringe band past `last` draws first (into the
            // destination the block then loads), and lanes at or
            // after `last` keep the loaded values. The accumulator
            // state for the block context is captured before the
            // fringe draws, exactly as the scalar tail would
            // read it.
            if !tail_done && x < last && x + L as u32 <= self.width {
                if !opaque && i64::from(x) - resync_x >= 128 {
                    let dxw = f64::from(x - plan.x_start());
                    let w_at = core::array::from_fn(|i| row_w0[i] + plan.step_w_x()[i] * dxw);
                    let src = src_from_weights(w_at, area, [&tri[0], &tri[1], &tri[2]]);
                    for c in 0..3 {
                        acc_at[c] = round_i64(src[c] * premultiply * 255. * 65_536.);
                    }
                    alpha_at = round_i64(src[3] * 16_777_216.);
                }
                let mut acc_block = [0i32; 3];
                for c in 0..3 {
                    acc_block[c] = if opaque {
                        acc_at[c] as i32
                    } else {
                        acc_at[c].clamp(-(255 << 16), 2 * (255 << 16)) as i32
                    };
                }
                let alpha_value = alpha_at;
                for lane_x in last..outer_last {
                    self.soft_fringe::<false>(
                        tri,
                        top_left,
                        plan,
                        py,
                        y,
                        lane_x,
                        acc,
                        row_w0,
                        plan.x_start(),
                        step_q,
                        blend,
                        const_alpha_q,
                    );
                }
                let base = (y - self.y_offset) as usize * self.stride + x as usize * 4;
                if opaque {
                    super::flat_tail_opaque_for::<L>(
                        &mut self.pixels[base..base + L * 4],
                        [acc_block[0], acc_block[1], acc_block[2]],
                        [step_q[0], step_q[1], step_q[2]],
                        last - x,
                    );
                } else {
                    let ctx = super::FlatCtx {
                        acc: acc_block,
                        step: step_q,
                        blend: super::FlatBlend::new(
                            blend,
                            const_alpha_q,
                            alpha_value.clamp(0, 1 << 24) as i32,
                            alpha_step_q,
                        ),
                    };
                    super::flat_block_tail_for::<L>(
                        &mut self.pixels[base..base + L * 4],
                        &ctx,
                        last - x,
                    );
                }
                tail_done = true;
            }
            for lane_x in x..last {
                if tail_done {
                    break;
                }
                self.soft_fringe::<true>(
                    tri,
                    top_left,
                    plan,
                    py,
                    y,
                    lane_x,
                    acc,
                    row_w0,
                    plan.x_start(),
                    step_q,
                    blend,
                    const_alpha_q,
                );
            }
            if !tail_done {
                for lane_x in last..outer_last {
                    self.soft_fringe::<false>(
                        tri,
                        top_left,
                        plan,
                        py,
                        y,
                        lane_x,
                        acc,
                        row_w0,
                        plan.x_start(),
                        step_q,
                        blend,
                        const_alpha_q,
                    );
                }
            }
            for c in 0..3 {
                acc_row[c] += i64::from(step_q_y[c]);
            }
            alpha_row += i64::from(alpha_step_q_y);
        }
    }

    /// One fringe or tail pixel on the fixed-point accumulator
    /// path. Coverage still comes from the exact f64 edge
    /// functions. The blend mirrors the kernel in scalar form
    /// and shares its at-most-one-step color contract. With
    /// `PROVEN` the pixel sits inside the proven interior span,
    /// so the coverage retest is skipped. Plan scalars arrive
    /// hoisted from the row loop instead of being re-derived
    /// per pixel.
    #[cfg(feature = "soft")]
    #[allow(clippy::too_many_arguments)]
    #[inline(always)]
    fn soft_fringe<const PROVEN: bool>(
        &mut self,
        tri: &[Node; 3],
        top_left: [bool; 3],
        plan: &super::SlimTri,
        py: f64,
        y: u32,
        x: u32,
        acc: [i64; 3],
        row_w0: [f64; 3],
        x_start: u32,
        step_q: [i32; 3],
        blend: super::BlendMode,
        const_alpha_q: i32,
    ) {
        if !PROVEN {
            let px = f64::from(x) + 0.5;
            match stepped_coverage(
                plan.step_w_x(),
                row_w0,
                f64::from(x - x_start),
                plan.guard_eps(),
            ) {
                Some(true) => {}
                Some(false) => return,
                None => {
                    if covered_weights(&tri[0], &tri[1], &tri[2], &top_left, px, py).is_none() {
                        return;
                    }
                }
            }
        }
        let dx = i64::from(x) - i64::from(x_start);
        // Translucent fringe pixels evaluate directly. Step
        // rounding accumulated from the row seed compounds
        // across overlapping draws (see the row seed in
        // rasterize_soft_flat), and fringe pixels sit at most
        // a guard band outside the triangle where direct
        // evaluation stays exact.
        let (src, alpha_block) = if blend == super::BlendMode::Opaque {
            let mut src = [0i32; 3];
            for c in 0..3 {
                let value = acc[c] + i64::from(step_q[c]) * dx;
                src[c] = value as i32;
            }
            (src, 1 << 24)
        } else {
            let dxw = f64::from(x - x_start);
            let w_at = core::array::from_fn(|i| row_w0[i] + plan.step_w_x()[i] * dxw);
            let direct = src_from_weights(w_at, plan.area(), [&tri[0], &tri[1], &tri[2]]);
            let mut src = [0i32; 3];
            for c in 0..3 {
                src[c] = (round_i64(direct[c] * plan.premultiply() * 255. * 65_536.))
                    .clamp(-(255 << 16), 2 * (255 << 16)) as i32;
            }
            let alpha_block = (round_i64(direct[3] * 16_777_216.)).clamp(0, 1 << 24) as i32;
            (src, alpha_block)
        };
        let index = (y - self.y_offset) as usize * self.stride + x as usize * 4;
        if blend == super::BlendMode::Opaque {
            // The opaque arm of blend_one writes exactly these
            // rounded bytes and alpha 255, with no destination
            // term. Packing here skips its call and blend match.
            let pixel = &mut self.pixels[index..index + 4];
            for c in 0..3 {
                pixel[c] = ((src[c] + 32768) >> 16) as u8;
            }
            pixel[3] = 255;
        } else {
            blend_one(
                &mut self.pixels[index..index + 4],
                src,
                alpha_block,
                blend,
                const_alpha_q,
            );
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
        if self.format != PixelFormat::Rgba8Premultiplied {
            return false;
        }
        #[cfg(test)]
        if self.skip_simd {
            return false;
        }
        if !batch.retained() {
            return false;
        }
        if !self.resolve_flat_stream(batch) {
            return false;
        }
        self.replay_flat_stream(0);
        true
    }

    /// Put the flat stream for `batch` at cache index zero,
    /// building its snapshot and plans on a miss. Runs on the
    /// calling thread before any strip dispatch or replay.
    #[cfg(feature = "soft")]
    fn resolve_flat_stream(&mut self, batch: &Batch) -> bool {
        let found = self.cache_ref().iter().position(|entry| {
            matches!(entry.kind, super::CacheKind::Flat(_))
                && entry.width == self.width
                && entry.height == self.height
                && vertices_bit_eq(&entry.snapshot, batch.vertices())
        });
        match found {
            Some(index) => {
                if index > 0 {
                    let entry = self.cache_mut().remove(index);
                    self.cache_mut().insert(0, entry);
                }
                true
            }
            None => {
                // Decline admission when the cache is full. A
                // working set larger than the cache would
                // otherwise evict the entry needed next and
                // rebuild (and allocate) every frame. The
                // dynamic path allocates nothing.
                if self.cache_ref().len() >= PLAN_CACHE_ENTRIES {
                    return false;
                }
                // Refuse an entry past the ceiling before building
                // plans or copying the snapshot. The dynamic path
                // draws the batch without retaining it.
                let triangles = batch.vertices().as_chunks::<3>().0.len();
                if !retention_fits(retention_bytes(
                    batch.vertices().len(),
                    triangles,
                    size_of::<Option<super::FlatEntry>>(),
                    0,
                )) {
                    return false;
                }
                let Some(plans) = self.build_flat_stream(batch) else {
                    return false;
                };
                let mut snapshot = Vec::new();
                if reserve_exact(&mut snapshot, batch.vertices().len()).is_err() {
                    return false;
                }
                snapshot.extend_from_slice(batch.vertices());
                let (width, height) = (self.width, self.height);
                self.cache_mut().insert(
                    0,
                    super::PlanCache {
                        snapshot,
                        width,
                        height,
                        kind: super::CacheKind::Flat(plans),
                    },
                );
                cache_enforce_cap(self.cache_mut());
                true
            }
        }
    }

    #[cfg(feature = "soft")]
    fn replay_flat_stream(&mut self, cache_index: usize) {
        let count = match &self.cache_ref()[cache_index].kind {
            super::CacheKind::Flat(plans) => plans.len(),
            super::CacheKind::World { .. } => return,
        };
        for entry_index in 0..count {
            let plan = match &self.cache_ref()[cache_index].kind {
                super::CacheKind::Flat(plans) => plans[entry_index],
                super::CacheKind::World { .. } => return,
            };
            if let Some(entry) = plan {
                self.draw_flat_entry(entry);
            }
        }
    }

    #[cfg(feature = "soft")]
    fn build_flat_stream(&self, batch: &Batch) -> Option<Vec<Option<super::FlatEntry>>> {
        let mut plans = Vec::new();
        if self.build_flat_into(batch, &mut plans) {
            Some(plans)
        } else {
            None
        }
    }

    /// Fill `plans` with flat entries for `batch`, reusing its
    /// capacity. Returns false when the batch keeps the dynamic
    /// span path (rect pairs or z crossings) or capacity cannot
    /// be reserved; retained and scratch callers both fall back
    /// to their dynamic paths in that case.
    /// Whether a flat batch may use stream entries at all.
    /// Rect pairs keep their faster span path and Z-crossing
    /// triangles keep the scalar clip path, so either one keeps
    /// the whole batch dynamic. Checking here keeps repeated
    /// draws of such a retained batch allocation-free.
    #[cfg(feature = "soft")]
    fn flat_batch_eligible(&self, batch: &Batch) -> bool {
        let triangles = batch.vertices().as_chunks::<3>().0;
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
                return false;
            }
            if triangles[scan]
                .iter()
                .any(|v| v.position[2] < -1. || v.position[2] > 1.)
            {
                return false;
            }
            scan += 1;
        }
        true
    }

    /// Classify one flat triangle into a stream entry. Shared
    /// by the sequential retained builder and the parallel
    /// scratch build, so both classify identically.
    #[cfg(feature = "soft")]
    fn flat_entry_for(&self, tri: &[Vertex; 3]) -> Option<super::FlatEntry> {
        use super::{Build, SlimTri};
        let positions = [tri[0].position, tri[1].position, tri[2].position];
        if !positions.iter().all(|p| p.iter().all(|v| v.is_finite())) {
            return None;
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
            return None;
        }
        let colors = core::array::from_fn(|i| tri[i].color.map(|c| f32::from(c) / 255.));
        match SlimTri::try_new(xs, ys, colors, self.width, self.height) {
            Build::Plan(plan) => Some(super::FlatEntry::Plan(plan)),
            Build::Skip => None,
            Build::Ineligible => Some(super::FlatEntry::Scalar(*tri)),
        }
    }

    #[cfg(feature = "soft")]
    fn build_flat_into(&self, batch: &Batch, plans: &mut Vec<Option<super::FlatEntry>>) -> bool {
        if !self.flat_batch_eligible(batch) {
            return false;
        }
        let triangles = batch.vertices().as_chunks::<3>().0;
        plans.clear();
        if reserve_exact(plans, triangles.len()).is_err() {
            return false;
        }
        for tri in triangles {
            plans.push(self.flat_entry_for(tri));
        }
        true
    }

    #[cfg(feature = "soft")]
    fn cache_ref(&self) -> &Vec<super::PlanCache> {
        // SAFETY: The cache is only mutated on the calling thread
        // outside strip jobs. During a job every strip only reads
        // it, and the pool returns before any later mutation.
        unsafe { &*self.cache.get() }
    }

    #[cfg(feature = "soft")]
    fn cache_mut(&mut self) -> &mut Vec<super::PlanCache> {
        // SAFETY: Only called on the calling thread while no strip
        // job runs, so no other thread can alias the cache.
        unsafe { &mut *self.cache.get() }
    }

    #[cfg(feature = "soft")]
    pub(crate) fn draw_world_batch(&mut self, batch: &Batch, proj: &super::Projection) {
        self.simd_batch_ok = true;
        #[cfg(test)]
        let skip = self.skip_simd;
        #[cfg(not(test))]
        let skip = false;
        #[cfg(any(feature = "std", feature = "soft-executor"))]
        if !skip && self.dispatch_world_batch(batch, proj) {
            return;
        }
        if batch.retained()
            && !skip
            && self.format == PixelFormat::Rgba8Premultiplied
            && let Some(index) = self.resolve_world_stream(batch, proj)
        {
            self.stream_world(index);
            return;
        }
        let matrix = super::projection_matrix(proj, self.width, self.height);
        for tri in batch.vertices().as_chunks::<3>().0 {
            if let Some(raw) = project_raw_matrix(&matrix, tri, self.width, self.height) {
                self.draw_world_triangle_raw(raw);
            }
        }
    }

    /// Put the world stream for `batch` and `proj` at cache
    /// index zero, building on a miss. Runs on the calling
    /// thread before any strip dispatch or replay.
    #[cfg(feature = "soft")]
    fn resolve_world_stream(&mut self, batch: &Batch, proj: &super::Projection) -> Option<usize> {
        let stamp = proj.stamp();
        let found = self.cache_ref().iter().position(|entry| match &entry.kind {
            super::CacheKind::World { stamp: cached, .. } => {
                entry.width == self.width
                    && entry.height == self.height
                    && *cached == stamp
                    && vertices_bit_eq(&entry.snapshot, batch.vertices())
            }
            super::CacheKind::Flat(_) => false,
        });
        match found {
            Some(index) => {
                if index > 0 {
                    let entry = self.cache_mut().remove(index);
                    self.cache_mut().insert(0, entry);
                }
                Some(0)
            }
            None if self.cache_ref().len() >= PLAN_CACHE_ENTRIES => None,
            None => {
                // Refuse an entry past the ceiling before building
                // plans or copying the snapshot. The band index is
                // only known after the build, so the exact size is
                // checked again below before the snapshot copy.
                let triangles = batch.vertices().as_chunks::<3>().0.len();
                if !retention_fits(retention_bytes(
                    batch.vertices().len(),
                    triangles,
                    size_of::<Option<super::WorldEntry>>(),
                    0,
                )) {
                    return None;
                }
                match self.build_world_stream(batch, proj) {
                    Some(plans) => {
                        let (width, height) = (self.width, self.height);
                        #[cfg(any(feature = "std", feature = "soft-executor"))]
                        let bands = build_world_bands(&plans, height);
                        #[cfg(not(any(feature = "std", feature = "soft-executor")))]
                        let bands: Option<super::RowBands> = None;
                        if !retention_fits(retention_bytes(
                            batch.vertices().len(),
                            plans.len(),
                            size_of::<Option<super::WorldEntry>>(),
                            bands
                                .as_ref()
                                .map_or(0, |bands| bands.offsets.len() + bands.entries.len()),
                        )) {
                            return None;
                        }
                        let mut snapshot = Vec::new();
                        if reserve_exact(&mut snapshot, batch.vertices().len()).is_ok() {
                            snapshot.extend_from_slice(batch.vertices());
                            self.cache_mut().insert(
                                0,
                                super::PlanCache {
                                    snapshot,
                                    width,
                                    height,
                                    kind: super::CacheKind::World {
                                        stamp,
                                        plans,
                                        bands,
                                    },
                                },
                            );
                            cache_enforce_cap(self.cache_mut());
                            Some(0)
                        } else {
                            None
                        }
                    }
                    None => None,
                }
            }
        }
    }

    /// Draw one world stream entry through the path its kind
    /// selects. Shared by retained replay, scratch strip jobs
    /// and cached stream strip jobs so every route rasterizes
    /// an entry identically.
    #[cfg(feature = "soft")]
    fn draw_world_entry(&mut self, entry: super::WorldEntry) {
        self.draw_world_entry_ref(&entry);
    }

    /// Reference form of [`Self::draw_world_entry`] for strip
    /// runners, avoiding a full plan copy per band visit. The
    /// caller guarantees the entry outlives the call and is not
    /// mutated meanwhile (strip jobs read the shared scratch or
    /// cache while the pool blocks the publisher).
    #[cfg(feature = "soft")]
    fn draw_world_entry_ref(&mut self, entry: &super::WorldEntry) {
        match entry {
            super::WorldEntry::Plan(plan) => {
                let rejected = if plan.x_end() - plan.x_start() >= SPAN_REJECT_MIN_WIDTH {
                    self.depth_rejects_all_span(plan)
                } else {
                    let cand_min = plan.depths().iter().copied().fold(f64::INFINITY, f64::min);
                    self.depth_rejects_all(
                        plan.x_start(),
                        plan.x_end(),
                        plan.y_start(),
                        plan.y_end(),
                        cand_min,
                    )
                };
                if rejected {
                    return;
                }
                match self.kernel_width() {
                    8 => self.rasterize_world_simd::<8>(plan),
                    16 => self.rasterize_world_simd::<16>(plan),
                    _ => self.rasterize_world_simd::<4>(plan),
                }
            }
            super::WorldEntry::Scalar(raw) => {
                let (raw, top_left, area) = super::normalize_world(raw);
                self.rasterize_world_scalar(&raw, &top_left, area);
            }
        }
    }

    /// Draw one flat stream entry through the path its kind
    /// selects. Shared by retained replay and scratch strip jobs.
    #[cfg(feature = "soft")]
    fn draw_flat_entry(&mut self, entry: super::FlatEntry) {
        self.draw_flat_entry_ref(&entry);
    }

    /// Reference form of [`Self::draw_flat_entry`]; same caller
    /// contract as [`Self::draw_world_entry_ref`].
    #[cfg(feature = "soft")]
    fn draw_flat_entry_ref(&mut self, entry: &super::FlatEntry) {
        match entry {
            super::FlatEntry::Plan(plan) => {
                let tri = plan_nodes(plan);
                match self.kernel_width() {
                    8 => self.rasterize_soft_flat::<8>(&tri, plan),
                    16 => self.rasterize_soft_flat::<16>(&tri, plan),
                    _ => self.rasterize_soft_flat::<4>(&tri, plan),
                }
            }
            super::FlatEntry::Scalar(verts) => {
                self.draw_triangle_z::<false>(verts);
            }
        }
    }

    #[cfg(feature = "soft")]
    fn stream_world(&mut self, cache_index: usize) {
        let count = match &self.cache_ref()[cache_index].kind {
            super::CacheKind::World { plans, .. } => plans.len(),
            super::CacheKind::Flat(_) => return,
        };
        for index in 0..count {
            let plan = match &self.cache_ref()[cache_index].kind {
                super::CacheKind::World { plans, .. } => plans[index],
                super::CacheKind::Flat(_) => return,
            };
            if let Some(entry) = plan {
                self.draw_world_entry(entry);
            }
        }
    }

    #[cfg(feature = "soft")]
    fn build_world_stream(
        &self,
        batch: &Batch,
        proj: &super::Projection,
    ) -> Option<Vec<Option<super::WorldEntry>>> {
        use super::{Build, SlimWorldTri};
        let triangles = batch.vertices().as_chunks::<3>().0;
        let mut plans = Vec::new();
        reserve_exact(&mut plans, triangles.len()).ok()?;
        let matrix = super::projection_matrix(proj, self.width, self.height);
        for tri in triangles {
            match project_raw_matrix(&matrix, tri, self.width, self.height) {
                None => plans.push(None),
                Some(raw) => match SlimWorldTri::try_new(&raw, self.width, self.height) {
                    Build::Plan(plan) => plans.push(Some(super::WorldEntry::Plan(plan))),
                    Build::Skip => plans.push(None),
                    Build::Ineligible => plans.push(Some(super::WorldEntry::Scalar(raw))),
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
        let y0 = y0.max(self.strip_top);
        let y1 = y1.min(self.strip_bottom);
        let limit = (cand_min - 1e-5) as f32;
        // Stored depths are finite and in [0, 1] (the clear value
        // is 1 and every writer range-checks, with -0.0 the only
        // sign-bit case). Masking the sign bit makes the u32 bit
        // order equal the float order on that domain, so integer
        // maxima decide the same comparisons as the f32 fold.
        let limit_bits = if limit <= 0. {
            0
        } else {
            limit.to_bits() & 0x7fff_ffff
        };
        #[cfg(all(target_arch = "x86_64", feature = "std"))]
        if is_x86_feature_detected!("avx2") {
            // SAFETY: the AVX2 check above just passed on this process.
            return match unsafe { self.depth_scan_avx2(y0, y1, x0, x1, limit_bits) } {
                None => false,
                Some(stored_bits) => cand_min > f64::from(f32::from_bits(stored_bits)) + 1e-5,
            };
        }
        #[cfg(all(target_arch = "x86_64", not(feature = "std"), target_feature = "avx2"))]
        {
            // SAFETY: the compiler enabled AVX2 for this target.
            return match unsafe { self.depth_scan_avx2(y0, y1, x0, x1, limit_bits) } {
                None => false,
                Some(stored_bits) => cand_min > f64::from(f32::from_bits(stored_bits)) + 1e-5,
            };
        }
        match self.depth_scan_scalar(y0, y1, x0, x1, limit_bits) {
            None => false,
            Some(stored_bits) => cand_min > f64::from(f32::from_bits(stored_bits)) + 1e-5,
        }
    }

    /// Bounds scan for [`Self::depth_rejects_all`] over masked
    /// depth bits. Returns `None` when some stored depth reaches
    /// `limit_bits` (some pixel can pass), else the masked
    /// maximum over the bounds.
    #[cfg(feature = "soft")]
    fn depth_scan_scalar(
        &self,
        y0: u32,
        y1: u32,
        x0: u32,
        x1: u32,
        limit_bits: u32,
    ) -> Option<u32> {
        let mut stored_bits = 0u32;
        for y in y0..y1 {
            let base = (y - self.y_offset) as usize * self.width as usize;
            let row = &self.depth[base + x0 as usize..base + x1 as usize];
            for chunk in row.chunks(16) {
                let mut chunk_max = 0u32;
                for &stored in chunk {
                    chunk_max = chunk_max.max(stored.to_bits() & 0x7fff_ffff);
                }
                if chunk_max >= limit_bits {
                    return None;
                }
                stored_bits = stored_bits.max(chunk_max);
            }
        }
        Some(stored_bits)
    }

    /// AVX2 bounds scan for [`Self::depth_rejects_all`]; see
    /// [`Self::depth_scan_scalar`] for the contract.
    #[cfg(all(
        feature = "soft",
        target_arch = "x86_64",
        any(feature = "std", target_feature = "avx2")
    ))]
    #[target_feature(enable = "avx2")]
    // The iterator form measured fewer instructions than
    // as_chunks in these scan loops.
    #[allow(clippy::chunks_exact_to_as_chunks)]
    unsafe fn depth_scan_avx2(
        &self,
        y0: u32,
        y1: u32,
        x0: u32,
        x1: u32,
        limit_bits: u32,
    ) -> Option<u32> {
        let sign_mask = Simd::splat(0x7fff_ffffu32);
        let mut stored_bits = 0u32;
        // Probe the first block before the row loop. Most
        // calls pass on their first row, where the batched
        // early exit below reads up to 128 depths first; one
        // block decides the same pass outcome here, and the
        // reject path rescans it once inside the full loop.
        if y0 < y1 {
            let base = (y0 - self.y_offset) as usize * self.width as usize;
            let row = &self.depth[base + x0 as usize..base + x1 as usize];
            if row.len() >= 8 {
                // SAFETY: f32 and u32 share size and alignment.
                let bits: &[u32] =
                    unsafe { core::slice::from_raw_parts(row.as_ptr().cast::<u32>(), row.len()) };
                let first = Simd::<u32, 8>::from_slice(&bits[..8]) & sign_mask;
                if first.reduce_max() >= limit_bits {
                    return None;
                }
            }
        }
        for y in y0..y1 {
            let base = (y - self.y_offset) as usize * self.width as usize;
            let row = &self.depth[base + x0 as usize..base + x1 as usize];
            // SAFETY: f32 and u32 share size and alignment, and
            // the slice is only read here.
            let bits: &[u32] =
                unsafe { core::slice::from_raw_parts(row.as_ptr().cast::<u32>(), row.len()) };
            let mut acc = Simd::<u32, 8>::splat(stored_bits);
            // Four blocks per iteration: the single-block loop
            // spent five scalar instructions of counter and
            // branch overhead on every eight depths, more than
            // the two vector instructions it guarded. The early
            // exit now checks every 128 depths instead of 64;
            // on the reject path it never fires, and on the
            // pass path it reads at most 64 extra depths per row
            // before bailing.
            let mut chunks = bits.chunks_exact(32);
            let mut since_check = 0u32;
            for chunk in &mut chunks {
                let blocks = chunk.as_chunks::<8>().0;
                acc = acc.simd_max(Simd::from_array(blocks[0]) & sign_mask);
                acc = acc.simd_max(Simd::from_array(blocks[1]) & sign_mask);
                acc = acc.simd_max(Simd::from_array(blocks[2]) & sign_mask);
                acc = acc.simd_max(Simd::from_array(blocks[3]) & sign_mask);
                since_check += 1;
                if since_check == 4 {
                    since_check = 0;
                    if acc.reduce_max() >= limit_bits {
                        return None;
                    }
                }
            }
            let mut chunks = chunks.remainder().chunks_exact(8);
            for chunk in &mut chunks {
                let block = Simd::from_array(
                    chunk
                        .try_into()
                        .expect("chunks_exact(8) yields 8-lane chunks"),
                ) & sign_mask;
                acc = acc.simd_max(block);
            }
            if acc.reduce_max() >= limit_bits {
                return None;
            }
            stored_bits = acc.reduce_max();
            for &stored in chunks.remainder() {
                let masked = stored & 0x7fff_ffff;
                if masked >= limit_bits {
                    return None;
                }
                stored_bits = stored_bits.max(masked);
            }
        }
        Some(stored_bits)
    }

    /// True when every candidate depth at or past the plan
    /// minimum fails strict LESS against the stored depths over
    /// the covered row spans, with the same margin as
    /// [`Self::depth_rejects_all`]. The outer span of each row is
    /// a superset of the covered pixels and a subset of the
    /// bounding rectangle, so the proof decides the same skip
    /// over fewer stored depths. Edge weights carry across rows
    /// and resync every 256 rows exactly as in
    /// [`Self::rasterize_world_simd`], which keeps the outer
    /// spans covering under the same guard argument.
    #[cfg(feature = "soft")]
    fn depth_rejects_all_span(&self, plan: &super::SlimWorldTri) -> bool {
        let y_lo = plan.y_start().max(self.strip_top);
        let y_hi = plan.y_end().min(self.strip_bottom);
        if y_lo >= y_hi {
            return true;
        }
        let cand_min = plan.depths().iter().copied().fold(f64::INFINITY, f64::min);
        let limit = (cand_min - 1e-5) as f32;
        let limit_bits = if limit <= 0. {
            0
        } else {
            limit.to_bits() & 0x7fff_ffff
        };
        let step_w_y = [
            plan.xs()[2] - plan.xs()[1],
            plan.xs()[0] - plan.xs()[2],
            plan.xs()[1] - plan.xs()[0],
        ];
        let mut walk = SpanWalk::new(
            plan.step_w_x(),
            plan.inv_step_w_x(),
            step_w_y,
            plan.guard_eps(),
        );
        let mut w0 = weights_at(
            plan.xs(),
            plan.ys(),
            f64::from(plan.x_start()) + 0.5,
            f64::from(y_lo) + 0.5,
        );
        let mut stored_bits = 0u32;
        for y in y_lo..y_hi {
            if (y - y_lo) % 256 == 0 {
                w0 = weights_at(
                    plan.xs(),
                    plan.ys(),
                    f64::from(plan.x_start()) + 0.5,
                    f64::from(y) + 0.5,
                );
                walk.resync(
                    plan.step_w_x(),
                    plan.inv_step_w_x(),
                    plan.guard_eps(),
                    plan.x_start(),
                    &w0,
                );
            }
            let (outer_first, _, _, outer_last) = walk
                .span(
                    plan.step_w_x(),
                    plan.guard_eps(),
                    plan.x_start(),
                    plan.x_end(),
                    &w0,
                )
                .unwrap_or_else(|| {
                    interior_span(
                        plan.step_w_x(),
                        plan.inv_step_w_x(),
                        plan.guard_eps(),
                        plan.x_start(),
                        plan.x_end(),
                        &w0,
                    )
                });
            walk.step_row();
            for i in 0..3 {
                w0[i] += step_w_y[i];
            }
            if outer_first < outer_last {
                match self.depth_row_scan(y, outer_first, outer_last, limit_bits, stored_bits) {
                    None => return false,
                    Some(bits) => stored_bits = bits,
                }
            }
        }
        cand_min > f64::from(f32::from_bits(stored_bits)) + 1e-5
    }

    /// One row segment of the span reject scan. Returns `None`
    /// when some stored depth reaches `limit_bits` (some covered
    /// pixel can pass), else the running masked maximum.
    #[cfg(feature = "soft")]
    fn depth_row_scan(
        &self,
        y: u32,
        x0: u32,
        x1: u32,
        limit_bits: u32,
        acc_bits: u32,
    ) -> Option<u32> {
        #[cfg(all(target_arch = "x86_64", feature = "std"))]
        if is_x86_feature_detected!("avx2") {
            // SAFETY: the AVX2 check above just passed on this process.
            return unsafe { self.depth_row_scan_avx2(y, x0, x1, limit_bits, acc_bits) };
        }
        #[cfg(all(target_arch = "x86_64", not(feature = "std"), target_feature = "avx2"))]
        {
            // SAFETY: the compiler enabled AVX2 for this target.
            return unsafe { self.depth_row_scan_avx2(y, x0, x1, limit_bits, acc_bits) };
        }
        self.depth_row_scan_scalar(y, x0, x1, limit_bits, acc_bits)
    }

    #[cfg(feature = "soft")]
    fn depth_row_scan_scalar(
        &self,
        y: u32,
        x0: u32,
        x1: u32,
        limit_bits: u32,
        acc_bits: u32,
    ) -> Option<u32> {
        let base = (y - self.y_offset) as usize * self.width as usize;
        let row = &self.depth[base + x0 as usize..base + x1 as usize];
        let mut stored_bits = acc_bits;
        for chunk in row.chunks(16) {
            let mut chunk_max = 0u32;
            for &stored in chunk {
                chunk_max = chunk_max.max(stored.to_bits() & 0x7fff_ffff);
            }
            if chunk_max >= limit_bits {
                return None;
            }
            stored_bits = stored_bits.max(chunk_max);
        }
        Some(stored_bits)
    }

    /// AVX2 row segment scan for [`Self::depth_rejects_all_span`];
    /// see [`Self::depth_row_scan_scalar`] for the contract.
    #[cfg(all(
        feature = "soft",
        target_arch = "x86_64",
        any(feature = "std", target_feature = "avx2")
    ))]
    #[target_feature(enable = "avx2")]
    // The iterator form measured fewer instructions than
    // as_chunks in these scan loops.
    #[allow(clippy::chunks_exact_to_as_chunks)]
    unsafe fn depth_row_scan_avx2(
        &self,
        y: u32,
        x0: u32,
        x1: u32,
        limit_bits: u32,
        acc_bits: u32,
    ) -> Option<u32> {
        let sign_mask = Simd::splat(0x7fff_ffffu32);
        let base = (y - self.y_offset) as usize * self.width as usize;
        let row = &self.depth[base + x0 as usize..base + x1 as usize];
        // SAFETY: f32 and u32 share size and alignment, and
        // the slice is only read here.
        let bits: &[u32] =
            unsafe { core::slice::from_raw_parts(row.as_ptr().cast::<u32>(), row.len()) };
        if bits.len() >= 8 {
            let first = Simd::<u32, 8>::from_slice(&bits[..8]) & sign_mask;
            if first.reduce_max() >= limit_bits {
                return None;
            }
        }
        let mut acc = Simd::<u32, 8>::splat(acc_bits);
        // Four blocks per iteration, as in `depth_scan_avx2`:
        // the single-block loop's scalar counter and branch
        // overhead cost more instructions than its vector work.
        let mut chunks = bits.chunks_exact(32);
        let mut since_check = 0u32;
        for chunk in &mut chunks {
            let blocks = chunk.as_chunks::<8>().0;
            acc = acc.simd_max(Simd::from_array(blocks[0]) & sign_mask);
            acc = acc.simd_max(Simd::from_array(blocks[1]) & sign_mask);
            acc = acc.simd_max(Simd::from_array(blocks[2]) & sign_mask);
            acc = acc.simd_max(Simd::from_array(blocks[3]) & sign_mask);
            since_check += 1;
            if since_check == 4 {
                since_check = 0;
                if acc.reduce_max() >= limit_bits {
                    return None;
                }
            }
        }
        let mut chunks = chunks.remainder().chunks_exact(8);
        for chunk in &mut chunks {
            let block = Simd::from_array(
                chunk
                    .try_into()
                    .expect("chunks_exact(8) yields 8-lane chunks"),
            ) & sign_mask;
            acc = acc.simd_max(block);
        }
        if acc.reduce_max() >= limit_bits {
            return None;
        }
        let mut stored_bits = acc.reduce_max();
        for &stored in chunks.remainder() {
            let masked = stored & 0x7fff_ffff;
            if masked >= limit_bits {
                return None;
            }
            stored_bits = stored_bits.max(masked);
        }
        Some(stored_bits)
    }

    /// Whether the bounds hold any depth past `limit_bits`
    /// (pass) and any at or below it (fail), over masked depth
    /// bits with the same ordering argument as the reject scan.
    /// Stops as soon as both outcomes are proven.
    #[cfg(feature = "soft")]
    fn backdrop_bounds_classify(
        &self,
        y0: u32,
        y1: u32,
        x0: u32,
        x1: u32,
        limit_bits: u32,
    ) -> (bool, bool) {
        #[cfg(all(target_arch = "x86_64", feature = "std"))]
        if is_x86_feature_detected!("avx2") {
            // SAFETY: the AVX2 check above just passed on this process.
            return unsafe { self.backdrop_classify_avx2(y0, y1, x0, x1, limit_bits) };
        }
        #[cfg(all(target_arch = "x86_64", not(feature = "std"), target_feature = "avx2"))]
        {
            // SAFETY: the compiler enabled AVX2 for this target.
            return unsafe { self.backdrop_classify_avx2(y0, y1, x0, x1, limit_bits) };
        }
        self.backdrop_classify_scalar(y0, y1, x0, x1, limit_bits)
    }

    #[cfg(feature = "soft")]
    fn backdrop_classify_scalar(
        &self,
        y0: u32,
        y1: u32,
        x0: u32,
        x1: u32,
        limit_bits: u32,
    ) -> (bool, bool) {
        let (mut seen_pass, mut seen_fail) = (false, false);
        'scan: for y in y0..y1 {
            let base = (y - self.y_offset) as usize * self.width as usize;
            let row = &self.depth[base + x0 as usize..base + x1 as usize];
            for chunk in row.chunks(16) {
                let mut chunk_min = u32::MAX;
                let mut chunk_max = 0u32;
                for &stored in chunk {
                    let masked = stored.to_bits() & 0x7fff_ffff;
                    chunk_min = chunk_min.min(masked);
                    chunk_max = chunk_max.max(masked);
                }
                seen_pass |= chunk_max > limit_bits;
                seen_fail |= chunk_min <= limit_bits;
                if seen_pass && seen_fail {
                    break 'scan;
                }
            }
        }
        (seen_pass, seen_fail)
    }

    #[cfg(all(
        feature = "soft",
        target_arch = "x86_64",
        any(feature = "std", target_feature = "avx2")
    ))]
    #[target_feature(enable = "avx2")]
    // The iterator form measured fewer instructions than
    // as_chunks in these scan loops.
    #[allow(clippy::chunks_exact_to_as_chunks)]
    unsafe fn backdrop_classify_avx2(
        &self,
        y0: u32,
        y1: u32,
        x0: u32,
        x1: u32,
        limit_bits: u32,
    ) -> (bool, bool) {
        let sign_mask = Simd::splat(0x7fff_ffffu32);
        let (mut seen_pass, mut seen_fail) = (false, false);
        let mut acc_min = Simd::<u32, 8>::splat(u32::MAX);
        let mut acc_max = Simd::<u32, 8>::splat(0u32);
        'scan: for y in y0..y1 {
            let base = (y - self.y_offset) as usize * self.width as usize;
            let row = &self.depth[base + x0 as usize..base + x1 as usize];
            // SAFETY: f32 and u32 share size and alignment, and
            // the slice is only read here.
            let bits: &[u32] =
                unsafe { core::slice::from_raw_parts(row.as_ptr().cast::<u32>(), row.len()) };
            let mut chunks = bits.chunks_exact(8);
            let mut since_check = 0u32;
            for chunk in &mut chunks {
                let block = Simd::from_array(
                    chunk
                        .try_into()
                        .expect("chunks_exact(8) yields 8-lane chunks"),
                ) & sign_mask;
                acc_min = acc_min.simd_min(block);
                acc_max = acc_max.simd_max(block);
                since_check += 1;
                if since_check == 8 {
                    since_check = 0;
                    seen_pass |= acc_max.reduce_max() > limit_bits;
                    seen_fail |= acc_min.reduce_min() <= limit_bits;
                    if seen_pass && seen_fail {
                        break 'scan;
                    }
                }
            }
            seen_pass |= acc_max.reduce_max() > limit_bits;
            seen_fail |= acc_min.reduce_min() <= limit_bits;
            if seen_pass && seen_fail {
                break 'scan;
            }
            for &stored in chunks.remainder() {
                let masked = stored & 0x7fff_ffff;
                seen_pass |= masked > limit_bits;
                seen_fail |= masked <= limit_bits;
                if seen_pass && seen_fail {
                    break 'scan;
                }
            }
        }
        (seen_pass, seen_fail)
    }

    fn draw_world_triangle_raw(&mut self, raw: super::WorldTriRaw) {
        // Early depth reject for every triangle. Depth is affine
        // over the triangle in screen space, so the vertex depth
        // range bounds every fragment. When that range sits past
        // the farthest stored depth over the bounds by more than
        // the tie margin, no fragment can pass strict LESS and
        // one stored-buffer scan replaces the whole pipeline.
        // Wide triangles prove the reject over covered row spans
        // instead, which needs the plan, so they plan first and
        // scan spans. Narrow triangles and the scalar fallback
        // keep the rectangle scan order.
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
        if y1 <= self.strip_top || y0 >= self.strip_bottom {
            return;
        }
        let cand_min = raw.depth.iter().copied().fold(f64::INFINITY, f64::min);
        if self.format != PixelFormat::Rgba8Premultiplied {
            // The plan and SIMD writers below store premultiplied
            // RGBA8. Other formats keep the exact rectangle
            // depth reject and the scalar world pixel.
            if self.depth_rejects_all(x0, x1, y0, y1, cand_min) {
                return;
            }
            let (raw, top_left, area) = super::normalize_world(&raw);
            self.rasterize_world_scalar(&raw, &top_left, area);
            return;
        }
        if x1 - x0 >= SPAN_REJECT_MIN_WIDTH {
            match super::SlimWorldTri::try_new(&raw, self.width, self.height) {
                super::Build::Plan(plan) => {
                    if self.depth_rejects_all_span(&plan) {
                        return;
                    }
                    self.draw_world_plan(&plan);
                }
                super::Build::Skip => {}
                super::Build::Ineligible => {
                    if self.depth_rejects_all(x0, x1, y0, y1, cand_min) {
                        return;
                    }
                    self.simd_batch_ok = false;
                    let (raw, top_left, area) = super::normalize_world(&raw);
                    self.rasterize_world_scalar(&raw, &top_left, area);
                }
            }
            return;
        }
        if self.depth_rejects_all(x0, x1, y0, y1, cand_min) {
            return;
        }
        match super::SlimWorldTri::try_new(&raw, self.width, self.height) {
            super::Build::Plan(plan) => self.draw_world_plan(&plan),
            super::Build::Skip => {}
            super::Build::Ineligible => {
                self.simd_batch_ok = false;
                let (raw, top_left, area) = super::normalize_world(&raw);
                self.rasterize_world_scalar(&raw, &top_left, area);
            }
        }
    }

    #[cfg(feature = "soft")]
    fn draw_world_plan(&mut self, plan: &super::SlimWorldTri) {
        #[cfg(test)]
        let skip = self.skip_simd;
        #[cfg(not(test))]
        let skip = false;
        if self.simd_batch_ok && !skip {
            match self.kernel_width() {
                8 => self.rasterize_world_simd::<8>(plan),
                16 => self.rasterize_world_simd::<16>(plan),
                _ => self.rasterize_world_simd::<4>(plan),
            }
        } else {
            let (raw, top_left, area) = super::normalize_world(&plan.raw());
            self.rasterize_world_scalar(&raw, &top_left, area);
        }
    }

    #[cfg(feature = "soft")]
    fn rasterize_world_scalar(
        &mut self,
        raw: &super::WorldTriRaw,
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
        let y_start = y_start.max(self.strip_top);
        let y_end = y_end.min(self.strip_bottom);
        for y in y_start..y_end {
            for x in x_start..x_end {
                self.world_pixel(raw, top_left, area, x, y);
            }
        }
    }

    #[cfg(feature = "soft")]
    fn world_pixel(
        &mut self,
        raw: &super::WorldTriRaw,
        top_left: &[bool; 3],
        area: f64,
        x: u32,
        y: u32,
    ) {
        let Some((src, depth)) =
            super::eval_world_pixel(raw, *top_left, area, f64::from(x) + 0.5, f64::from(y) + 0.5)
        else {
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
        let depth_index = (y - self.y_offset) as usize * self.width as usize + x as usize;
        if depth32 >= self.depth[depth_index] {
            return;
        }
        let index = (y - self.y_offset) as usize * self.stride + x as usize * 4;
        let pixel = &mut self.pixels[index..index + 4].as_chunks_mut::<4>().0[0];
        match self.format {
            PixelFormat::Rgba8Premultiplied => blend_src_over(pixel, src),
            PixelFormat::Bgra8Premultiplied => {
                let mut logical = self.format.load_premultiplied(*pixel);
                blend_src_over(&mut logical, src);
                *pixel = self.format.store_premultiplied(logical);
            }
            PixelFormat::Rgba8Straight | PixelFormat::Bgra8Straight => {
                blend_over_stored_straight(pixel, src, self.format.swap_rb());
            }
        }
        self.depth[depth_index] = depth32;
        if depth32 < self.depth_min {
            self.depth_min = depth32;
        }
    }

    #[cfg(feature = "soft")]
    fn rasterize_world_simd<const L: usize>(&mut self, plan: &super::SlimWorldTri) {
        let raw_owned = plan.raw();
        let raw = &raw_owned;
        let top_left = plan.top_left();
        let area = plan.area();
        let y_lo = plan.y_start().max(self.strip_top);
        let y_hi = plan.y_end().min(self.strip_bottom);
        if y_lo >= y_hi {
            return;
        }
        // Very narrow triangles take the exact scalar scan. Per-row
        // span setup would cost more than it saves below one
        // kernel block pair, and the scan stays exact.
        if plan.x_end() - plan.x_start() < 8 {
            for y in y_lo..y_hi {
                for x in plan.x_start()..plan.x_end() {
                    self.world_pixel(raw, &top_left, area, x, y);
                }
            }
            return;
        }
        let blend = plan.blend();
        let const_alpha_q = plan.const_alpha_q();
        let (uniform_packed, uniform_opaque) = match plan.uniform_opaque_packed() {
            Some(packed) => (packed, true),
            None => (0, false),
        };
        let (step_iw_x64, step_cw_x_raw, step_zw) = plan.steps_x();
        let step_iw = step_iw_x64 as f32;
        // Color steps ride in byte units over w. The constant
        // alpha blend premultiplies here, once per triangle, and
        // the alpha lane stays in 0..1 units over w so the kernel
        // never divides by 255 (its ctx contract).
        let premultiply = if blend == super::BlendMode::ConstAlpha {
            const_alpha_q as f64 / 16_777_216.
        } else {
            1.
        };
        let step_cw: [f32; 4] = core::array::from_fn(|c| {
            if c == 3 {
                step_cw_x_raw[3] as f32
            } else {
                (step_cw_x_raw[c] * 255. * premultiply) as f32
            }
        });
        let step_w_y = [
            plan.xs()[2] - plan.xs()[1],
            plan.xs()[0] - plan.xs()[2],
            plan.xs()[1] - plan.xs()[0],
        ];
        // Carried attribute anchors in f64: inverse w, depth and
        // colors over w at the row-start column, stepped down by
        // the per-row gradients and re-evaluated from the edge
        // weights every 256 rows from the triangle top. Horizontal
        // resyncs step the anchor in f64 instead of re-evaluating
        // the perspective weights, so a row pays one evaluation
        // per 256 rows rather than one per row and one per 128
        // pixels. The anchor drift between resyncs stays orders
        // below the f32 kernel precision and the depth tie band,
        // and the 256-row re-evaluation bounds it exactly as the
        // stepped row weights bound theirs.
        // Per-row steps are triangle-invariant and were
        // computed once into the plan with this same scaling.
        let step_iw_y64 = plan.step_iw_y();
        let step_zw_y64 = plan.step_zw_y();
        let step_cw_y64: [f64; 4] = plan.step_cw_y();
        let step_zw_x64 = step_zw;
        let mut step_cw_x64 = step_cw_x_raw;
        for channel in step_cw_x64[..3].iter_mut() {
            *channel *= 255. * premultiply;
        }
        let seed_from_weights = |w: [f64; 3]| -> (f64, [f64; 4], f64) {
            let (iw, cw, zw) = plan.eval_weights(w);
            let mut scaled = cw;
            for channel in scaled[..3].iter_mut() {
                *channel *= 255. * premultiply;
            }
            (iw, scaled, zw)
        };
        let seed_anchor = |row_y: u32| -> (f64, [f64; 4], f64) {
            let w = weights_at(
                plan.xs(),
                plan.ys(),
                f64::from(plan.x_start()) + 0.5,
                f64::from(row_y) + 0.5,
            );
            seed_from_weights(w)
        };
        let tri_top = plan.y_start();
        let anchor_y = tri_top + ((y_lo - tri_top) / 256) * 256;
        // One direct evaluation at the segment anchor feeds the
        // attribute seed, the span-walk resync and, when the
        // segment starts on the anchor row, the row weights.
        // The seed and the walk use the same expressions and
        // operand order as the direct evaluation this setup
        // always performed for anchors below the triangle top,
        // so deriving the top anchor and crossings here keeps
        // their values bit-identical instead of storing them
        // per triangle in the plan.
        let anchor_w = weights_at(
            plan.xs(),
            plan.ys(),
            f64::from(plan.x_start()) + 0.5,
            f64::from(anchor_y) + 0.5,
        );
        let (mut row_iw, mut row_cw, mut row_zw) = seed_from_weights(anchor_w);
        {
            let rows_down = f64::from(y_lo - anchor_y);
            row_iw += step_iw_y64 * rows_down;
            row_zw += step_zw_y64 * rows_down;
            for c in 0..4 {
                row_cw[c] += step_cw_y64[c] * rows_down;
            }
        }
        let mut w0 = if y_lo == anchor_y {
            anchor_w
        } else {
            weights_at(
                plan.xs(),
                plan.ys(),
                f64::from(plan.x_start()) + 0.5,
                f64::from(y_lo) + 0.5,
            )
        };
        // Stepped fixed-point crossings for the span proof,
        // anchored at the segment anchor exactly like the flat
        // rasterizer (see SpanWalk). The f64 interior_span
        // proof stays as the fallback outside the walk gates.
        let step_w_x = plan.step_w_x();
        let inv_step_w_x = plan.inv_step_w_x();
        let mut walk = SpanWalk::new(step_w_x, inv_step_w_x, step_w_y, plan.guard_eps());
        walk.resync(
            step_w_x,
            inv_step_w_x,
            plan.guard_eps(),
            plan.x_start(),
            &anchor_w,
        );
        walk.step_down(i64::from(y_lo - anchor_y));
        let mut anchor_next = y_lo.wrapping_add(256 - ((y_lo - tri_top) % 256));
        let mut depth_min_active = self.track_depth_min && self.depth_min > BACKDROP_DEPTH;
        for y in y_lo..y_hi {
            let py = f64::from(y) + 0.5;
            if (y - y_lo) % 256 == 0 {
                w0 = weights_at(plan.xs(), plan.ys(), f64::from(plan.x_start()) + 0.5, py);
            }
            let anchor_hit = y == anchor_next;
            if anchor_hit {
                anchor_next = anchor_next.wrapping_add(256);
                if walk.live() {
                    let wy = weights_at(plan.xs(), plan.ys(), f64::from(plan.x_start()) + 0.5, py);
                    walk.resync(
                        plan.step_w_x(),
                        plan.inv_step_w_x(),
                        plan.guard_eps(),
                        plan.x_start(),
                        &wy,
                    );
                }
            }
            let (outer_first, first, last, outer_last) = walk
                .span(
                    plan.step_w_x(),
                    plan.guard_eps(),
                    plan.x_start(),
                    plan.x_end(),
                    &w0,
                )
                .unwrap_or_else(|| {
                    interior_span(
                        plan.step_w_x(),
                        plan.inv_step_w_x(),
                        plan.guard_eps(),
                        plan.x_start(),
                        plan.x_end(),
                        &w0,
                    )
                });
            walk.step_row();
            let row_w0 = w0;
            for i in 0..3 {
                w0[i] += step_w_y[i];
            }
            if y > y_lo {
                if anchor_hit {
                    (row_iw, row_cw, row_zw) = seed_anchor(y);
                } else {
                    row_iw += step_iw_y64;
                    row_zw += step_zw_y64;
                    for c in 0..4 {
                        row_cw[c] += step_cw_y64[c];
                    }
                }
            }
            let row_pixel_base = (y - self.y_offset) as usize * self.stride;
            let row_depth_base = (y - self.y_offset) as usize * self.width as usize;
            let mut anchor_x: i64 = i64::from(plan.x_start());
            let mut acc_iw = row_iw;
            let mut acc_zw = row_zw;
            let mut acc_cw = row_cw;
            for x in outer_first..first {
                self.world_fringe::<false>(
                    plan,
                    py,
                    y,
                    x,
                    step_iw_x64,
                    step_zw_x64,
                    step_cw_x64,
                    &mut acc_iw,
                    &mut acc_zw,
                    &mut acc_cw,
                    &mut anchor_x,
                    row_w0,
                    plan.x_start(),
                    raw,
                    top_left,
                    area,
                    blend,
                    const_alpha_q,
                    uniform_packed,
                );
            }
            let mut x = first;
            while x < last {
                if i64::from(x) - anchor_x >= 128 {
                    let d = (i64::from(x) - anchor_x) as f64;
                    acc_iw += step_iw_x64 * d;
                    acc_zw += step_zw_x64 * d;
                    for c in 0..4 {
                        acc_cw[c] += step_cw_x64[c] * d;
                    }
                    anchor_x = i64::from(x);
                }
                if last - x < L as u32 && !(blend == super::BlendMode::Opaque && uniform_opaque) {
                    break;
                }
                let base = row_pixel_base + x as usize * 4;
                let depth_base = row_depth_base + x as usize;
                if blend == super::BlendMode::Opaque {
                    // One segment covers at most 512 pixels of
                    // f32 stepping from its start. The start
                    // values come from the carried f64 anchors
                    // above, so segment rounding stays orders
                    // below the half byte that could move a
                    // packed byte by more than one step (see
                    // `world_segment_opaque`).
                    let dx64 = (i64::from(x) - anchor_x) as f64;
                    let span_left = last - x;
                    let seg_blocks =
                        ((512 / L as u32) as usize).min((span_left / L as u32) as usize);
                    // With no full block left, a uniform span
                    // takes the one-block opaque tail kernel
                    // below instead of the outlined tail call.
                    // Only the uniform case does: its color is
                    // the exact packed splat, while the
                    // non-uniform tail keeps the outlined path,
                    // whose per-block f64 anchor color derivation
                    // the tail kernel would move by one step on
                    // some pixels. A tail that does not fit
                    // inside the row keeps the scalar fringe
                    // tail below.
                    if seg_blocks == 0 && !(uniform_opaque && x + L as u32 <= self.width) {
                        break;
                    }
                    let acc_cw_seg: [f32; 3] = if uniform_opaque {
                        [0.; 3]
                    } else {
                        core::array::from_fn(|c| (acc_cw[c] + step_cw_x64[c] * dx64) as f32)
                    };
                    let segment = super::WorldSegment {
                        acc_iw: (acc_iw + step_iw_x64 * dx64) as f32,
                        step_iw,
                        acc_cw: acc_cw_seg,
                        step_cw: [step_cw[0], step_cw[1], step_cw[2]],
                        acc_zw: acc_zw + step_zw * dx64,
                        step_zw,
                    };
                    if seg_blocks == 0 {
                        // span_left is in 1..L here: the loop
                        // head kept x < last and seg_blocks
                        // counts whole blocks of the remainder.
                        let fallback = super::world_tail_opaque_for::<L, true>(
                            &mut self.pixels[base..base + L * 4],
                            &mut self.depth[depth_base..depth_base + L],
                            &segment,
                            uniform_packed,
                            span_left,
                        );
                        if fallback != 0 {
                            for lane in 0..span_left {
                                if (fallback >> lane) & 1 == 1 {
                                    let lane_x = x + lane;
                                    self.world_pixel(raw, &top_left, area, lane_x, y);
                                }
                            }
                        }
                        if depth_min_active {
                            for &stored in &self.depth[depth_base..depth_base + span_left as usize]
                            {
                                if stored < self.depth_min {
                                    self.depth_min = stored;
                                    if stored <= BACKDROP_DEPTH {
                                        break;
                                    }
                                }
                            }
                            depth_min_active = self.depth_min > BACKDROP_DEPTH;
                        }
                        x = last;
                        continue;
                    }
                    let seg_px = seg_blocks * L;
                    let mut fallbacks = [core::mem::MaybeUninit::<u32>::uninit(); 128];
                    macro_rules! segment_call {
                        ($uniform:literal) => {
                            super::world_segment_for::<L, $uniform>(
                                &mut self.pixels[base..base + seg_px * 4],
                                &mut self.depth[depth_base..depth_base + seg_px],
                                &segment,
                                uniform_packed,
                                &mut fallbacks[..seg_blocks],
                            )
                        };
                    }
                    if uniform_opaque {
                        segment_call!(true)
                    } else {
                        segment_call!(false)
                    }
                    // SAFETY: The segment writes a tie mask for
                    // every block it was handed, which is exactly
                    // the `seg_blocks` range read back here.
                    for (index, bits) in fallbacks[..seg_blocks].iter().enumerate() {
                        let bits = unsafe { bits.assume_init() };
                        if bits != 0 {
                            for lane in 0..L {
                                if (bits >> lane) & 1 == 1 {
                                    let lane_x = x + (index * L + lane) as u32;
                                    self.world_pixel(raw, &top_left, area, lane_x, y);
                                }
                            }
                        }
                    }
                    if depth_min_active {
                        for &stored in &self.depth[depth_base..depth_base + seg_px] {
                            if stored < self.depth_min {
                                self.depth_min = stored;
                                if stored <= BACKDROP_DEPTH {
                                    break;
                                }
                            }
                        }
                        depth_min_active = self.depth_min > BACKDROP_DEPTH;
                    }
                    x += seg_px as u32;
                    continue;
                }
                let dx64 = (i64::from(x) - anchor_x) as f64;
                let ctx = super::WorldCtx {
                    acc_iw: (acc_iw + step_iw_x64 * dx64) as f32,
                    step_iw,
                    acc_cw: core::array::from_fn(|c| (acc_cw[c] + step_cw_x64[c] * dx64) as f32),
                    step_cw: [step_cw[0], step_cw[1], step_cw[2]],
                    acc_zw: acc_zw + step_zw * dx64,
                    step_zw,
                    blend: super::WorldBlend::new(
                        blend,
                        const_alpha_q,
                        (acc_cw[3] + step_cw_x64[3] * dx64) as f32,
                        step_cw[3],
                    ),
                };
                let fallback = super::world_block_for::<L>(
                    &mut self.pixels[base..base + L * 4],
                    &mut self.depth[depth_base..depth_base + L],
                    &ctx,
                );
                if fallback != 0 {
                    for lane in 0..L {
                        if (fallback >> lane) & 1 == 1 {
                            let lane_x = x + lane as u32;
                            self.world_pixel(raw, &top_left, area, lane_x, y);
                        }
                    }
                }
                if depth_min_active {
                    for &stored in &self.depth[depth_base..depth_base + L] {
                        if stored < self.depth_min {
                            self.depth_min = stored;
                            if stored <= BACKDROP_DEPTH {
                                break;
                            }
                        }
                    }
                    depth_min_active = self.depth_min > BACKDROP_DEPTH;
                }
                x += L as u32;
            }
            // Tail pixels inside the proven interior span skip
            // the coverage retest; depth ties still fall back.
            // When the masked block fits inside the row, one tail
            // kernel block covers them instead of per-pixel scalar
            // fringe calls; only flagged lanes redo scalar. The
            // context comes from the carried f64 anchors, exactly
            // as the interior blocks above build theirs.
            let mut tail_done = false;
            if x < last && x + L as u32 <= self.width {
                self.world_tail_block::<L>(
                    y,
                    x,
                    last,
                    step_iw_x64,
                    step_zw_x64,
                    step_cw_x64,
                    &mut acc_iw,
                    &mut acc_zw,
                    &mut acc_cw,
                    &mut anchor_x,
                    row_depth_base,
                    row_pixel_base,
                    &mut depth_min_active,
                    blend,
                    const_alpha_q,
                    raw,
                    top_left,
                    area,
                );
                tail_done = true;
            }
            if !tail_done {
                for lane_x in x..last {
                    self.world_fringe::<true>(
                        plan,
                        py,
                        y,
                        lane_x,
                        step_iw_x64,
                        step_zw_x64,
                        step_cw_x64,
                        &mut acc_iw,
                        &mut acc_zw,
                        &mut acc_cw,
                        &mut anchor_x,
                        row_w0,
                        plan.x_start(),
                        raw,
                        top_left,
                        area,
                        blend,
                        const_alpha_q,
                        uniform_packed,
                    );
                }
            }
            for lane_x in last..outer_last {
                self.world_fringe::<false>(
                    plan,
                    py,
                    y,
                    lane_x,
                    step_iw_x64,
                    step_zw_x64,
                    step_cw_x64,
                    &mut acc_iw,
                    &mut acc_zw,
                    &mut acc_cw,
                    &mut anchor_x,
                    row_w0,
                    plan.x_start(),
                    raw,
                    top_left,
                    area,
                    blend,
                    const_alpha_q,
                    uniform_packed,
                );
            }
        }
    }

    /// One masked tail kernel block for the proven-interior
    /// remainder of a row span. Outlined out of
    /// `rasterize_world_simd` so the block loop keeps the
    /// register allocation it had before the tail existed.
    /// `keep` is the remainder: the caller stops the block loop
    /// only when fewer than L lanes remain (or none ran because
    /// the whole span is shorter than one block), and requires
    /// x < last, so 1 <= keep < L.
    #[cfg(feature = "soft")]
    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    fn world_tail_block<const L: usize>(
        &mut self,
        y: u32,
        x: u32,
        last: u32,
        step_iw: f64,
        step_zw: f64,
        step_cw: [f64; 4],
        acc_iw: &mut f64,
        acc_zw: &mut f64,
        acc_cw: &mut [f64; 4],
        anchor_x: &mut i64,
        row_depth_base: usize,
        row_pixel_base: usize,
        depth_min_active: &mut bool,
        blend: super::BlendMode,
        const_alpha_q: i32,
        raw: &super::WorldTriRaw,
        top_left: [bool; 3],
        area: f64,
    ) {
        if i64::from(x) - *anchor_x >= 128 {
            let d = (i64::from(x) - *anchor_x) as f64;
            *acc_iw += step_iw * d;
            *acc_zw += step_zw * d;
            for (acc, step) in acc_cw.iter_mut().zip(step_cw.iter()) {
                *acc += step * d;
            }
            *anchor_x = i64::from(x);
        }
        let dx64 = (i64::from(x) - *anchor_x) as f64;
        let ctx = super::WorldCtx {
            acc_iw: (*acc_iw + step_iw * dx64) as f32,
            step_iw: step_iw as f32,
            acc_cw: core::array::from_fn(|c| (acc_cw[c] + step_cw[c] * dx64) as f32),
            step_cw: [step_cw[0] as f32, step_cw[1] as f32, step_cw[2] as f32],
            acc_zw: *acc_zw + step_zw * dx64,
            step_zw,
            blend: super::WorldBlend::new(
                blend,
                const_alpha_q,
                (acc_cw[3] + step_cw[3] * dx64) as f32,
                step_cw[3] as f32,
            ),
        };
        let keep = last - x;
        debug_assert!(keep < L as u32);
        let base = row_pixel_base + x as usize * 4;
        let depth_base = row_depth_base + x as usize;
        let fallback = super::world_block_tail_for::<L>(
            &mut self.pixels[base..base + L * 4],
            &mut self.depth[depth_base..depth_base + L],
            &ctx,
            keep,
        );
        if fallback != 0 {
            for lane in 0..keep {
                if (fallback >> lane) & 1 == 1 {
                    let lane_x = x + lane;
                    self.world_pixel(raw, &top_left, area, lane_x, y);
                }
            }
        }
        if *depth_min_active {
            for &stored in &self.depth[depth_base..depth_base + keep as usize] {
                if stored < self.depth_min {
                    self.depth_min = stored;
                    if stored <= BACKDROP_DEPTH {
                        break;
                    }
                }
            }
            *depth_min_active = self.depth_min > BACKDROP_DEPTH;
        }
    }

    /// Exact coverage test for one world pixel center, factored
    /// out so row probes can reuse it.
    #[cfg(feature = "soft")]
    fn world_covered(plan: &super::SlimWorldTri, px: f64, py: f64) -> bool {
        let top_left = plan.top_left();
        let w = weights_at(plan.xs(), plan.ys(), px, py);
        (0..3).all(|i| w[i] > 0. || (w[i] == 0. && top_left[i]))
    }

    /// One world fringe or tail pixel on the carried f64 anchor
    /// path with the integer blend. Coverage, depth ties and
    /// color guard-band lanes go back to the scalar f64 pixel, so
    /// the stored bytes and depth match the reference exactly.
    /// With `PROVEN` the pixel sits inside the proven interior
    /// span, so the coverage retest is skipped; depth ties still
    /// take the scalar pixel. The accumulators hold the anchor
    /// values at `anchor_x`: inverse w, depth, and colors over w
    /// in byte units with the constant-alpha premultiply applied
    /// (alpha lane in 0..1 units over w), stepped in f64.
    #[cfg(feature = "soft")]
    #[allow(clippy::too_many_arguments)]
    #[inline(always)]
    fn world_fringe<const PROVEN: bool>(
        &mut self,
        plan: &super::SlimWorldTri,
        py: f64,
        y: u32,
        x: u32,
        step_iw: f64,
        step_zw: f64,
        step_cw: [f64; 4],
        acc_iw: &mut f64,
        acc_zw: &mut f64,
        acc_cw: &mut [f64; 4],
        anchor_x: &mut i64,
        row_w0: [f64; 3],
        x_start: u32,
        raw: &super::WorldTriRaw,
        top_left: [bool; 3],
        area: f64,
        blend: super::BlendMode,
        const_alpha_q: i32,
        uniform_packed: u32,
    ) {
        if !PROVEN {
            let px = f64::from(x) + 0.5;
            match stepped_coverage(
                plan.step_w_x(),
                row_w0,
                f64::from(x - x_start),
                plan.guard_eps(),
            ) {
                Some(true) => {}
                Some(false) => return,
                None => {
                    if !Self::world_covered(plan, px, py) {
                        return;
                    }
                }
            }
        }
        if i64::from(x) - *anchor_x >= 128 {
            let d = (i64::from(x) - *anchor_x) as f64;
            *acc_iw += step_iw * d;
            *acc_zw += step_zw * d;
            for c in 0..4 {
                acc_cw[c] += step_cw[c] * d;
            }
            *anchor_x = i64::from(x);
        }
        let dx = (i64::from(x) - *anchor_x) as f64;
        let iw = *acc_iw + step_iw * dx;
        if !(iw.is_finite() && iw > 0.) {
            self.world_pixel(raw, &top_left, area, x, y);
            return;
        }
        let depth64 = *acc_zw + step_zw * dx;
        let depth_index = (y - self.y_offset) as usize * self.width as usize + x as usize;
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
        if uniform_packed != 0 {
            // Opaque uniform fringe: the packed splat carries
            // the exact scalar byte triple of the shared color,
            // so the perspective color division and the integer
            // blend cannot move the result. Nonzero is a safe
            // sentinel because the opaque alpha byte is 0xFF.
            let index = (y - self.y_offset) as usize * self.stride + x as usize * 4;
            self.pixels[index..index + 4].copy_from_slice(&uniform_packed.to_le_bytes());
            self.depth[depth_index] = depth;
            if depth < self.depth_min {
                self.depth_min = depth;
            }
            return;
        }
        let inv_iw = 1. / iw;
        let mut src = [0i32; 3];
        for c in 0..3 {
            let straight = ((acc_cw[c] + step_cw[c] * dx) * inv_iw).clamp(0., 255.);
            src[c] = (straight * 65_536. + 0.5) as i32;
        }
        let alpha_q = if blend == super::BlendMode::Opaque {
            1 << 24
        } else {
            let alpha01 = ((acc_cw[3] + step_cw[3] * dx) * inv_iw).clamp(0., 1.);
            (alpha01 * 16_777_216. + 0.5) as i32
        };
        let index = (y - self.y_offset) as usize * self.stride + x as usize * 4;
        blend_one(
            &mut self.pixels[index..index + 4],
            src,
            alpha_q,
            blend,
            const_alpha_q,
        );
        self.depth[depth_index] = depth;
        if depth < self.depth_min {
            self.depth_min = depth;
        }
    }

    #[cfg(all(feature = "soft", feature = "mesh3d"))]
    pub(crate) fn draw_indexed_world(
        &mut self,
        mesh: &crate::Mesh,
        instances: &[crate::Transform3D],
        proj: &super::Projection,
    ) {
        self.simd_batch_ok = true;
        // Compose projection times instance once per instance, as
        // the Vulkan indexed path does, instead of materializing
        // f32 world positions. At large translations the rounded
        // intermediate positions would collapse local geometry
        // before the view could cancel the offset.
        let base = match proj {
            super::Projection::Camera(camera) => {
                crate::perspective_matrix(self.width, self.height, *camera)
            }
            #[cfg(feature = "mesh3d")]
            super::Projection::View(view) => crate::projected_matrix(self.width, self.height, view),
        };
        #[cfg(any(feature = "std", feature = "soft-executor"))]
        if self.dispatch_indexed(mesh, instances, &base) {
            return;
        }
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
        // A blended backdrop keeps the exact scalar depth test
        // and composites per pixel; the kernel and dispatch paths
        // below are source-over only. The all-pass case still
        // goes through the flat blended draw.
        #[cfg(feature = "blend")]
        if !batch.blend_mode().is_source_over() {
            let passes = self.depth.is_empty() || self.depth_min > BACKDROP_DEPTH;
            if passes {
                self.draw_batch_z::<true>(batch);
                return;
            }
            let mode = batch.blend_mode();
            for tri in batch.vertices().as_chunks::<3>().0 {
                self.draw_backdrop_triangle_blended(&mode, tri);
            }
            return;
        }
        // `depth_min` tracks the smallest depth written since
        // the composition clear (1.0 while a pixel is unwritten),
        // so this decides the pass without scanning the buffer.
        let passes = self.depth.is_empty() || self.depth_min > BACKDROP_DEPTH;
        if passes {
            self.draw_batch_z::<true>(batch);
            return;
        }
        #[cfg(any(feature = "std", feature = "soft-executor"))]
        if self.dispatch_backdrop(batch) {
            return;
        }
        for tri in batch.vertices().as_chunks::<3>().0 {
            self.draw_backdrop_triangle(tri);
        }
    }

    /// One backdrop triangle under a non-source-over mode: the
    /// scalar depth test of `draw_backdrop_triangle` with the
    /// blended composite in place of the source-over gradient
    /// blend. Coverage matches through the same ordered nodes
    /// and covered weights.
    #[cfg(all(feature = "soft", feature = "blend"))]
    fn draw_backdrop_triangle_blended(&mut self, mode: &crate::BlendMode, tri: &[Vertex; 3]) {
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
        )
        .max(self.strip_top);
        let y_end = clamp_ceil_u32(
            ys.iter().copied().fold(f64::NEG_INFINITY, f64::max),
            self.height,
        )
        .min(self.strip_bottom);
        for y in y_start..y_end {
            let py = f64::from(y) + 0.5;
            let row_depth_base = (y - self.y_offset) as usize * self.width as usize;
            for x in x_start..x_end {
                if self.depth[row_depth_base + x as usize] <= BACKDROP_DEPTH {
                    continue;
                }
                let px = f64::from(x) + 0.5;
                if let Some(w) = covered_weights(&nodes[0], &nodes[1], &nodes[2], &top_left, px, py)
                {
                    let index = (y - self.y_offset) as usize * self.stride + x as usize * 4;
                    let src = src_from_weights(w, area, [&nodes[0], &nodes[1], &nodes[2]]);
                    self.blend_pixel_at(mode, index, src);
                }
            }
        }
    }

    #[cfg(feature = "soft")]
    fn draw_backdrop_triangle(&mut self, tri: &[Vertex; 3]) {
        // Same f32 step the OR-fold path compares against. An f64
        // literal sits a hair below the f32 value and would let
        // the backdrop overwrite fragments stored exactly at the
        // threshold, breaking the strict tie behavior.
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
        // Span path for wide triangles: interior blocks classify
        // by their depth slice in one pass. All-pass blocks draw
        // through the flat kernel exactly as the all-pass bounds
        // path below does, all-fail blocks draw nothing, and
        // partial blocks plus fringe pixels keep the exact
        // scalar test. Narrow triangles keep the scalar loop.
        #[cfg(test)]
        let skip_simd = self.skip_simd;
        #[cfg(not(test))]
        let skip_simd = false;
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
        // The plan path needs a wide triangle; narrow ones fall
        // through to the scalar loop below either way, so they
        // skip the plan construction entirely. The bounds above
        // are the same clamped bounds the plan would compute.
        if !skip_simd && self.format == PixelFormat::Rgba8Premultiplied && x_end - x_start >= 32 {
            // Node colors already ride in 0..1 fractions.
            let colors = [nodes[0].color, nodes[1].color, nodes[2].color];
            if let super::Build::Plan(plan) =
                super::SlimTri::try_new(xs, ys, colors, self.width, self.height)
            {
                match self.kernel_width() {
                    8 => self.rasterize_backdrop_plan::<8>(&nodes, &top_left, area, &plan),
                    16 => self.rasterize_backdrop_plan::<16>(&nodes, &top_left, area, &plan),
                    _ => self.rasterize_backdrop_plan::<4>(&nodes, &top_left, area, &plan),
                }
                return;
            }
        }
        let y_start = y_start.max(self.strip_top);
        let y_end = y_end.min(self.strip_bottom);
        // Classify the bounds against the backdrop depth once.
        // A chunk with a pixel on each side decides "partial"
        // immediately. All-pass bounds draw through the flat
        // kernel path, which matches the scalar loop below to
        // within one step per channel (see blend_core); all-fail
        // bounds draw nothing, exactly as the per-pixel depth
        // test would decide.
        let (seen_pass, seen_fail) = self.backdrop_bounds_classify(
            y_start,
            y_end,
            x_start,
            x_end,
            BACKDROP_DEPTH.to_bits() & 0x7fff_ffff,
        );
        if seen_pass && !seen_fail {
            self.draw_triangle_z::<true>(tri);
            return;
        }
        if !seen_pass {
            return;
        }
        // Span-limited scalar loop. The proven outer span holds
        // every covered pixel of the row, so pixels outside it
        // skip the depth test and the coverage evaluation
        // exactly as they fail them below. Row weights step by
        // the exact y gradients and resync every 256 rows, the
        // same margin proof interior_span relies on elsewhere.
        let span_prod = (xs.iter().copied().fold(f64::NEG_INFINITY, f64::max)
            - xs.iter().copied().fold(f64::INFINITY, f64::min)
            + 1.)
            * (ys.iter().copied().fold(f64::NEG_INFINITY, f64::max)
                - ys.iter().copied().fold(f64::INFINITY, f64::min)
                + 1.);
        let guard_eps = span_prod * (1. / 1_099_511_627_776.);
        let step_w_x = [-(ys[2] - ys[1]), -(ys[0] - ys[2]), -(ys[1] - ys[0])];
        let inv_step_w_x = step_w_x.map(|step| if step == 0. { 0. } else { 1. / step });
        let step_w_y = [xs[2] - xs[1], xs[0] - xs[2], xs[1] - xs[0]];
        let mut w0 = weights_at(xs, ys, f64::from(x_start) + 0.5, f64::from(y_start) + 0.5);
        for y in y_start..y_end {
            let py = f64::from(y) + 0.5;
            if (y - y_start) % 256 == 0 {
                w0 = weights_at(xs, ys, f64::from(x_start) + 0.5, py);
            }
            let (outer_first, _, _, outer_last) =
                interior_span(step_w_x, inv_step_w_x, guard_eps, x_start, x_end, &w0);
            for i in 0..3 {
                w0[i] += step_w_y[i];
            }
            let row_depth_base = (y - self.y_offset) as usize * self.width as usize;
            for x in outer_first..outer_last {
                let depth_index = row_depth_base + x as usize;
                if self.depth[depth_index] <= BACKDROP_DEPTH {
                    continue;
                }
                let px = f64::from(x) + 0.5;
                if let Some(w) = covered_weights(&nodes[0], &nodes[1], &nodes[2], &top_left, px, py)
                {
                    let index = (y - self.y_offset) as usize * self.stride + x as usize * 4;
                    self.blend_gradient_at(index, w, area, [&nodes[0], &nodes[1], &nodes[2]]);
                }
            }
        }
    }

    /// One backdrop pixel through the exact scalar test and
    /// blend. Used for fringe pixels and depth-partial blocks
    /// in the span path.
    #[cfg(feature = "soft")]
    #[inline(always)]
    fn backdrop_pixel(
        &mut self,
        nodes: &[Node; 3],
        top_left: &[bool; 3],
        area: f64,
        x: u32,
        y: u32,
    ) {
        let depth_index = (y - self.y_offset) as usize * self.width as usize + x as usize;
        if self.depth[depth_index] <= BACKDROP_DEPTH {
            return;
        }
        let px = f64::from(x) + 0.5;
        let py = f64::from(y) + 0.5;
        if let Some(w) = covered_weights(&nodes[0], &nodes[1], &nodes[2], top_left, px, py) {
            let index = (y - self.y_offset) as usize * self.stride + x as usize * 4;
            self.blend_gradient_at(index, w, area, [&nodes[0], &nodes[1], &nodes[2]]);
        }
    }

    /// Backdrop triangle through its slim plan. Interior blocks
    /// classify by depth slice: all-fail blocks skip, all-pass
    /// blocks run the flat kernel, and partial blocks plus
    /// fringe pixels use the scalar test, so bytes match the
    /// scalar loop pixel for pixel.
    #[cfg(feature = "soft")]
    fn rasterize_backdrop_plan<const L: usize>(
        &mut self,
        nodes: &[Node; 3],
        top_left: &[bool; 3],
        area: f64,
        plan: &super::SlimTri,
    ) {
        let tri = plan_nodes(plan);
        let plan_area = plan.area();
        let premultiply = plan.premultiply();
        let y_lo = plan.y_start().max(self.strip_top);
        let y_hi = plan.y_end().min(self.strip_bottom);
        if y_lo >= y_hi {
            return;
        }
        let step_q = plan.step_q();
        let alpha_step_q = plan.alpha_step_q();
        let blend = plan.blend();
        let const_alpha_q = plan.const_alpha_q();
        let step_w_y = [
            plan.xs()[2] - plan.xs()[1],
            plan.xs()[0] - plan.xs()[2],
            plan.xs()[1] - plan.xs()[0],
        ];
        let mut w0 = weights_at(
            plan.xs(),
            plan.ys(),
            f64::from(plan.x_start()) + 0.5,
            f64::from(y_lo) + 0.5,
        );
        // Stepped crossings for the span proof, anchored at
        // the triangle top like the flat and world walkers.
        let tri_top = plan.y_start();
        let anchor_y = tri_top + ((y_lo - tri_top) / 256) * 256;
        let mut walk = SpanWalk::new(
            plan.step_w_x(),
            plan.inv_step_w_x(),
            step_w_y,
            plan.guard_eps(),
        );
        if walk.live() {
            let anchor_w = weights_at(
                plan.xs(),
                plan.ys(),
                f64::from(plan.x_start()) + 0.5,
                f64::from(anchor_y) + 0.5,
            );
            walk.resync(
                plan.step_w_x(),
                plan.inv_step_w_x(),
                plan.guard_eps(),
                plan.x_start(),
                &anchor_w,
            );
            walk.step_down(i64::from(y_lo - anchor_y));
        }
        for y in y_lo..y_hi {
            let py = f64::from(y) + 0.5;
            if (y - y_lo) % 256 == 0 {
                w0 = weights_at(plan.xs(), plan.ys(), f64::from(plan.x_start()) + 0.5, py);
            }
            if y != y_lo && (y - tri_top) % 256 == 0 && walk.live() {
                let wy = weights_at(plan.xs(), plan.ys(), f64::from(plan.x_start()) + 0.5, py);
                walk.resync(
                    plan.step_w_x(),
                    plan.inv_step_w_x(),
                    plan.guard_eps(),
                    plan.x_start(),
                    &wy,
                );
            }
            let (outer_first, first, last, outer_last) = walk
                .span(
                    plan.step_w_x(),
                    plan.guard_eps(),
                    plan.x_start(),
                    plan.x_end(),
                    &w0,
                )
                .unwrap_or_else(|| {
                    interior_span(
                        plan.step_w_x(),
                        plan.inv_step_w_x(),
                        plan.guard_eps(),
                        plan.x_start(),
                        plan.x_end(),
                        &w0,
                    )
                });
            walk.step_row();
            let row_w0 = w0;
            for i in 0..3 {
                w0[i] += step_w_y[i];
            }
            let mut resync_x: i64 = i64::from(outer_first) - 128;
            let mut acc = [0i32; 3];
            let mut alpha_acc = 0i32;
            for x in outer_first..first {
                self.backdrop_pixel(nodes, top_left, area, x, y);
            }
            let mut x = first;
            while x < last {
                if i64::from(x) - resync_x >= 128 {
                    let dxw = f64::from(x - plan.x_start());
                    let w_at = core::array::from_fn(|i| row_w0[i] + plan.step_w_x()[i] * dxw);
                    let src = src_from_weights(w_at, plan_area, [&tri[0], &tri[1], &tri[2]]);
                    for c in 0..3 {
                        acc[c] = round_i32(src[c] * premultiply * 255. * 65_536.);
                    }
                    alpha_acc = round_i32(src[3] * 16_777_216.);
                    resync_x = i64::from(x);
                }
                if last - x < L as u32 {
                    break;
                }
                let depth_base = (y - self.y_offset) as usize * self.width as usize + x as usize;
                // Masked-bit classification (see depth_scan_*):
                // partial blocks redraw lane by lane anyway, so
                // the verdict only separates all-pass, all-fail
                // and partial blocks.
                const BACKDROP_BITS: u32 = BACKDROP_DEPTH.to_bits() & 0x7fff_ffff;
                let (seen_pass, seen_fail) = super::backdrop_verdict_for::<L>(
                    &self.depth[depth_base..depth_base + L],
                    BACKDROP_BITS,
                );
                if !seen_pass {
                    x += L as u32;
                    continue;
                }
                if seen_fail {
                    for lane_x in x..x + L as u32 {
                        self.backdrop_pixel(nodes, top_left, area, lane_x, y);
                    }
                    x += L as u32;
                    continue;
                }
                let dx = i64::from(x) - resync_x;
                let mut acc_block = [0i32; 3];
                for c in 0..3 {
                    let value = i64::from(acc[c]) + i64::from(step_q[c]) * dx;
                    acc_block[c] = if blend == super::BlendMode::Opaque {
                        value.clamp(0, 255 << 16) as i32
                    } else {
                        value.clamp(-(255 << 16), 2 * (255 << 16)) as i32
                    };
                }
                let alpha_value = i64::from(alpha_acc) + i64::from(alpha_step_q) * dx;
                let ctx = super::FlatCtx {
                    acc: acc_block,
                    step: step_q,
                    blend: super::FlatBlend::new(
                        blend,
                        const_alpha_q,
                        alpha_value.clamp(0, 1 << 24) as i32,
                        alpha_step_q,
                    ),
                };
                let base = (y - self.y_offset) as usize * self.stride + x as usize * 4;
                super::flat_block_for::<L>(&mut self.pixels[base..base + L * 4], &ctx);
                x += L as u32;
            }
            for lane_x in x..outer_last {
                self.backdrop_pixel(nodes, top_left, area, lane_x, y);
            }
        }
    }
}

/// Size the depth buffer for one composition. Growth reserves
/// fallibly before anything resizes, so on failure the previous
/// buffer stays in place.
pub(crate) fn ensure_depth_buffer(depth: &mut Vec<f32>, width: u32, height: u32) -> DrawResult {
    let count = (width as usize)
        .checked_mul(height as usize)
        .ok_or(Error::CapacityOverflow)?;
    if depth.len() != count {
        if count > depth.len() {
            reserve_exact(depth, count - depth.len())?;
        }
        depth.resize(count, 1.);
    }
    Ok(())
}

/// Exact snapshot equality for stream cache keys. Compares bit
/// patterns so NaN-carrying vertices (which the builders skip)
/// still match their snapshot instead of rebuilding every frame.
/// A -0.0 against 0.0 mismatch only rebuilds, which is safe.
fn vertices_bit_eq(a: &[Vertex], b: &[Vertex]) -> bool {
    // SAFETY: Vertex is repr(C) with position then color and no
    // padding (the layout assertions in lib.rs pin size 16 and the
    // color offset), so byte equality is bit equality.
    a.len() == b.len()
        && unsafe { core::slice::from_raw_parts(a.as_ptr().cast::<u8>(), size_of_val(a)) }
            == unsafe { core::slice::from_raw_parts(b.as_ptr().cast::<u8>(), size_of_val(b)) }
}

/// Rebuild scalar nodes from a flat plan for the stream path.
fn plan_nodes(plan: &super::SlimTri) -> [Node; 3] {
    core::array::from_fn(|i| Node {
        x: plan.xs()[i],
        y: plan.ys()[i],
        z: 0.,
        color: plan.colors()[i],
    })
}

/// Coverage decision from weights stepped from the row start.
/// Stepped weights differ from the direct edge functions by
/// far below the plan guard epsilon, the same margin the
/// interior span proof relies on, so a weight past the margin
/// decides coverage outright. Weights inside the margin
/// return `None` and the caller runs the exact direct test.
/// Edge pixels live inside the margin by construction, so
/// top-left ties keep the exact path.
fn stepped_coverage(
    step_w_x: [f64; 3],
    row_w0: [f64; 3],
    dxw: f64,
    guard_eps: f64,
) -> Option<bool> {
    let w0v = row_w0[0] + step_w_x[0] * dxw;
    if w0v < -guard_eps {
        return Some(false);
    }
    let w1v = row_w0[1] + step_w_x[1] * dxw;
    if w1v < -guard_eps {
        return Some(false);
    }
    let w2v = row_w0[2] + step_w_x[2] * dxw;
    if w2v < -guard_eps {
        return Some(false);
    }
    if w0v <= guard_eps || w1v <= guard_eps || w2v <= guard_eps {
        None
    } else {
        Some(true)
    }
}

/// Stepped fixed-point edge crossings for one flat triangle.
/// Crossings are the x positions (pixel-center coordinates)
/// where each edge weight equals the guard epsilon, recomputed
/// directly every 256 rows like the row weights and advanced by
/// a fixed slope between resyncs. Eligibility gates the bands
/// and slopes so the stepped crossing stays within a quarter
/// pixel of the exact one: the guard band is at most an eighth
/// pixel on every edge, the crossed weights differ from the
/// direct weights by far below the guard epsilon (the same
/// margin the `interior_span` proof relies on), and slope
/// quantization over 256 rows is below 1e-4 pixel. The span
/// then keeps a quarter pixel of slack from the stepped
/// crossings on every side, which the bound proves safe.
/// Triangles outside the gates keep `interior_span`.
struct SpanWalk {
    cross: [i64; 3],
    slope: [i64; 3],
    ok: bool,
}

const WALK_SHIFT: u32 = 32;
const WALK_ONE: i64 = 1 << WALK_SHIFT;

fn walk_ceil_px(value: i64) -> i64 {
    // Ceiling at pixel granularity. The only caller passes a
    // resync-bounded crossing, far from the i64 ends, so the add
    // cannot overflow.
    (value + (WALK_ONE - 1)) >> WALK_SHIFT
}

impl SpanWalk {
    fn new(step_w_x: [f64; 3], inv_step_w_x: [f64; 3], step_w_y: [f64; 3], guard_eps: f64) -> Self {
        let mut min_step = f64::INFINITY;
        for step in step_w_x {
            let step = step.abs();
            if step > 0. && step < min_step {
                min_step = step;
            }
        }
        let mut slope = [0i64; 3];
        let mut ok = guard_eps * 8. <= min_step;
        for i in 0..3 {
            // The crossing moves against the row weight step:
            // dx/dy = -step_w_y / step_w_x.
            let slope_i = -step_w_y[i] * inv_step_w_x[i];
            if !slope_i.is_finite() || slope_i.abs() > 4096. {
                ok = false;
            }
            slope[i] = round_i64(slope_i * 4_294_967_296.);
        }
        Self {
            cross: [0; 3],
            slope,
            ok,
        }
    }

    fn live(&self) -> bool {
        self.ok
    }

    /// Recompute crossings from the row-start weights. A crossing
    /// outside the bounded range retires the walk for the rest of
    /// the triangle, and a retired walk ignores every later call.
    fn resync(
        &mut self,
        step_w_x: [f64; 3],
        inv_step_w_x: [f64; 3],
        guard_eps: f64,
        x_start: u32,
        w0: &[f64; 3],
    ) {
        if !self.ok {
            return;
        }
        let start_c = f64::from(x_start) + 0.5;
        for i in 0..3 {
            if step_w_x[i] != 0. {
                let c = start_c + (guard_eps - w0[i]) * inv_step_w_x[i];
                if !c.is_finite() || c.abs() > 1_073_741_824. {
                    self.ok = false;
                    return;
                }
                self.cross[i] = round_i64(c * 4_294_967_296.);
            }
        }
    }

    /// Advance the crossings by whole rows from an anchor resync.
    #[inline(always)]
    fn step_down(&mut self, rows_down: i64) {
        if self.ok {
            for i in 0..3 {
                self.cross[i] += self.slope[i] * rows_down;
            }
        }
    }

    #[inline(always)]
    fn step_row(&mut self) {
        if self.ok {
            for i in 0..3 {
                self.cross[i] += self.slope[i];
            }
        }
    }

    /// Proven span for one row from the stepped crossings, in
    /// the same tuple form as `interior_span`, or `None` once the
    /// walk retires and the caller falls back to `interior_span`.
    /// Interior pixels keep a quarter pixel of slack from the
    /// stepped crossings (the stepped crossing sits within an
    /// eighth pixel of the exact one, plus quantization far below
    /// that). The exact outer crossings sit within a quarter
    /// pixel of the interior ones, so widening the interior
    /// bounds by one pixel contains the exact outer span:
    /// covered pixels stay inside the outer span and interior
    /// pixels stay covered.
    #[inline(always)]
    fn span(
        &self,
        step_w_x: [f64; 3],
        guard_eps: f64,
        x_start: u32,
        x_end: u32,
        w0: &[f64; 3],
    ) -> Option<(u32, u32, u32, u32)> {
        if !self.ok {
            return None;
        }
        const QUARTER: i64 = 1 << 30;
        const THREE_QUARTER: i64 = 3 << 30;
        let (xf, xe) = (i64::from(x_start), i64::from(x_end));
        let mut lower = i64::MIN;
        let mut upper = i64::MAX;
        let mut interior_empty = false;
        macro_rules! cross_walk {
            ($i:literal) => {{
                let step = step_w_x[$i];
                if step > 0. {
                    let c = self.cross[$i];
                    if c > lower {
                        lower = c;
                    }
                } else if step < 0. {
                    let c = self.cross[$i];
                    if c < upper {
                        upper = c;
                    }
                } else if w0[$i] <= -guard_eps {
                    return Some((x_start, x_start, x_start, x_start));
                } else if w0[$i] <= guard_eps {
                    interior_empty = true;
                }
            }};
        }
        cross_walk!(0);
        cross_walk!(1);
        cross_walk!(2);
        // Outer crossings sit within a quarter pixel of the
        // interior crossings (the eligibility gate bounds every
        // outer offset by guard_eps*8 <= min_step, so each shift
        // is at most a quarter pixel), hence the exact outer
        // bounds differ from the interior bounds by at most one
        // pixel on each side after the ceiling. Widening the
        // interior bounds by one pixel therefore contains the
        // exact outer span, and fringe candidates stay exact:
        // extra candidates simply fail their coverage test.
        // Real crossings stay inside the resync bound (|c| below
        // 2^30 pixels, stepped at most 256 rows from an anchor),
        // so the quarter-pixel offsets cannot overflow. The
        // sentinels only survive when no edge has that sign.
        let first_raw = if lower == i64::MIN {
            i64::MIN >> WALK_SHIFT
        } else {
            walk_ceil_px(lower - QUARTER)
        };
        let last_raw = if upper == i64::MAX {
            (i64::MAX >> WALK_SHIFT) + 1
        } else {
            ((upper - THREE_QUARTER) >> WALK_SHIFT) + 1
        };
        let first = first_raw.max(xf).min(xe);
        let last = last_raw.max(xf).min(xe);
        // Widening the clamped bounds by one pixel matches
        // clamping the raw bounds widened by one whenever the
        // raw bound lies inside. Outside, the span is empty and
        // the wider side adds at most one fringe candidate,
        // which the exact coverage test rejects.
        let outer_first = (first - 1).max(xf) as u32;
        let outer_last = (last + 1).min(xe) as u32;
        if interior_empty {
            return Some((outer_first, x_start, x_start, outer_last.max(x_start)));
        }
        if first > last {
            return Some((outer_first, x_start, x_start, outer_last.max(x_start)));
        }
        let first = first as u32;
        let last = last as u32;
        Some((outer_first, first, last, outer_last))
    }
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
    // Crossings unrolled over the three edges: the loop form
    // paid indexing and iterator overhead on every row. Branch
    // updates match the f64 max/min folds here because a NaN
    // crossing (a zero difference times an infinite reciprocal)
    // loses every comparison, exactly as maxnum skipped it.
    macro_rules! cross {
        ($i:literal) => {{
            let step = step_w_x[$i];
            if step > 0. {
                let c = start_c + (guard_eps - w0[$i]) * inv_step_w_x[$i];
                if c > lower {
                    lower = c;
                }
                let c = start_c + (-guard_eps - w0[$i]) * inv_step_w_x[$i];
                if c > lower_outer {
                    lower_outer = c;
                }
            } else if step < 0. {
                let c = start_c + (guard_eps - w0[$i]) * inv_step_w_x[$i];
                if c < upper {
                    upper = c;
                }
                let c = start_c + (-guard_eps - w0[$i]) * inv_step_w_x[$i];
                if c < upper_outer {
                    upper_outer = c;
                }
            } else if w0[$i] <= -guard_eps {
                return (x_start, x_start, x_start, x_start);
            }
        }};
    }
    cross!(0);
    cross!(1);
    cross!(2);
    let x_end_f = f64::from(x_end);
    let ceil_to_end = |value: f64| -> u32 {
        if value.is_nan() || value <= 0. {
            0
        } else if value >= x_end_f {
            x_end
        } else {
            // In-range cast ceiling: the saturating cast truncates
            // toward zero, which is the floor for positive input,
            // and one comparison decides the fractional case. The
            // libm ceil call costs more per row than this whole
            // span proof.
            let floor = value as u32;
            if value > f64::from(floor) {
                floor + 1
            } else {
                floor
            }
        }
    };
    let mut first = ceil_to_end(lower - 0.5).max(x_start);
    let mut last = ceil_to_end(upper - 0.5).min(x_end);
    let outer_first = ceil_to_end(lower_outer - 0.5).clamp(x_start, x_end);
    let outer_last = ceil_to_end(upper_outer - 0.5).clamp(x_start, x_end);
    if first > last {
        return (outer_first, x_start, x_start, outer_last.max(x_start));
    }
    // Ends verify from the row-start weights plus the exact x
    // steps. The accumulated rounding stays orders below the
    // guard epsilon, which carries the same margin proof as the
    // crossing computation itself.
    let above = |x: u32| {
        let dx = f64::from(x - x_start);
        w0[0] + step_w_x[0] * dx > guard_eps
            && w0[1] + step_w_x[1] * dx > guard_eps
            && w0[2] + step_w_x[2] * dx > guard_eps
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
fn project_raw_matrix(
    matrix: &[[f32; 4]; 4],
    tri: &[Vertex; 3],
    width: u32,
    height: u32,
) -> Option<super::WorldTriRaw> {
    let mut screen = [[0.; 2]; 3];
    let mut inv_w = [0.; 3];
    let mut depth = [0.; 3];
    let mut colors = [[0f32; 4]; 3];
    for i in 0..3 {
        let projected = super::project_with_matrix(matrix, width, height, tri[i].position)?;
        screen[i] = projected.screen;
        inv_w[i] = projected.inv_w;
        depth[i] = projected.depth;
        colors[i] = super::color01(tri[i].color);
    }
    Some(super::WorldTriRaw {
        screen,
        inv_w,
        colors,
        depth,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // The segment anchor and span-walk crossings are derived
    // from the stored geometry at draw time, so the plan keeps
    // no per-triangle copy of either. The size also reflects
    // the packed byte colors landed after this test was added.
    #[cfg(target_pointer_width = "64")]
    #[test]
    fn world_plan_stores_no_derived_anchor_or_walk() {
        assert_eq!(size_of::<crate::soft::SlimWorldTri>(), 184);
        assert_eq!(size_of::<Option<crate::soft::WorldEntry>>(), 184);
    }

    // round_i64 differs from f64::round by one unit only when
    // the value sits half an ulp below a half integer at a
    // binade boundary (the slope_i product below) or is an odd
    // integer where the spacing is 1 (2^52 + 1). In the walk
    // that unit is 2^-32 px per row, far inside the span
    // proof's quarter-pixel slack, so the span is unchanged
    // even after the longest 255-row step between resyncs.
    #[test]
    fn span_walk_rounding_divergence_stays_inside_span_slack() {
        let slope_i = (0.5f64 - 2f64.powi(-54)) / 4294967296.;
        assert_eq!((slope_i * 4294967296.).round() as i64, 0);
        assert_eq!(round_i64(4503599627370497.), 4503599627370498);
        let step_w_x = [1.; 3];
        let inv_step_w_x = [1.; 3];
        let step_w_y = [-slope_i, 0., 0.];
        let mut walk = SpanWalk::new(step_w_x, inv_step_w_x, step_w_y, 0.1);
        assert!(walk.live());
        assert_eq!(walk.slope[0], 1);
        walk.resync(step_w_x, inv_step_w_x, 0.1, 0, &[-9.7, -9.7, 100.]);
        assert!(walk.live());
        let mut reference = SpanWalk {
            cross: walk.cross,
            slope: [0, walk.slope[1], walk.slope[2]],
            ok: true,
        };
        for _ in 0..255 {
            walk.step_row();
            reference.step_row();
        }
        let w0 = [0.; 3];
        assert_eq!(
            walk.span(step_w_x, 0.1, 0, 64, &w0),
            reference.span(step_w_x, 0.1, 0, 64, &w0)
        );
    }

    #[test]
    fn retention_admission_pins_the_ceiling_flat_and_world() {
        let flat_entry = size_of::<Option<crate::soft::FlatEntry>>();
        let world_entry = size_of::<Option<crate::soft::WorldEntry>>();
        let cases = [
            (flat_entry, 3 * size_of::<Vertex>() + flat_entry, false),
            (
                world_entry,
                3 * size_of::<Vertex>() + world_entry + size_of::<u32>(),
                true,
            ),
        ];
        for (entry, per_tri, with_bands) in cases {
            let bands = |n: usize| if with_bands { n } else { 0 };
            let under = CACHE_MAX_BYTES / per_tri;
            let bytes = retention_bytes(3 * under, under, entry, bands(under));
            assert_eq!(bytes, Some(under * per_tri), "entry={entry}");
            assert!(retention_fits(bytes), "entry={entry}");
            let over = under + 1;
            let bytes = retention_bytes(3 * over, over, entry, bands(over));
            assert_eq!(bytes, Some(over * per_tri), "entry={entry}");
            assert!(!retention_fits(bytes), "entry={entry}");
        }
    }

    #[test]
    fn retention_admission_rejects_overflow_and_accepts_the_exact_ceiling() {
        let exact = CACHE_MAX_BYTES / size_of::<Vertex>();
        assert_eq!(retention_bytes(exact, 0, 1, 0), Some(CACHE_MAX_BYTES));
        assert!(retention_fits(retention_bytes(exact, 0, 1, 0)));
        assert!(!retention_fits(retention_bytes(exact + 1, 0, 1, 0)));
        assert_eq!(retention_bytes(usize::MAX, 1, 1, 0), None);
        assert!(!retention_fits(None));
    }

    #[cfg(any(feature = "std", feature = "soft-executor"))]
    #[test]
    fn rect_pair_sampling_pins_mixed_batches() -> DrawResult {
        let color: crate::Color = [200, 30, 30, 255];
        let mut rects = Batch::default();
        for i in 0..4 {
            rects.rect(10. * i as f32, 0., 8., 6., color)?;
        }
        assert!(flat_samples_all_rect_pairs::<false>(&rects, 800, 520));

        let vertex = |x: f32, y: f32| Vertex::new([x, y, 0.], color);
        let mut mixed = Batch::default();
        for i in 0..4 {
            mixed.rect(10. * i as f32, 0., 8., 6., color)?;
        }
        mixed.triangle([vertex(100., 0.), vertex(140., 0.), vertex(120., 40.)])?;
        mixed.triangle([vertex(200., 0.), vertex(240., 0.), vertex(220., 40.)])?;
        assert!(!flat_samples_all_rect_pairs::<false>(&mixed, 800, 520));

        let mut single = Batch::default();
        single.triangle([vertex(100., 0.), vertex(140., 0.), vertex(120., 40.)])?;
        assert!(!flat_samples_all_rect_pairs::<false>(&single, 800, 520));
        Ok(())
    }
}

#[cfg(all(test, any(feature = "std", feature = "soft-executor")))]
mod band_tests {
    use super::*;

    fn scalar(y0: f64, y1: f64) -> Option<crate::soft::WorldEntry> {
        Some(crate::soft::WorldEntry::Scalar(crate::soft::WorldTriRaw {
            screen: [[0., y0], [0., y1], [0., y0]],
            inv_w: [1.; 3],
            depth: [0.; 3],
            colors: [[0.; 4]; 3],
        }))
    }

    #[test]
    fn bands_count_by_difference_and_keep_batch_order() {
        // Height 64 is four 16-row bands. Entry 1 spans them
        // all after clamping, entry 3 crosses one boundary,
        // the rest sit in one band or draw no rows.
        let plans = [
            None,
            scalar(-10., 70.),
            scalar(16., 32.),
            scalar(15., 17.),
            scalar(10., 10.),
            scalar(100., 120.),
            scalar(-50., -10.),
            scalar(48., 49.),
        ];
        let mut bands = alloc::vec![9, 9];
        let mut entries = alloc::vec![9];
        let mut cursors = alloc::vec![9, 9, 9];
        assert!(build_world_bands_into(
            || plans
                .iter()
                .enumerate()
                .map(|(index, entry)| (index as u32, entry)),
            64,
            &mut bands,
            &mut entries,
            &mut cursors
        ));
        assert_eq!(bands, [0, 2, 5, 6, 8]);
        assert_eq!(entries, [1, 3, 1, 2, 3, 1, 1, 7]);
        // Rebuilding into the same buffers replaces the index
        // and keeps the capacity the scratch path reuses.
        let (bands_cap, entries_cap) = (bands.capacity(), entries.capacity());
        assert!(build_world_bands_into(
            || plans
                .iter()
                .enumerate()
                .map(|(index, entry)| (index as u32, entry)),
            64,
            &mut bands,
            &mut entries,
            &mut cursors
        ));
        assert_eq!(bands, [0, 2, 5, 6, 8]);
        assert_eq!(entries, [1, 3, 1, 2, 3, 1, 1, 7]);
        assert!(bands.capacity() >= bands_cap);
        assert!(entries.capacity() >= entries_cap);
        // The retained wrapper agrees, and height zero reports
        // no index at all.
        let wrapped = build_world_bands(&plans, 64).expect("height 64 builds bands");
        assert_eq!(wrapped.offsets, bands);
        assert_eq!(wrapped.entries, entries);
        assert!(build_world_bands(&plans, 0).is_none());
        assert!(build_world_bands_into(
            || plans
                .iter()
                .enumerate()
                .map(|(index, entry)| (index as u32, entry)),
            0,
            &mut bands,
            &mut entries,
            &mut cursors
        ));
        assert_eq!(bands, [0]);
        assert!(entries.is_empty());
    }

    fn segmented_bands(
        segments: &[alloc::vec::Vec<Option<crate::soft::WorldEntry>>],
        height: u32,
        bands: &mut alloc::vec::Vec<u32>,
        entries: &mut alloc::vec::Vec<u32>,
        cursors: &mut alloc::vec::Vec<u32>,
    ) -> bool {
        build_world_bands_into(
            || {
                segments.iter().enumerate().flat_map(|(segment, stored)| {
                    stored
                        .iter()
                        .enumerate()
                        .map(move |(local, entry)| (pack_world_segment_ref(segment, local), entry))
                })
            },
            height,
            bands,
            entries,
            cursors,
        )
    }

    #[test]
    fn segmented_bands_pack_resolve_and_survive_cycles() {
        // Pack and decode are exact inverses inside the segment
        // bounds the sizing step guarantees.
        for (segment, local) in [(0usize, 0usize), (0, 63), (31, 32), (4095, 3)] {
            assert_eq!(
                unpack_world_segment_ref(pack_world_segment_ref(segment, local)),
                (segment, local)
            );
        }
        type Entry = Option<crate::soft::WorldEntry>;
        let mut segments: alloc::vec::Vec<alloc::vec::Vec<Entry>> = alloc::vec![
            alloc::vec![scalar(0., 16.), None, scalar(48., 64.)],
            alloc::vec![scalar(16., 32.), scalar(0., 32.)],
        ];
        let (mut bands, mut entries, mut cursors) = (alloc::vec![], alloc::vec![], alloc::vec![]);
        assert!(segmented_bands(
            &segments,
            64,
            &mut bands,
            &mut entries,
            &mut cursors
        ));
        // Band 0: segment 0 local 0, then segment 1 local 1.
        // Band 1: segment 1 local 0 and 1. Band 3: segment 0
        // local 2. The tombstone at segment 0 local 1 never
        // appears.
        assert_eq!(bands, [0, 2, 4, 4, 5]);
        assert_eq!(entries, [0, 65, 64, 65, 2]);
        for &reference in &entries {
            let (segment, local) = unpack_world_segment_ref(reference);
            assert!(segments[segment][local].is_some());
        }
        assert!(matches!(
            scratch_world_slot(&segments, WORLD_SEGMENT_TRIS),
            Some(crate::soft::WorldEntry::Scalar(_))
        ));
        assert!(scratch_world_slot(&segments, 1).is_none());
        assert!(scratch_world_slot(&segments, 3).is_none());

        // A second cycle with different segment contents
        // rebuilds the index into the same buffers and keeps
        // their capacity.
        let (bands_cap, entries_cap) = (bands.capacity(), entries.capacity());
        segments[0].clear();
        segments[0].push(scalar(16., 48.));
        segments[1].clear();
        segments[1].push(scalar(0., 16.));
        assert!(segmented_bands(
            &segments,
            64,
            &mut bands,
            &mut entries,
            &mut cursors
        ));
        // Band 0: segment 1 local 0. Bands 1 and 2: segment 0
        // local 0.
        assert_eq!(bands, [0, 1, 2, 3, 3]);
        assert_eq!(entries, [64, 0, 0]);
        assert!(bands.capacity() >= bands_cap);
        assert!(entries.capacity() >= entries_cap);

        // A third cycle back to fewer entries shrinks the
        // index, never the retained capacity.
        segments[0].clear();
        segments[1].clear();
        assert!(segmented_bands(
            &segments,
            64,
            &mut bands,
            &mut entries,
            &mut cursors
        ));
        assert_eq!(bands, [0, 0, 0, 0, 0]);
        assert!(entries.is_empty());
        assert!(entries.capacity() >= entries_cap);
    }
}
