//! Portable SIMD blend and depth kernels.

use core::simd::prelude::*;
use core::simd::{Mask, Simd};

use super::plan::BlendMode;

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
/// the gradients the plan stores in 0..1 units scaled by 255. The
/// alpha lane rides in 0..1 units over w instead, and for the
/// constant-alpha blend the rasterizer has already premultiplied
/// the color lanes by the shared alpha.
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

/// Accumulator start and per-pixel steps for one opaque world
/// segment, in the per-block kernel's units: inverse w and
/// depth-over-w at the segment's first lane, color over w in
/// byte units (the rasterizer premultiplies the constant-alpha
/// case, which never segments).
#[derive(Clone, Copy)]
pub(crate) struct WorldSegment {
    pub(crate) acc_iw: f32,
    pub(crate) step_iw: f32,
    pub(crate) acc_cw: [f32; 3],
    pub(crate) step_cw: [f32; 3],
    pub(crate) acc_zw: f64,
    pub(crate) step_zw: f64,
}

fn mask_bits<const L: usize>(mask: Mask<i32, L>) -> u32 {
    let bits = mask.to_bitmask();
    let valid = if L >= 32 { u32::MAX } else { (1u32 << L) - 1 };
    (bits as u32) & valid
}

fn load_packed<const L: usize>(dst: &[u8]) -> Simd<u32, L> {
    // Packed lanes are little-endian words (low byte is red).
    // A native unaligned load reads them correctly only on
    // little-endian targets, so big-endian targets keep the
    // per-pixel conversion. The cfg! folds away on LE.
    if cfg!(target_endian = "little") {
        // SAFETY: Callers pass exactly `L` pixels (4L bytes),
        // the size of one `Simd<u32, L>`. The read is
        // unaligned, so any byte offset the caller computed
        // is valid. LE only, per the branch condition.
        unsafe { core::ptr::read_unaligned(dst.as_ptr().cast::<Simd<u32, L>>()) }
    } else {
        Simd::from_array(core::array::from_fn(|i| {
            u32::from_le_bytes(
                dst[i * 4..i * 4 + 4]
                    .try_into()
                    .expect("packed pixel slice holds 4 bytes"),
            )
        }))
    }
}

fn store_packed<const L: usize>(dst: &mut [u8], packed: Simd<u32, L>) {
    if cfg!(target_endian = "little") {
        // SAFETY: Same contract as `load_packed`: `dst` holds
        // `L` pixels and the write covers exactly those
        // bytes. LE only, per the branch condition.
        unsafe { core::ptr::write_unaligned(dst.as_mut_ptr().cast::<Simd<u32, L>>(), packed) }
    } else {
        for (i, pixel) in packed.to_array().iter().enumerate() {
            dst[i * 4..i * 4 + 4].copy_from_slice(&pixel.to_le_bytes());
        }
    }
}

/// Shared fixed-point source-over blend over one lane block. `src`
/// channels are straight Q16 byte values, or premultiplied Q16
/// values when `premultiplied` holds. `alpha_q` is the Q24 alpha
/// fraction per lane (a splat for the constant modes). Returns the
/// blended packed pixels, an always-empty fallback mask, and the
/// packed destination for caller-side lane restoration.
///
/// Color contract: near-identical to the direct f64 reference, at
/// most one byte step per channel apart. Accumulators resync from
/// direct evaluation at least every 512 pixels on the world path
/// and every 128 pixels on the backdrop path; the wider world
/// bound keeps the stepped rounding orders below the half byte
/// that could move a packed byte by more than one step (see
/// `world_segment_opaque`). The flat rasterizer instead steps a row
/// accumulator in fixed point and resyncs it every 256 rows, and
/// the plan width guard bounds the horizontal drift over one row
/// to a quarter byte, so its blended values stay under half a
/// byte from the direct value. Fixed-point steps are exact
/// integers between resyncs, and the f32 world path rounds each
/// operation by a few Q16 units at most, by construction of the
/// plan guards (bounded steps, bounded inverse-w ratio).
/// Rounding both to bytes can therefore differ by at most one.
/// No lane recomputes through f64 for color; depth ties and
/// coverage keep their exact fallbacks in the callers.
///
/// Opaque lanes skip the clamp below for the same reason: every
/// opaque source reaching this core is already in [0, 255<<16].
/// The backdrop rasterizer clamps its block accumulators to
/// that range for opaque blends, and the world
/// kernel clamps straight color to [0, 255] before scaling.
/// The flat and fringe rasterizers do not clamp opaque
/// accumulators. Their stepped value at a covered lane differs
/// from the true source there (a convex combination of vertex
/// colors, hence in range) by the resync and step rounding
/// bound above, under half a byte on the flat path, so rounding
/// it cannot reach
/// the half-byte overshoot that would bleed into a neighboring
/// packed channel after rounding, and the rounded byte matches
/// the clamped value. Non-opaque lanes keep the
/// clamp: their blended sum can legitimately exceed the source
/// range before rounding.
///
/// The non-premultiplied premultiply runs in f32: `src` holds Q16
/// magnitudes below 2^26 and the clamped `alpha_q` fits the f32
/// mantissa exactly, so converting, multiplying by alpha scaled
/// by 2^-24 and truncating back lands within a few Q16 units of
/// the exact i64 product above, far inside the same margin.
#[inline(always)]
fn blend_core<
    const L: usize,
    const PREMULTIPLIED: bool,
    const OPAQUE: bool,
    const CLAMP_ALPHA: bool,
>(
    dst: &[u8],
    src: [Simd<i32, L>; 3],
    alpha_q: Simd<i32, L>,
) -> (Simd<u32, L>, Mask<i32, L>, Simd<u32, L>) {
    // Callers pass a splat already proven inside [0, 1<<24] for the
    // constant modes, so only the per-lane general alpha clamps.
    let alpha = if CLAMP_ALPHA {
        alpha_q
            .simd_max(Simd::splat(0))
            .simd_min(Simd::splat(1 << 24))
    } else {
        alpha_q
    };
    let alpha_f = if PREMULTIPLIED {
        Simd::splat(0.)
    } else {
        alpha.cast::<f32>() * Simd::splat(1. / 16_777_216.)
    };
    let rest = Simd::splat(1 << 24) - alpha;
    let rest_u = rest.cast::<u32>();
    // One packed load feeds every channel extraction and lets
    // callers restore flagged lanes from the original values
    // already in registers. Values are identical to the strided
    // byte loads they replace.
    let packed_dst = load_packed(dst);
    let fallback = Mask::splat(false);
    let mut out = [Simd::<i32, L>::splat(0); 4];
    for channel in 0..3 {
        let dst_term = if OPAQUE {
            Simd::splat(0)
        } else {
            let dst_u = (packed_dst >> Simd::splat((8 * channel) as u32)) & Simd::splat(0xFFu32);
            ((dst_u * rest_u) >> 8).cast::<i32>()
        };
        let source = if PREMULTIPLIED {
            src[channel]
        } else {
            // SAFETY: every source lane reaching this core is a
            // block accumulator plus at most 15 bounded steps, so
            // its magnitude stays below 2^29 (see the callers'
            // clamps and the plan step bound), and alpha_f lies in
            // [0, 1]. The product is finite and inside the i32
            // conversion range.
            unsafe { (src[channel].cast::<f32>() * alpha_f).to_int_unchecked() }
        };
        let mut value = if OPAQUE { source } else { source + dst_term };
        if !OPAQUE {
            value = value
                .simd_max(Simd::splat(0))
                .simd_min(Simd::splat(255 << 16));
        }
        out[channel] = (value + Simd::splat(32768)) >> 16;
    }
    if OPAQUE {
        out[3] = Simd::splat(255);
    } else {
        let dst_u = (packed_dst >> Simd::splat(24u32)) & Simd::splat(0xFFu32);
        let dst_term = ((dst_u * rest_u) >> 8).cast::<i32>();
        let alpha_term = ((alpha.cast::<u32>() * Simd::splat(255u32)) >> 8).cast::<i32>();
        let mut value = alpha_term + dst_term;
        value = value
            .simd_max(Simd::splat(0))
            .simd_min(Simd::splat(255 << 16));
        out[3] = (value + Simd::splat(32768)) >> 16;
    }
    let packed = out[0].cast::<u32>()
        | (out[1].cast::<u32>() << 8)
        | (out[2].cast::<u32>() << 16)
        | (out[3].cast::<u32>() << 24);
    (packed, fallback, packed_dst)
}

/// Flat affine kernel over one full lane block. `dst` holds exactly
/// `L` pixels. Returns zero: color lanes no longer fall back (see
/// the blend contract on `blend_core`).
#[inline(always)]
pub(crate) fn flat_kernel<const L: usize>(dst: &mut [u8], ctx: &FlatCtx) -> u32 {
    let lanes = Simd::<i32, L>::from_array(core::array::from_fn(|i| i as i32));
    let src = core::array::from_fn(|c| Simd::splat(ctx.acc[c]) + Simd::splat(ctx.step[c]) * lanes);
    let (packed, fallback, packed_dst) = match ctx.blend {
        BlendMode::Opaque => blend_core::<L, true, true, false>(dst, src, Simd::splat(1 << 24)),
        BlendMode::ConstAlpha => {
            blend_core::<L, true, false, false>(dst, src, Simd::splat(ctx.const_alpha_q))
        }
        BlendMode::General => blend_core::<L, false, false, true>(
            dst,
            src,
            Simd::splat(ctx.alpha_acc) + Simd::splat(ctx.alpha_step) * lanes,
        ),
    };
    let _ = (fallback, packed_dst);
    store_packed(dst, packed);
    0
}

/// Flat kernel over a tail block: lanes below `keep_below` take
/// the blended value, the rest keep the loaded destination. The
/// caller draws any fringe pixels inside the block first, so the
/// loaded destination already carries them. `dst` holds exactly
/// `L` pixels and the caller proves the block lies inside the
/// row. Returns zero, as [`flat_kernel`].
#[inline(always)]
pub(crate) fn flat_kernel_tail<const L: usize>(
    dst: &mut [u8],
    ctx: &FlatCtx,
    keep_below: u32,
) -> u32 {
    let lanes = Simd::<i32, L>::from_array(core::array::from_fn(|i| i as i32));
    let src = core::array::from_fn(|c| Simd::splat(ctx.acc[c]) + Simd::splat(ctx.step[c]) * lanes);
    let (packed, _fallback, packed_dst) = match ctx.blend {
        BlendMode::Opaque => blend_core::<L, true, true, false>(dst, src, Simd::splat(1 << 24)),
        BlendMode::ConstAlpha => {
            blend_core::<L, true, false, false>(dst, src, Simd::splat(ctx.const_alpha_q))
        }
        BlendMode::General => blend_core::<L, false, false, true>(
            dst,
            src,
            Simd::splat(ctx.alpha_acc) + Simd::splat(ctx.alpha_step) * lanes,
        ),
    };
    let keep: Mask<i32, L> = Mask::from_array(core::array::from_fn(|i| (i as u32) < keep_below));
    store_packed(dst, keep.select(packed, packed_dst));
    0
}

/// Pack one opaque accumulator block exactly as the opaque arm of
/// [`blend_core`] does: round-to-nearest byte per channel and
/// alpha 255. Callers keep every lane within half a byte of the
/// range the blend contract proves, so the rounded values fit
/// their bytes without spilling into a neighboring channel.
#[inline(always)]
fn pack_opaque<const L: usize>(acc: [Simd<i32, L>; 3]) -> Simd<u32, L> {
    let out: [Simd<i32, L>; 3] = core::array::from_fn(|c| (acc[c] + Simd::splat(32768)) >> 16);
    out[0].cast::<u32>()
        | (out[1].cast::<u32>() << 8)
        | (out[2].cast::<u32>() << 16)
        | Simd::splat(0xFF00_0000u32)
}

/// Opaque flat tail block: lanes below `keep_below` take the
/// packed accumulator value, the rest keep the loaded
/// destination. `dst` holds exactly `L` pixels.
#[inline(always)]
pub(crate) fn flat_tail_opaque<const L: usize>(
    dst: &mut [u8],
    acc: [i32; 3],
    step: [i32; 3],
    keep_below: u32,
) {
    let lanes = Simd::<i32, L>::from_array(core::array::from_fn(|i| i as i32));
    let cur = [
        Simd::<i32, L>::splat(acc[0]) + Simd::<i32, L>::splat(step[0]) * lanes,
        Simd::<i32, L>::splat(acc[1]) + Simd::<i32, L>::splat(step[1]) * lanes,
        Simd::<i32, L>::splat(acc[2]) + Simd::<i32, L>::splat(step[2]) * lanes,
    ];
    let packed = pack_opaque::<L>(cur);
    let keep = lanes.simd_lt(Simd::splat(keep_below as i32));
    store_packed(dst, keep.select(packed, load_packed(dst)));
}

/// Opaque flat row: `full_blocks` full blocks stepped in
/// registers, with one following block optionally masked to
/// `tail_keep` lanes. `dst` holds `full_blocks` lane blocks
/// plus the tail block when `tail_keep < L`; tail lanes at or
/// after `tail_keep` keep their loaded values, exactly as the
/// full-block stores followed by [`flat_tail_opaque`] would
/// leave them. One dispatch covers the whole interior span of
/// a row. Callers count `full_blocks` from the span they
/// already sized, so the kernel does not re-derive it from
/// `dst.len()` per row.
#[inline(always)]
pub(crate) fn flat_row_opaque<const L: usize>(
    dst: &mut [u8],
    acc: [i32; 3],
    step: [i32; 3],
    full_blocks: usize,
    tail_keep: u32,
) {
    debug_assert!(L.is_power_of_two());
    let lanes = Simd::<i32, L>::from_array(core::array::from_fn(|i| i as i32));
    let step_v0 = [
        Simd::<i32, L>::splat(step[0]),
        Simd::<i32, L>::splat(step[1]),
        Simd::<i32, L>::splat(step[2]),
    ];
    let mut cur = [
        Simd::<i32, L>::splat(acc[0]) + step_v0[0] * lanes,
        Simd::<i32, L>::splat(acc[1]) + step_v0[1] * lanes,
        Simd::<i32, L>::splat(acc[2]) + step_v0[2] * lanes,
    ];
    let step_shift = L.trailing_zeros() as i32;
    let step_v = [
        step_v0[0] << step_shift,
        step_v0[1] << step_shift,
        step_v0[2] << step_shift,
    ];
    let tail = tail_keep < L as u32;
    debug_assert_eq!(dst.len(), (full_blocks + usize::from(tail)) * L * 4);
    let full = full_blocks;
    if cfg!(target_endian = "little") {
        // SAFETY: `full` counts whole blocks before the optional
        // tail block, all inside `dst`, and the pointer advances
        // by one block per write. Writes are unaligned, matching
        // `store_packed`.
        let mut ptr = dst.as_mut_ptr();
        for _ in 0..full {
            // SAFETY: per the loop invariant above, `ptr` holds
            // `L` writable pixels.
            unsafe {
                ptr.cast::<Simd<u32, L>>()
                    .write_unaligned(pack_opaque::<L>(cur))
            };
            ptr = unsafe { ptr.add(L * 4) };
            cur[0] += step_v[0];
            cur[1] += step_v[1];
            cur[2] += step_v[2];
        }
        if tail {
            // SAFETY: `ptr` now addresses the final block inside
            // `dst`, which holds `L` readable and writable pixels.
            let tail_dst = unsafe { core::slice::from_raw_parts_mut(ptr, L * 4) };
            let packed = pack_opaque::<L>(cur);
            let keep = lanes.simd_lt(Simd::splat(tail_keep as i32));
            store_packed(tail_dst, keep.select(packed, load_packed(tail_dst)));
        }
    } else {
        let mut chunks = dst.chunks_exact_mut(L * 4);
        for _ in 0..full {
            let chunk = chunks.next().expect("full blocks counted from dst length");
            store_packed(chunk, pack_opaque::<L>(cur));
            cur[0] += step_v[0];
            cur[1] += step_v[1];
            cur[2] += step_v[2];
        }
        if tail {
            let chunk = chunks.next().expect("full blocks counted from dst length");
            let packed = pack_opaque::<L>(cur);
            let keep = lanes.simd_lt(Simd::splat(tail_keep as i32));
            store_packed(chunk, keep.select(packed, load_packed(chunk)));
        }
    }
}

/// World perspective kernel over one full lane block. Depth tests
/// LESS strictly against the stored f32 depth and writes only
/// passing lanes. The full-width store carries the loaded values
/// for rejected lanes. Returns the fallback mask for the depth
/// tie band only; flagged lanes are redone by the caller through
/// the scalar f64 reference. Color stays within one byte step of
/// that reference by the blend contract. A lane whose inverse-w
/// sum is non-positive also flags, as before.
///
/// With `TAIL` set, lanes at or after `keep_below` (callers pass
/// a value in `1..L`, the proven-interior remainder of a span)
/// never pass and never flag, so one masked block covers a tail
/// shorter than a lane block and the loads and stores past
/// `keep_below` rewrite the values they just read.
#[inline(always)]
pub(crate) fn world_kernel<const L: usize, const TAIL: bool>(
    dst: &mut [u8],
    depth: &mut [f32],
    ctx: &WorldCtx,
    keep_below: u32,
) -> u32 {
    debug_assert!(!TAIL || (1..=L as u32).contains(&keep_below));
    let lanes = Simd::<f32, L>::from_array(core::array::from_fn(|i| i as f32));
    let iw = Simd::splat(ctx.acc_iw) + Simd::splat(ctx.step_iw) * lanes;
    // Depth candidates are evaluated in f64 lanes and narrowed to
    // f32, matching the scalar reference depth (the f32 cast of
    // its f64 affine candidate) up to carried-weight rounding far
    // below the tie band. Storing a stepped f32 candidate instead
    // could round up past the reference depth and let an identical
    // later fragment through the tie fallback.
    let lanes64 = Simd::<f64, L>::from_array(core::array::from_fn(|i| i as f64));
    let candidate: Simd<f32, L> =
        (Simd::splat(ctx.acc_zw) + Simd::splat(ctx.step_zw) * lanes64).cast::<f32>();
    // SAFETY: Callers pass exactly `L` depth lanes, the size of
    // one `Simd<f32, L>`, at any byte offset. The read does not
    // require alignment.
    let stored = unsafe { core::ptr::read_unaligned(depth.as_ptr().cast::<Simd<f32, L>>()) };
    // The tie band below is a superset of the exact band (the two
    // range-end terms widen to a plain threshold each), so an
    // unflagged lane has its candidate inside [eps, 1 - eps] and
    // the range test in `pass` is already decided. Flagged lanes
    // keep the stored pixel and depth regardless of `pass`, and
    // the scalar redo applies the exact range test itself.
    let eps = Simd::splat(1e-5f32);
    let diff = candidate - stored;
    // Range-end flags as one clamp-and-compare in f32 lanes.
    // Testing the narrowed candidate directly lets LLVM rewrite
    // the compares onto the f64 lanes it was cast from, and the
    // resulting 64-bit masks then pay pack conversions to merge
    // with the f32 diff and inverse-w masks. Clamping through
    // max/min keeps every mask in f32 lanes on AVX2. The flagged
    // set is the old band (`candidate < eps || candidate >
    // 1 - eps`) plus NaN candidates, which compare unequal
    // against their clamp; flagged lanes redo through the scalar
    // path either way, and it rejects a NaN depth on its range
    // test exactly as the stored-value select did.
    let clamped = candidate.simd_max(eps).simd_min(Simd::splat(1. - 1e-5));
    let tie = diff.abs().simd_le(eps) | clamped.simd_ne(candidate) | iw.simd_le(Simd::splat(0.));
    let pass = candidate.simd_lt(stored);
    let (tie, pass) = if TAIL {
        let keep: Mask<i32, L> =
            Mask::from_array(core::array::from_fn(|i| (i as u32) < keep_below));
        (tie & keep, pass & keep)
    } else {
        (tie, pass)
    };
    let pass_bits = mask_bits(pass);
    let tie_bits = mask_bits(tie);
    // No lane passes, so color and blend cannot change any pixel
    // and every store would rewrite the loaded values. Skip them
    // and report only the tie lanes, which the caller redoes over
    // the untouched destination. The color fallback is always
    // empty (see `blend_core`), so the tie bits are the full
    // flagged set here.
    if pass_bits == 0 {
        return tie_bits;
    }
    // One reciprocal feeds every channel. The rounding difference
    // against per-channel division is about 1e-7 relative, far
    // inside the one-step color bound.
    let inv_iw = Simd::splat(1.) / iw;
    let mut src = [Simd::<i32, L>::splat(0); 3];
    for c in 0..3 {
        let straight = (Simd::splat(ctx.acc_cw[c]) + Simd::splat(ctx.step_cw[c]) * lanes) * inv_iw;
        let straight = straight
            .simd_max(Simd::splat(0.))
            .simd_min(Simd::splat(255.));
        // SAFETY: the clamp bounds every lane to [0, 255], so the
        // scaled value stays inside the i32 conversion range and
        // the truncating cast is exact in range.
        src[c] = unsafe { (straight * Simd::splat(65_536.) + Simd::splat(0.5)).to_int_unchecked() };
    }
    // The rasterizer premultiplies the constant-alpha gradients
    // and carries the alpha lane in 0..1 units over w, so only the
    // general blend evaluates an alpha lane here.
    let (alpha_q, premultiplied, opaque) = match ctx.blend {
        BlendMode::Opaque => (Simd::splat(1 << 24), true, true),
        BlendMode::ConstAlpha => (Simd::splat(ctx.const_alpha_q), true, false),
        BlendMode::General => {
            let alpha01 = ((Simd::splat(ctx.acc_cw[3]) + Simd::splat(ctx.step_cw[3]) * lanes)
                * inv_iw)
                .simd_max(Simd::splat(0.))
                .simd_min(Simd::splat(1.));
            // SAFETY: alpha01 is clamped to [0, 1] above, so the
            // scaled value stays inside the i32 conversion range.
            let q: Simd<i32, L> = unsafe {
                (alpha01 * Simd::splat(16_777_216.) + Simd::splat(0.5)).to_int_unchecked()
            };
            (q, false, false)
        }
    };
    let (blended, color_fallback, packed_dst) = match (premultiplied, opaque) {
        (true, true) => blend_core::<L, true, true, false>(dst, src, alpha_q),
        (true, false) => blend_core::<L, true, false, false>(dst, src, alpha_q),
        _ => blend_core::<L, false, false, true>(dst, src, alpha_q),
    };
    // Flagged lanes are recomputed by the caller over the
    // untouched destination, so they keep the original pixel
    // and depth here.
    let flagged = tie | color_fallback;
    let all_bits = if TAIL {
        (1u32 << keep_below) - 1
    } else if L >= 32 {
        u32::MAX
    } else {
        (1u32 << L) - 1
    };
    if !TAIL && pass_bits == all_bits && tie_bits == 0 && mask_bits(color_fallback) == 0 {
        // Every lane passes unflagged, so the selects below would
        // all pick the blended pixel and the candidate depth. A
        // tail block keeps the selects: its lanes past
        // `keep_below` must keep the loaded destination.
        store_packed(dst, blended);
        // SAFETY: Same `L`-lane contract as the stored load above.
        unsafe { core::ptr::write_unaligned(depth.as_mut_ptr().cast::<Simd<f32, L>>(), candidate) };
        return 0;
    }
    let kept_pixel = flagged.select(packed_dst, blended);
    store_packed(dst, pass.select(kept_pixel, packed_dst));
    let kept_depth = pass.select(flagged.select(stored, candidate), stored);
    // SAFETY: Same `L`-lane contract as the stored load above.
    unsafe { core::ptr::write_unaligned(depth.as_mut_ptr().cast::<Simd<f32, L>>(), kept_depth) };
    mask_bits(flagged)
}

/// Opaque world segment: `blocks` full lane blocks stepped
/// incrementally in registers, the world counterpart of
/// [`flat_segment_opaque`]. Accumulators start at the first lane
/// of the first block (the same values the per-block kernel
/// would read from its context there) and step by whole blocks,
/// so no per-block context construction, dispatch, or constant
/// reloads remain. Depth candidates step per block in f64
/// lanes from the segment anchor, so their rounding stays
/// within a few f64 ulps of the scalar candidate regardless of
/// segment length and far below the f32 tie band: flagged
/// lanes and winners match. Inverse-w and color
/// step in f32; their accumulated rounding over the segment
/// (bounded by the caller's 512-pixel resync distance) stays
/// orders below the half byte that could move a packed byte by
/// more than the one-step color contract allows, and the
/// inverse-w sign the tie test reads cannot flip under that
/// rounding because the plan guards bound the inverse-w ratio.
/// `fallbacks[i]` receives the tie mask of block `i`
/// (the opaque color fallback is always empty), so callers may
/// pass uninitialized storage and read back exactly the blocks
/// they requested; flagged lanes
/// keep the stored pixel and depth here and redo through the
/// scalar path in the caller, as in [`world_kernel`]. With
/// `UNIFORM` the shared straight color interpolates to itself,
/// so the packed splat replaces the per-lane division and the
/// color accumulators stay unused. `dst` holds `blocks` blocks
/// of `L` pixels and `depth` the matching depth lanes.
#[inline(always)]
pub(crate) fn world_segment_opaque<const L: usize, const UNIFORM: bool>(
    dst: &mut [u8],
    depth: &mut [f32],
    seg: &WorldSegment,
    uniform_packed: u32,
    fallbacks: &mut [core::mem::MaybeUninit<u32>],
) {
    let &WorldSegment {
        acc_iw,
        step_iw,
        acc_cw,
        step_cw,
        acc_zw,
        step_zw,
    } = seg;
    debug_assert_eq!(dst.len(), fallbacks.len() * L * 4);
    debug_assert_eq!(depth.len(), fallbacks.len() * L);
    let lanes = Simd::<f32, L>::from_array(core::array::from_fn(|i| i as f32));
    let lanes64 = Simd::<f64, L>::from_array(core::array::from_fn(|i| i as f64));
    let mut iw = Simd::splat(acc_iw) + Simd::splat(step_iw) * lanes;
    let iw_step = Simd::splat(step_iw * L as f32);
    let step_splat = Simd::splat(step_zw);
    // Depth candidates step in f64 lanes from the segment anchor
    // instead of re-evaluating `acc + step * lane` per block: one
    // add per block replaces the multiply, and the accumulated
    // rounding (one f64 ulp per block over at most 512 pixels)
    // stays orders below the f32 tie band, exactly as the
    // caller's row anchors already step in f64.
    let mut cand64 = Simd::splat(acc_zw) + step_splat * lanes64;
    let cand_step = step_splat * Simd::splat(L as f64);
    let mut cur_cw = [Simd::<f32, L>::splat(0.); 3];
    let mut cw_step = [Simd::<f32, L>::splat(0.); 3];
    if !UNIFORM {
        for c in 0..3 {
            cur_cw[c] = Simd::splat(acc_cw[c]) + Simd::splat(step_cw[c]) * lanes;
            cw_step[c] = Simd::splat(step_cw[c] * L as f32);
        }
    }
    let uniform_vec = Simd::<u32, L>::splat(uniform_packed);
    let eps = Simd::splat(1e-5f32);
    let hi = Simd::splat(1. - 1e-5);
    let zero = Simd::<f32, L>::splat(0.);
    let all_bits = if L >= 32 { u32::MAX } else { (1u32 << L) - 1 };
    // Index loop over raw block pointers: the zip-of-chunks
    // iterator form kept its state machine in memory and cost
    // more scalar instructions per block than the blend itself
    // on AVX2. The debug asserts above pin the block counts;
    // the caller contract (see the doc comment) guarantees the
    // exact extents.
    let mut dst_ptr = dst.as_mut_ptr();
    let mut depth_ptr = depth.as_mut_ptr();
    for fallback in fallbacks.iter_mut() {
        // SAFETY: One fallback slot per block and the extents
        // above keep both pointers inside their slices.
        let dst_chunk = unsafe { core::slice::from_raw_parts_mut(dst_ptr, L * 4) };
        let depth_chunk = unsafe { core::slice::from_raw_parts_mut(depth_ptr, L) };
        let candidate: Simd<f32, L> = cand64.cast::<f32>();
        // SAFETY: Same `L`-lane contract as the kernel depth load.
        let stored =
            unsafe { core::ptr::read_unaligned(depth_chunk.as_ptr().cast::<Simd<f32, L>>()) };
        let diff = candidate - stored;
        let clamped = candidate.simd_max(eps).simd_min(hi);
        let tie = diff.abs().simd_le(eps) | clamped.simd_ne(candidate) | iw.simd_le(zero);
        let pass = candidate.simd_lt(stored);
        let pass_bits = mask_bits(pass);
        let tie_bits = mask_bits(tie);
        fallback.write(tie_bits);
        if pass_bits != 0 {
            if UNIFORM {
                if pass_bits == all_bits && tie_bits == 0 {
                    store_packed(dst_chunk, uniform_vec);
                    // SAFETY: Same `L`-lane contract as the load above.
                    unsafe {
                        core::ptr::write_unaligned(
                            depth_chunk.as_mut_ptr().cast::<Simd<f32, L>>(),
                            candidate,
                        )
                    };
                } else {
                    let flagged = Mask::<i32, L>::from_bitmask(u64::from(tie_bits));
                    let packed_dst = load_packed(dst_chunk);
                    let kept_pixel = flagged.select(packed_dst, uniform_vec);
                    store_packed(dst_chunk, pass.select(kept_pixel, packed_dst));
                    let kept_depth = pass.select(flagged.select(stored, candidate), stored);
                    // SAFETY: Same `L`-lane contract as the load above.
                    unsafe {
                        core::ptr::write_unaligned(
                            depth_chunk.as_mut_ptr().cast::<Simd<f32, L>>(),
                            kept_depth,
                        )
                    };
                }
            } else {
                // One reciprocal feeds every channel, as in the
                // per-block kernel.
                let inv_iw = Simd::splat(1.) / iw;
                let mut src = [Simd::<i32, L>::splat(0); 3];
                for c in 0..3 {
                    let straight = (cur_cw[c] * inv_iw)
                        .simd_max(zero)
                        .simd_min(Simd::splat(255.));
                    // SAFETY: the clamp bounds every lane to
                    // [0, 255], as in the per-block kernel.
                    src[c] = unsafe {
                        (straight * Simd::splat(65_536.) + Simd::splat(0.5)).to_int_unchecked()
                    };
                }
                let packed = pack_opaque::<L>(src);
                if pass_bits == all_bits && tie_bits == 0 {
                    store_packed(dst_chunk, packed);
                    // SAFETY: Same `L`-lane contract as the load above.
                    unsafe {
                        core::ptr::write_unaligned(
                            depth_chunk.as_mut_ptr().cast::<Simd<f32, L>>(),
                            candidate,
                        )
                    };
                } else {
                    let flagged = Mask::<i32, L>::from_bitmask(u64::from(tie_bits));
                    let packed_dst = load_packed(dst_chunk);
                    let kept_pixel = flagged.select(packed_dst, packed);
                    store_packed(dst_chunk, pass.select(kept_pixel, packed_dst));
                    let kept_depth = pass.select(flagged.select(stored, candidate), stored);
                    // SAFETY: Same `L`-lane contract as the load above.
                    unsafe {
                        core::ptr::write_unaligned(
                            depth_chunk.as_mut_ptr().cast::<Simd<f32, L>>(),
                            kept_depth,
                        )
                    };
                }
            }
        }
        iw += iw_step;
        cand64 += cand_step;
        if !UNIFORM {
            for c in 0..3 {
                cur_cw[c] += cw_step[c];
            }
        }
        // SAFETY: Advances stay inside the slices by the same
        // per-block contract as the chunk slices above.
        dst_ptr = unsafe { dst_ptr.add(L * 4) };
        depth_ptr = unsafe { depth_ptr.add(L) };
    }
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
    world_kernel::<8, false>(dst, depth, ctx, 8)
}

#[cfg(all(
    target_arch = "x86_64",
    any(feature = "std", target_feature = "avx512f")
))]
#[target_feature(enable = "avx512f")]
unsafe fn world_kernel_avx512(dst: &mut [u8], depth: &mut [f32], ctx: &WorldCtx) -> u32 {
    world_kernel::<16, false>(dst, depth, ctx, 16)
}

#[cfg(all(target_arch = "x86_64", any(feature = "std", target_feature = "avx2")))]
#[target_feature(enable = "avx2")]
unsafe fn world_kernel_tail_avx2(
    dst: &mut [u8],
    depth: &mut [f32],
    ctx: &WorldCtx,
    keep_below: u32,
) -> u32 {
    world_kernel::<8, true>(dst, depth, ctx, keep_below)
}

#[cfg(all(
    target_arch = "x86_64",
    any(feature = "std", target_feature = "avx512f")
))]
#[target_feature(enable = "avx512f")]
unsafe fn world_kernel_tail_avx512(
    dst: &mut [u8],
    depth: &mut [f32],
    ctx: &WorldCtx,
    keep_below: u32,
) -> u32 {
    world_kernel::<16, true>(dst, depth, ctx, keep_below)
}

/// Runtime AVX2 and AVX-512F presence bits (bit 0 and bit 1),
/// detected once per process. The lane pick and every kernel
/// dispatch read the cached byte, so a block costs one relaxed
/// load where the detection macros threaded a check per call.
#[cfg(all(target_arch = "x86_64", feature = "std"))]
fn detected_features() -> u8 {
    static CACHE: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);
    let cached = CACHE.load(core::sync::atomic::Ordering::Relaxed);
    if cached != 0 {
        return cached;
    }
    let mut bits = 0u8;
    if is_x86_feature_detected!("avx2") {
        bits |= 1;
    }
    if is_x86_feature_detected!("avx512f") {
        bits |= 2;
    }
    // Presence bits never change within a process, so the
    // fallback lanes value 4 needs the sentinel in a spare bit
    // to stay cacheable on a baseline machine (bits reads 0 only
    // before the first store).
    let bits = bits | 4;
    CACHE.store(bits, core::sync::atomic::Ordering::Relaxed);
    bits
}

/// Lane width for this process or target.
pub(crate) fn pick_lanes() -> u8 {
    #[cfg(all(target_arch = "x86_64", feature = "std"))]
    {
        let bits = detected_features();
        if bits & 2 != 0 {
            16
        } else if bits & 1 != 0 {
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
    if detected_features() & 1 != 0 {
        // SAFETY: the cached AVX2 bit above just passed on this process.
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

#[cfg(all(target_arch = "x86_64", any(feature = "std", target_feature = "avx2")))]
#[target_feature(enable = "avx2")]
unsafe fn flat_kernel_tail_avx2(dst: &mut [u8], ctx: &FlatCtx, keep_below: u32) -> u32 {
    flat_kernel_tail::<8>(dst, ctx, keep_below)
}

#[cfg(all(
    target_arch = "x86_64",
    any(feature = "std", target_feature = "avx512f")
))]
#[target_feature(enable = "avx512f")]
unsafe fn flat_kernel_tail_avx512(dst: &mut [u8], ctx: &FlatCtx, keep_below: u32) -> u32 {
    flat_kernel_tail::<16>(dst, ctx, keep_below)
}

/// Width-selected masked flat tail block. The const comparisons
/// fold away in each generic instantiation.
#[inline(always)]
pub(crate) fn flat_block_tail_for<const L: usize>(
    dst: &mut [u8],
    ctx: &FlatCtx,
    keep_below: u32,
) -> u32 {
    if L >= 16 {
        flat_block_tail_w16(dst, ctx, keep_below)
    } else if L >= 8 {
        flat_block_tail_w8(dst, ctx, keep_below)
    } else {
        flat_kernel_tail::<4>(dst, ctx, keep_below)
    }
}

pub(crate) fn flat_block_tail_w8(dst: &mut [u8], ctx: &FlatCtx, keep_below: u32) -> u32 {
    #[cfg(all(target_arch = "x86_64", feature = "std"))]
    if detected_features() & 1 != 0 {
        // SAFETY: the cached AVX2 bit above just passed on this process.
        return unsafe { flat_kernel_tail_avx2(dst, ctx, keep_below) };
    }
    #[cfg(all(target_arch = "x86_64", not(feature = "std"), target_feature = "avx2"))]
    {
        // SAFETY: the compiler enabled AVX2 for this target, so the
        // instructions in the AVX2 instantiation are valid here.
        return unsafe { flat_kernel_tail_avx2(dst, ctx, keep_below) };
    }
    flat_kernel_tail::<8>(dst, ctx, keep_below)
}

pub(crate) fn flat_block_tail_w16(dst: &mut [u8], ctx: &FlatCtx, keep_below: u32) -> u32 {
    #[cfg(all(target_arch = "x86_64", feature = "std"))]
    if detected_features() & 2 != 0 {
        // SAFETY: the cached AVX-512F bit above just passed on this process.
        return unsafe { flat_kernel_tail_avx512(dst, ctx, keep_below) };
    }
    #[cfg(all(
        target_arch = "x86_64",
        not(feature = "std"),
        target_feature = "avx512f"
    ))]
    {
        // SAFETY: the compiler enabled AVX-512F for this target.
        return unsafe { flat_kernel_tail_avx512(dst, ctx, keep_below) };
    }
    flat_kernel_tail::<16>(dst, ctx, keep_below)
}

pub(crate) fn flat_block_w16(dst: &mut [u8], ctx: &FlatCtx) -> u32 {
    #[cfg(all(target_arch = "x86_64", feature = "std"))]
    if detected_features() & 2 != 0 {
        // SAFETY: the cached AVX-512F bit above just passed on this process.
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

#[cfg(all(target_arch = "x86_64", any(feature = "std", target_feature = "avx2")))]
#[target_feature(enable = "avx2")]
unsafe fn flat_tail_opaque_avx2(dst: &mut [u8], acc: [i32; 3], step: [i32; 3], keep_below: u32) {
    flat_tail_opaque::<8>(dst, acc, step, keep_below)
}

#[cfg(all(
    target_arch = "x86_64",
    any(feature = "std", target_feature = "avx512f")
))]
#[target_feature(enable = "avx512f")]
unsafe fn flat_tail_opaque_avx512(dst: &mut [u8], acc: [i32; 3], step: [i32; 3], keep_below: u32) {
    flat_tail_opaque::<16>(dst, acc, step, keep_below)
}

/// Width-selected opaque tail block.
#[inline(always)]
pub(crate) fn flat_tail_opaque_for<const L: usize>(
    dst: &mut [u8],
    acc: [i32; 3],
    step: [i32; 3],
    keep_below: u32,
) {
    if L >= 16 {
        flat_tail_opaque_w16(dst, acc, step, keep_below)
    } else if L >= 8 {
        flat_tail_opaque_w8(dst, acc, step, keep_below)
    } else {
        flat_tail_opaque::<4>(dst, acc, step, keep_below)
    }
}

#[inline(always)]
pub(crate) fn flat_tail_opaque_w8(dst: &mut [u8], acc: [i32; 3], step: [i32; 3], keep_below: u32) {
    #[cfg(all(target_arch = "x86_64", feature = "std"))]
    if detected_features() & 1 != 0 {
        // SAFETY: the cached AVX2 bit above just passed on this process.
        unsafe { flat_tail_opaque_avx2(dst, acc, step, keep_below) };
        return;
    }
    #[cfg(all(target_arch = "x86_64", not(feature = "std"), target_feature = "avx2"))]
    {
        // SAFETY: the compiler enabled AVX2 for this target.
        unsafe { flat_tail_opaque_avx2(dst, acc, step, keep_below) };
        return;
    }
    flat_tail_opaque::<8>(dst, acc, step, keep_below)
}

#[inline(always)]
pub(crate) fn flat_tail_opaque_w16(dst: &mut [u8], acc: [i32; 3], step: [i32; 3], keep_below: u32) {
    #[cfg(all(target_arch = "x86_64", feature = "std"))]
    if detected_features() & 2 != 0 {
        // SAFETY: the cached AVX-512F bit above just passed on this process.
        unsafe { flat_tail_opaque_avx512(dst, acc, step, keep_below) };
        return;
    }
    #[cfg(all(
        target_arch = "x86_64",
        not(feature = "std"),
        target_feature = "avx512f"
    ))]
    {
        // SAFETY: the compiler enabled AVX-512F for this target.
        unsafe { flat_tail_opaque_avx512(dst, acc, step, keep_below) };
        return;
    }
    flat_tail_opaque::<16>(dst, acc, step, keep_below)
}

#[cfg(all(target_arch = "x86_64", any(feature = "std", target_feature = "avx2")))]
#[target_feature(enable = "avx2")]
unsafe fn flat_row_opaque_avx2(
    dst: &mut [u8],
    acc: [i32; 3],
    step: [i32; 3],
    full_blocks: usize,
    tail_keep: u32,
) {
    flat_row_opaque::<8>(dst, acc, step, full_blocks, tail_keep)
}

#[cfg(all(
    target_arch = "x86_64",
    any(feature = "std", target_feature = "avx512f")
))]
#[target_feature(enable = "avx512f")]
unsafe fn flat_row_opaque_avx512(
    dst: &mut [u8],
    acc: [i32; 3],
    step: [i32; 3],
    full_blocks: usize,
    tail_keep: u32,
) {
    flat_row_opaque::<16>(dst, acc, step, full_blocks, tail_keep)
}

/// Width-selected opaque row covering full blocks plus an
/// optional masked tail block in one dispatch.
#[inline(always)]
pub(crate) fn flat_row_opaque_for<const L: usize>(
    dst: &mut [u8],
    acc: [i32; 3],
    step: [i32; 3],
    full_blocks: usize,
    tail_keep: u32,
) {
    if L >= 16 {
        flat_row_opaque_w16(dst, acc, step, full_blocks, tail_keep)
    } else if L >= 8 {
        flat_row_opaque_w8(dst, acc, step, full_blocks, tail_keep)
    } else {
        flat_row_opaque::<4>(dst, acc, step, full_blocks, tail_keep)
    }
}

#[inline(always)]
pub(crate) fn flat_row_opaque_w8(
    dst: &mut [u8],
    acc: [i32; 3],
    step: [i32; 3],
    full_blocks: usize,
    tail_keep: u32,
) {
    #[cfg(all(target_arch = "x86_64", feature = "std"))]
    if detected_features() & 1 != 0 {
        // SAFETY: the cached AVX2 bit above just passed on this process.
        unsafe { flat_row_opaque_avx2(dst, acc, step, full_blocks, tail_keep) };
        return;
    }
    #[cfg(all(target_arch = "x86_64", not(feature = "std"), target_feature = "avx2"))]
    {
        // SAFETY: the compiler enabled AVX2 for this target.
        unsafe { flat_row_opaque_avx2(dst, acc, step, full_blocks, tail_keep) };
        return;
    }
    flat_row_opaque::<8>(dst, acc, step, full_blocks, tail_keep)
}

#[inline(always)]
pub(crate) fn flat_row_opaque_w16(
    dst: &mut [u8],
    acc: [i32; 3],
    step: [i32; 3],
    full_blocks: usize,
    tail_keep: u32,
) {
    #[cfg(all(target_arch = "x86_64", feature = "std"))]
    if detected_features() & 2 != 0 {
        // SAFETY: the cached AVX-512F bit above just passed on this process.
        unsafe { flat_row_opaque_avx512(dst, acc, step, full_blocks, tail_keep) };
        return;
    }
    #[cfg(all(
        target_arch = "x86_64",
        not(feature = "std"),
        target_feature = "avx512f"
    ))]
    {
        // SAFETY: the compiler enabled AVX-512F for this target.
        unsafe { flat_row_opaque_avx512(dst, acc, step, full_blocks, tail_keep) };
        return;
    }
    flat_row_opaque::<16>(dst, acc, step, full_blocks, tail_keep)
}

pub(crate) fn world_block_w4(dst: &mut [u8], depth: &mut [f32], ctx: &WorldCtx) -> u32 {
    world_kernel::<4, false>(dst, depth, ctx, 4)
}

pub(crate) fn world_block_w8(dst: &mut [u8], depth: &mut [f32], ctx: &WorldCtx) -> u32 {
    #[cfg(all(target_arch = "x86_64", feature = "std"))]
    if detected_features() & 1 != 0 {
        // SAFETY: the cached AVX2 bit above just passed on this process.
        return unsafe { world_kernel_avx2(dst, depth, ctx) };
    }
    #[cfg(all(target_arch = "x86_64", not(feature = "std"), target_feature = "avx2"))]
    {
        // SAFETY: the compiler enabled AVX2 for this target.
        return unsafe { world_kernel_avx2(dst, depth, ctx) };
    }
    world_kernel::<8, false>(dst, depth, ctx, 8)
}

pub(crate) fn world_block_w16(dst: &mut [u8], depth: &mut [f32], ctx: &WorldCtx) -> u32 {
    #[cfg(all(target_arch = "x86_64", feature = "std"))]
    if detected_features() & 2 != 0 {
        // SAFETY: the cached AVX-512F bit above just passed on this process.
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
    world_kernel::<16, false>(dst, depth, ctx, 16)
}

/// Width-selected masked world tail block. The const comparisons
/// fold away in each generic instantiation.
#[inline(always)]
pub(crate) fn world_block_tail_for<const L: usize>(
    dst: &mut [u8],
    depth: &mut [f32],
    ctx: &WorldCtx,
    keep_below: u32,
) -> u32 {
    if L >= 16 {
        world_block_tail_w16(dst, depth, ctx, keep_below)
    } else if L >= 8 {
        world_block_tail_w8(dst, depth, ctx, keep_below)
    } else {
        world_kernel::<4, true>(dst, depth, ctx, keep_below)
    }
}

pub(crate) fn world_block_tail_w8(
    dst: &mut [u8],
    depth: &mut [f32],
    ctx: &WorldCtx,
    keep_below: u32,
) -> u32 {
    #[cfg(all(target_arch = "x86_64", feature = "std"))]
    if detected_features() & 1 != 0 {
        // SAFETY: the cached AVX2 bit above just passed on this process.
        return unsafe { world_kernel_tail_avx2(dst, depth, ctx, keep_below) };
    }
    #[cfg(all(target_arch = "x86_64", not(feature = "std"), target_feature = "avx2"))]
    {
        // SAFETY: the compiler enabled AVX2 for this target.
        return unsafe { world_kernel_tail_avx2(dst, depth, ctx, keep_below) };
    }
    world_kernel::<8, true>(dst, depth, ctx, keep_below)
}

pub(crate) fn world_block_tail_w16(
    dst: &mut [u8],
    depth: &mut [f32],
    ctx: &WorldCtx,
    keep_below: u32,
) -> u32 {
    #[cfg(all(target_arch = "x86_64", feature = "std"))]
    if detected_features() & 2 != 0 {
        // SAFETY: the cached AVX-512F bit above just passed on this process.
        return unsafe { world_kernel_tail_avx512(dst, depth, ctx, keep_below) };
    }
    #[cfg(all(
        target_arch = "x86_64",
        not(feature = "std"),
        target_feature = "avx512f"
    ))]
    {
        // SAFETY: the compiler enabled AVX-512F for this target.
        return unsafe { world_kernel_tail_avx512(dst, depth, ctx, keep_below) };
    }
    world_kernel::<16, true>(dst, depth, ctx, keep_below)
}

#[cfg(all(target_arch = "x86_64", any(feature = "std", target_feature = "avx2")))]
#[target_feature(enable = "avx2")]
unsafe fn world_segment_opaque_avx2<const UNIFORM: bool>(
    dst: &mut [u8],
    depth: &mut [f32],
    seg: &WorldSegment,
    uniform_packed: u32,
    fallbacks: &mut [core::mem::MaybeUninit<u32>],
) {
    world_segment_opaque::<8, UNIFORM>(dst, depth, seg, uniform_packed, fallbacks)
}

#[cfg(all(
    target_arch = "x86_64",
    any(feature = "std", target_feature = "avx512f")
))]
#[target_feature(enable = "avx512f")]
unsafe fn world_segment_opaque_avx512<const UNIFORM: bool>(
    dst: &mut [u8],
    depth: &mut [f32],
    seg: &WorldSegment,
    uniform_packed: u32,
    fallbacks: &mut [core::mem::MaybeUninit<u32>],
) {
    world_segment_opaque::<16, UNIFORM>(dst, depth, seg, uniform_packed, fallbacks)
}

/// Width-selected opaque world segment. One dispatch covers
/// every block up to the caller's accumulator resync.
#[inline(always)]
pub(crate) fn world_segment_for<const L: usize, const UNIFORM: bool>(
    dst: &mut [u8],
    depth: &mut [f32],
    seg: &WorldSegment,
    uniform_packed: u32,
    fallbacks: &mut [core::mem::MaybeUninit<u32>],
) {
    if L >= 16 {
        world_segment_w16::<UNIFORM>(dst, depth, seg, uniform_packed, fallbacks)
    } else if L >= 8 {
        world_segment_w8::<UNIFORM>(dst, depth, seg, uniform_packed, fallbacks)
    } else {
        world_segment_opaque::<4, UNIFORM>(dst, depth, seg, uniform_packed, fallbacks)
    }
}

pub(crate) fn world_segment_w8<const UNIFORM: bool>(
    dst: &mut [u8],
    depth: &mut [f32],
    seg: &WorldSegment,
    uniform_packed: u32,
    fallbacks: &mut [core::mem::MaybeUninit<u32>],
) {
    #[cfg(all(target_arch = "x86_64", feature = "std"))]
    if detected_features() & 1 != 0 {
        // SAFETY: the cached AVX2 bit above just passed on this process.
        unsafe { world_segment_opaque_avx2::<UNIFORM>(dst, depth, seg, uniform_packed, fallbacks) };
        return;
    }
    #[cfg(all(target_arch = "x86_64", not(feature = "std"), target_feature = "avx2"))]
    {
        // SAFETY: the compiler enabled AVX2 for this target.
        unsafe { world_segment_opaque_avx2::<UNIFORM>(dst, depth, seg, uniform_packed, fallbacks) };
        return;
    }
    world_segment_opaque::<8, UNIFORM>(dst, depth, seg, uniform_packed, fallbacks)
}

pub(crate) fn world_segment_w16<const UNIFORM: bool>(
    dst: &mut [u8],
    depth: &mut [f32],
    seg: &WorldSegment,
    uniform_packed: u32,
    fallbacks: &mut [core::mem::MaybeUninit<u32>],
) {
    #[cfg(all(target_arch = "x86_64", feature = "std"))]
    if detected_features() & 2 != 0 {
        // SAFETY: the cached AVX-512F bit above just passed on this process.
        unsafe {
            world_segment_opaque_avx512::<UNIFORM>(dst, depth, seg, uniform_packed, fallbacks)
        };
        return;
    }
    #[cfg(all(
        target_arch = "x86_64",
        not(feature = "std"),
        target_feature = "avx512f"
    ))]
    {
        // SAFETY: the compiler enabled AVX-512F for this target.
        unsafe {
            world_segment_opaque_avx512::<UNIFORM>(dst, depth, seg, uniform_packed, fallbacks)
        };
        return;
    }
    world_segment_opaque::<16, UNIFORM>(dst, depth, seg, uniform_packed, fallbacks)
}

/// Opaque world tail block: one masked lane block for the
/// proven-interior remainder of a span, lanes at or after
/// `keep_below` (callers pass `1..L`) never pass and never
/// flag, so their loaded pixel and depth stay untouched. This
/// is the segment counterpart for a single block, kept out of
/// the segment loop so full blocks keep their instruction
/// shape. Depth candidates evaluate directly from the segment
/// anchor in f64 lanes, exactly as the per-block kernel does.
/// Returns the tie mask; flagged lanes keep the stored pixel
/// and depth here and redo through the scalar path in the
/// caller. `dst` and `depth` hold exactly `L` lanes.
#[inline(always)]
pub(crate) fn world_tail_opaque<const L: usize, const UNIFORM: bool>(
    dst: &mut [u8],
    depth: &mut [f32],
    seg: &WorldSegment,
    uniform_packed: u32,
    keep_below: u32,
) -> u32 {
    debug_assert!((1..L as u32).contains(&keep_below));
    let &WorldSegment {
        acc_iw,
        step_iw,
        acc_cw,
        step_cw,
        acc_zw,
        step_zw,
    } = seg;
    let lanes = Simd::<f32, L>::from_array(core::array::from_fn(|i| i as f32));
    let lanes64 = Simd::<f64, L>::from_array(core::array::from_fn(|i| i as f64));
    let iw = Simd::splat(acc_iw) + Simd::splat(step_iw) * lanes;
    let candidate: Simd<f32, L> =
        (Simd::splat(acc_zw) + Simd::splat(step_zw) * lanes64).cast::<f32>();
    // SAFETY: Callers pass exactly `L` depth lanes, the size of
    // one `Simd<f32, L>`, at any byte offset. The read does not
    // require alignment.
    let stored = unsafe { core::ptr::read_unaligned(depth.as_ptr().cast::<Simd<f32, L>>()) };
    let eps = Simd::splat(1e-5f32);
    let diff = candidate - stored;
    let clamped = candidate.simd_max(eps).simd_min(Simd::splat(1. - 1e-5));
    let tie = diff.abs().simd_le(eps) | clamped.simd_ne(candidate) | iw.simd_le(Simd::splat(0.));
    let pass = candidate.simd_lt(stored);
    // Lane mask built in the vector mask domain: a bitmask-domain
    // mask would make the compiler pack and unpack the tie and
    // pass masks.
    let keep_mask = Mask::<i32, L>::from_array(core::array::from_fn(|i| (i as u32) < keep_below));
    let tie = tie & keep_mask;
    let pass = pass & keep_mask;
    let pass_bits = mask_bits(pass);
    let tie_bits = mask_bits(tie);
    if pass_bits == 0 {
        return tie_bits;
    }
    let packed = if UNIFORM {
        Simd::splat(uniform_packed)
    } else {
        let inv_iw = Simd::splat(1.) / iw;
        let mut src = [Simd::<i32, L>::splat(0); 3];
        for c in 0..3 {
            let straight = (Simd::splat(acc_cw[c]) + Simd::splat(step_cw[c]) * lanes) * inv_iw;
            let straight = straight
                .simd_max(Simd::splat(0.))
                .simd_min(Simd::splat(255.));
            // SAFETY: the clamp bounds every lane to [0, 255], so
            // the scaled value stays inside the i32 conversion
            // range and the truncating cast is exact in range.
            src[c] =
                unsafe { (straight * Simd::splat(65_536.) + Simd::splat(0.5)).to_int_unchecked() };
        }
        pack_opaque::<L>(src)
    };
    let flagged = tie;
    let packed_dst = load_packed(dst);
    let kept_pixel = flagged.select(packed_dst, packed);
    store_packed(dst, pass.select(kept_pixel, packed_dst));
    let kept_depth = pass.select(flagged.select(stored, candidate), stored);
    // SAFETY: Same `L`-lane contract as the stored load above.
    unsafe { core::ptr::write_unaligned(depth.as_mut_ptr().cast::<Simd<f32, L>>(), kept_depth) };
    tie_bits
}

#[cfg(all(target_arch = "x86_64", any(feature = "std", target_feature = "avx2")))]
#[target_feature(enable = "avx2")]
unsafe fn world_tail_opaque_avx2<const UNIFORM: bool>(
    dst: &mut [u8],
    depth: &mut [f32],
    seg: &WorldSegment,
    uniform_packed: u32,
    keep_below: u32,
) -> u32 {
    world_tail_opaque::<8, UNIFORM>(dst, depth, seg, uniform_packed, keep_below)
}

#[cfg(all(
    target_arch = "x86_64",
    any(feature = "std", target_feature = "avx512f")
))]
#[target_feature(enable = "avx512f")]
unsafe fn world_tail_opaque_avx512<const UNIFORM: bool>(
    dst: &mut [u8],
    depth: &mut [f32],
    seg: &WorldSegment,
    uniform_packed: u32,
    keep_below: u32,
) -> u32 {
    world_tail_opaque::<16, UNIFORM>(dst, depth, seg, uniform_packed, keep_below)
}

/// Width-selected opaque world tail block.
#[inline(always)]
pub(crate) fn world_tail_opaque_for<const L: usize, const UNIFORM: bool>(
    dst: &mut [u8],
    depth: &mut [f32],
    seg: &WorldSegment,
    uniform_packed: u32,
    keep_below: u32,
) -> u32 {
    if L >= 16 {
        world_tail_opaque_w16::<UNIFORM>(dst, depth, seg, uniform_packed, keep_below)
    } else if L >= 8 {
        world_tail_opaque_w8::<UNIFORM>(dst, depth, seg, uniform_packed, keep_below)
    } else {
        world_tail_opaque::<4, UNIFORM>(dst, depth, seg, uniform_packed, keep_below)
    }
}

pub(crate) fn world_tail_opaque_w8<const UNIFORM: bool>(
    dst: &mut [u8],
    depth: &mut [f32],
    seg: &WorldSegment,
    uniform_packed: u32,
    keep_below: u32,
) -> u32 {
    #[cfg(all(target_arch = "x86_64", feature = "std"))]
    if detected_features() & 1 != 0 {
        // SAFETY: the cached AVX2 bit above just passed on this process.
        return unsafe {
            world_tail_opaque_avx2::<UNIFORM>(dst, depth, seg, uniform_packed, keep_below)
        };
    }
    #[cfg(all(target_arch = "x86_64", not(feature = "std"), target_feature = "avx2"))]
    {
        // SAFETY: the compiler enabled AVX2 for this target.
        return unsafe {
            world_tail_opaque_avx2::<UNIFORM>(dst, depth, seg, uniform_packed, keep_below)
        };
    }
    world_tail_opaque::<8, UNIFORM>(dst, depth, seg, uniform_packed, keep_below)
}

pub(crate) fn world_tail_opaque_w16<const UNIFORM: bool>(
    dst: &mut [u8],
    depth: &mut [f32],
    seg: &WorldSegment,
    uniform_packed: u32,
    keep_below: u32,
) -> u32 {
    #[cfg(all(target_arch = "x86_64", feature = "std"))]
    if detected_features() & 2 != 0 {
        // SAFETY: the cached AVX-512F bit above just passed on this process.
        return unsafe {
            world_tail_opaque_avx512::<UNIFORM>(dst, depth, seg, uniform_packed, keep_below)
        };
    }
    #[cfg(all(
        target_arch = "x86_64",
        not(feature = "std"),
        target_feature = "avx512f"
    ))]
    {
        // SAFETY: the compiler enabled AVX-512F for this target.
        unsafe { world_tail_opaque_avx512::<UNIFORM>(dst, depth, seg, uniform_packed, keep_below) };
        return;
    }
    world_tail_opaque::<16, UNIFORM>(dst, depth, seg, uniform_packed, keep_below)
}

/// Backdrop depth verdict for one lane block: `(any_pass,
/// any_fail)` where a lane passes when its sign-masked depth bits
/// exceed `limit_bits`. `depth` holds exactly `L` lanes. This is
/// the per-block form of the masked-bit classification the
/// backdrop rasterizer applies over spans: all-pass blocks draw
/// through the flat kernel, all-fail blocks skip, partial blocks
/// redraw lane by lane, so the verdict only has to separate the
/// three cases exactly as the per-lane loop did.
#[inline(always)]
fn backdrop_verdict<const L: usize>(depth: &[f32], limit_bits: u32) -> (bool, bool) {
    // SAFETY: Callers pass exactly `L` depth lanes, the size of
    // one `Simd<u32, L>`, at any byte offset. The read does not
    // require alignment, and f32 lanes reinterpret as u32 bits.
    let bits = unsafe { core::ptr::read_unaligned(depth.as_ptr().cast::<Simd<u32, L>>()) };
    let masked = bits & Simd::splat(0x7fff_ffffu32);
    let pass_bits = masked.simd_gt(Simd::splat(limit_bits)).to_bitmask() as u32;
    let all_bits = if L >= 32 { u32::MAX } else { (1u32 << L) - 1 };
    (pass_bits != 0, pass_bits != all_bits)
}

#[cfg(all(target_arch = "x86_64", any(feature = "std", target_feature = "avx2")))]
#[target_feature(enable = "avx2")]
unsafe fn backdrop_verdict_avx2(depth: &[f32], limit_bits: u32) -> (bool, bool) {
    backdrop_verdict::<8>(depth, limit_bits)
}

#[cfg(all(
    target_arch = "x86_64",
    any(feature = "std", target_feature = "avx512f")
))]
#[target_feature(enable = "avx512f")]
unsafe fn backdrop_verdict_avx512(depth: &[f32], limit_bits: u32) -> (bool, bool) {
    backdrop_verdict::<16>(depth, limit_bits)
}

/// Width-selected backdrop block verdict.
#[inline(always)]
pub(crate) fn backdrop_verdict_for<const L: usize>(depth: &[f32], limit_bits: u32) -> (bool, bool) {
    if L >= 16 {
        backdrop_verdict_w16(depth, limit_bits)
    } else if L >= 8 {
        backdrop_verdict_w8(depth, limit_bits)
    } else {
        backdrop_verdict::<4>(depth, limit_bits)
    }
}

pub(crate) fn backdrop_verdict_w8(depth: &[f32], limit_bits: u32) -> (bool, bool) {
    #[cfg(all(target_arch = "x86_64", feature = "std"))]
    if detected_features() & 1 != 0 {
        // SAFETY: the cached AVX2 bit above just passed on this process.
        return unsafe { backdrop_verdict_avx2(depth, limit_bits) };
    }
    #[cfg(all(target_arch = "x86_64", not(feature = "std"), target_feature = "avx2"))]
    {
        // SAFETY: the compiler enabled AVX2 for this target.
        return unsafe { backdrop_verdict_avx2(depth, limit_bits) };
    }
    backdrop_verdict::<8>(depth, limit_bits)
}

pub(crate) fn backdrop_verdict_w16(depth: &[f32], limit_bits: u32) -> (bool, bool) {
    #[cfg(all(target_arch = "x86_64", feature = "std"))]
    if detected_features() & 2 != 0 {
        // SAFETY: the cached AVX-512F bit above just passed on this process.
        return unsafe { backdrop_verdict_avx512(depth, limit_bits) };
    }
    #[cfg(all(
        target_arch = "x86_64",
        not(feature = "std"),
        target_feature = "avx512f"
    ))]
    {
        // SAFETY: the compiler enabled AVX-512F for this target.
        return unsafe { backdrop_verdict_avx512(depth, limit_bits) };
    }
    backdrop_verdict::<16>(depth, limit_bits)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opaque_ctx() -> WorldCtx {
        WorldCtx {
            acc_iw: 1.,
            step_iw: 0.,
            acc_cw: [128., 64., 32., 255.],
            step_cw: [0.; 4],
            acc_zw: 0.5,
            step_zw: 0.,
            blend: BlendMode::Opaque,
            const_alpha_q: 1 << 24,
        }
    }

    fn run_tail<const L: usize>(keep: u32, depth: &mut [f32]) -> (alloc::vec::Vec<u8>, u32) {
        let mut dst = alloc::vec![7u8, 8, 9, 10].repeat(L);
        let fallback = world_kernel::<L, true>(&mut dst, depth, &opaque_ctx(), keep);
        (dst, fallback)
    }

    fn lane(dst: &[u8], i: usize) -> &[u8] {
        &dst[i * 4..i * 4 + 4]
    }

    /// Masked tail block pins: lanes below `keep` take the
    /// blended source and candidate depth, lanes at or after
    /// `keep` keep the loaded pixel and depth, and tie flags
    /// never leak past `keep`.
    #[test]
    fn world_tail_keep_one_and_keep_last_lane() {
        // keep = 1: only lane 0 writes.
        let mut depth = [1.0f32; 8];
        let (dst, fallback) = run_tail::<8>(1, &mut depth);
        assert_eq!(fallback, 0);
        assert_eq!(lane(&dst, 0), &[128, 64, 32, 255]);
        assert_eq!(depth[0], 0.5);
        for (i, &stored) in depth.iter().enumerate().skip(1) {
            assert_eq!(lane(&dst, i), &[7, 8, 9, 10], "lane {i}");
            assert_eq!(stored, 1.0, "lane {i}");
        }
        // keep = L - 1: lanes 0..6 write, lane 7 keeps.
        let mut depth = [1.0f32; 8];
        let (dst, fallback) = run_tail::<8>(7, &mut depth);
        assert_eq!(fallback, 0);
        for (i, &stored) in depth.iter().enumerate().take(7) {
            assert_eq!(lane(&dst, i), &[128, 64, 32, 255], "lane {i}");
            assert_eq!(stored, 0.5, "lane {i}");
        }
        assert_eq!(lane(&dst, 7), &[7, 8, 9, 10]);
        assert_eq!(depth[7], 1.0);
        // Narrow width, same contract.
        let mut depth = [1.0f32; 4];
        let (dst, fallback) = run_tail::<4>(3, &mut depth);
        assert_eq!(fallback, 0);
        assert_eq!(lane(&dst, 3), &[7, 8, 9, 10]);
        assert_eq!(depth[3], 1.0);
    }

    #[test]
    fn world_tail_ties_flag_only_below_keep() {
        // Stored depth equals the candidate everywhere: lanes
        // below keep flag for the scalar redo and keep their
        // pixels; the lane at keep stays unflagged and untouched.
        let mut depth = [0.5f32; 8];
        let (dst, fallback) = run_tail::<8>(7, &mut depth);
        assert_eq!(fallback, 0b0111_1111);
        for (i, &stored) in depth.iter().enumerate() {
            assert_eq!(lane(&dst, i), &[7, 8, 9, 10], "lane {i}");
            assert_eq!(stored, 0.5, "lane {i}");
        }
        // A tie past keep must not flag or write: lane 3 ties
        // while lane 0 passes cleanly under keep = 1.
        let mut depth = [1.0f32; 8];
        depth[3] = 0.5;
        let (dst, fallback) = run_tail::<8>(1, &mut depth);
        assert_eq!(fallback, 0);
        assert_eq!(lane(&dst, 0), &[128, 64, 32, 255]);
        assert_eq!(lane(&dst, 3), &[7, 8, 9, 10]);
        assert_eq!(depth[3], 0.5);
    }
}
