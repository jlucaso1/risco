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
