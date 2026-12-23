//! Generic composition drawing for [`Surface`](super::Surface)
//! formats that do not delegate to the byte rasterizer:
//! backdrop, world, indexed and textured layers through the
//! same coverage, depth and sampling rules the byte target
//! applies, compositing in the format working space.
//!
//! Validation mirrors `Target::draw_composition` arm for arm,
//! so an invalid camera, view, blend mode or texture handle
//! returns the same error before the clear touches a pixel.
//! Depth, texture slots and the strip pool come from the
//! [`SoftState`](crate::SoftState) the format state exposes;
//! without one, nonempty world and textured layers return
//! [`Error::UnsupportedLayer`], as a target built without
//! the `soft` feature does. Flat, backdrop, world and
//! indexed layers split over row strips when a pool is
//! installed, each strip writing disjoint pixel and depth
//! rows in layer order, so output matches the single-thread
//! path exactly. Textured layers draw on the calling
//! thread, as they do on the byte target.

#[cfg(feature = "soft")]
use crate::Vertex;
use crate::{Batch, Color, Composition, DrawResult, Error, Layer};

#[cfg(feature = "blend")]
use super::Blended;
#[cfg(feature = "soft")]
use super::{DrawState, blend_fragment};
use super::{GenericOpts, Pixel, SourceOver, draw_generic};
#[cfg(feature = "soft")]
use crate::offscreen::composition_needs_depth;
#[cfg(feature = "soft")]
use crate::offscreen::{clamp_ceil_u32, clamp_floor_u32};
#[cfg(all(feature = "soft", feature = "textures"))]
use crate::offscreen::{edge_xy, top_left_xy};

/// Whether strip dispatch can run: the `soft` rasterizer
/// state with a `std` pool or a caller executor behind it.
#[cfg(all(feature = "soft", any(feature = "std", feature = "soft-executor")))]
const POOL: bool = true;
#[cfg(not(all(feature = "soft", any(feature = "std", feature = "soft-executor"))))]
const POOL: bool = false;

/// Fill the surface through the strip pool when one is
/// installed and the fill is large enough to repay waking
/// it. Returns whether the pool drew.
pub(super) fn dispatch_clear<P: Pixel>(
    pixels: &mut [P],
    width: u32,
    height: u32,
    color: Color,
    state: &mut P::State,
) -> bool {
    #[cfg(not(all(feature = "soft", any(feature = "std", feature = "soft-executor"))))]
    {
        let _ = (pixels, width, height, color, state);
        return false;
    }
    #[cfg(all(feature = "soft", any(feature = "std", feature = "soft-executor")))]
    if height < 64 || u64::from(width) * u64::from(height) < 1 << 20 {
        return false;
    }
    #[cfg(all(feature = "soft", any(feature = "std", feature = "soft-executor")))]
    dispatch::<P>(
        pixels,
        width,
        height,
        None,
        pool_of::<P>(state),
        Job::Clear {
            color,
            fill_depth: false,
        },
    )
}

/// Draw one source-over flat or backdrop batch through the
/// strip pool when one is installed and the sampled work
/// estimate repays the wake, mirroring the byte dispatch
/// gates. Returns whether the pool drew.
pub(super) fn dispatch_flat<P: Pixel>(
    pixels: &mut [P],
    width: u32,
    height: u32,
    batch: &Batch,
    ignore_z: bool,
    state: &mut P::State,
) -> bool {
    #[cfg(all(feature = "soft", any(feature = "std", feature = "soft-executor")))]
    {
        if height < 64 || batch.vertices().is_empty() {
            return false;
        }
        let estimate = if ignore_z {
            crate::soft::backdrop_work_estimate(
                batch,
                width,
                height,
                crate::soft::BACKDROP_DISPATCH_MIN_WORK,
            ) >= crate::soft::BACKDROP_DISPATCH_MIN_WORK
        } else {
            crate::soft::flat_work_estimate(batch, crate::soft::FLAT_DISPATCH_MIN_WORK)
                >= crate::soft::FLAT_DISPATCH_MIN_WORK
        };
        if !estimate {
            return false;
        }
        dispatch::<P>(
            pixels,
            width,
            height,
            None,
            pool_of::<P>(state),
            Job::Flat { batch, ignore_z },
        )
    }
    #[cfg(not(all(feature = "soft", any(feature = "std", feature = "soft-executor"))))]
    {
        let _ = (pixels, width, height, batch, ignore_z, state);
        false
    }
}

/// One strip job. Payloads borrow the layer data for the
/// duration of the pool job, which blocks until every strip
/// finished.
#[cfg(all(feature = "soft", any(feature = "std", feature = "soft-executor")))]
enum Job<'a> {
    Clear {
        color: Color,
        fill_depth: bool,
    },
    Flat {
        batch: &'a Batch,
        ignore_z: bool,
    },
    Backdrop {
        batch: &'a Batch,
    },
    #[cfg(feature = "soft")]
    World {
        batch: &'a Batch,
        matrix: [[f32; 4]; 4],
    },
    #[cfg(all(feature = "soft", feature = "mesh3d"))]
    Indexed {
        mesh: &'a crate::Mesh,
        instances: &'a [crate::Transform3D],
        base: [[f32; 4]; 4],
    },
}

/// Shared read data plus the disjoint pixel and depth bases
/// for one strip job. Lives on the calling thread stack
/// while the pool job blocks, so raw pointers stay valid.
#[cfg(all(feature = "soft", any(feature = "std", feature = "soft-executor")))]
struct StripCtx<'a, P> {
    pixels: *mut P,
    depth: *mut f32,
    depth_len: usize,
    width: u32,
    height: u32,
    job: Job<'a>,
}

/// The strip pool in the format state, when one is
/// installed.
#[cfg(all(feature = "soft", any(feature = "std", feature = "soft-executor")))]
fn pool_of<P: Pixel>(state: &P::State) -> Option<&crate::soft::StripPool> {
    state.soft().and_then(|soft| soft.pool.as_ref())
}

/// Run one strip job over `pool`. Returns false when no
/// pool is installed, where callers keep the serial code
/// unchanged. The pool and depth slice arrive separately
/// so callers can split both out of the format state in
/// one borrow.
#[cfg(all(feature = "soft", any(feature = "std", feature = "soft-executor")))]
fn dispatch<P: Pixel>(
    pixels: &mut [P],
    width: u32,
    height: u32,
    depth: Option<&mut [f32]>,
    pool: Option<&crate::soft::StripPool>,
    job: Job<'_>,
) -> bool {
    let Some(pool) = pool else {
        return false;
    };
    // The trait entry points are safe API over a caller
    // slice, so prove the slice covers the named surface
    // before strips reconstruct row slices from its base.
    // A short slice keeps the serial scan, whose indexing
    // stays safe. Depth jobs likewise require a depth
    // buffer covering the surface.
    let Some(area) = (width as usize).checked_mul(height as usize) else {
        return false;
    };
    if pixels.len() < area {
        return false;
    }
    let needs_depth = match &job {
        Job::Clear { fill_depth, .. } => *fill_depth,
        Job::Flat { .. } => false,
        Job::Backdrop { .. } => true,
        #[cfg(feature = "soft")]
        Job::World { .. } => true,
        #[cfg(all(feature = "soft", feature = "mesh3d"))]
        Job::Indexed { .. } => true,
    };
    if needs_depth && depth.as_ref().is_none_or(|depth| depth.len() < area) {
        return false;
    }
    let (depth_ptr, depth_len) = match depth {
        Some(depth) => (depth.as_mut_ptr(), depth.len()),
        None => (core::ptr::null_mut(), 0),
    };
    let mut ctx = StripCtx::<P> {
        pixels: pixels.as_mut_ptr(),
        depth: depth_ptr,
        depth_len,
        width,
        height,
        job,
    };
    pool.run(
        &mut ctx as *mut StripCtx<'_, P> as *mut core::ffi::c_void,
        strip_run::<P>,
        0,
        height,
        4,
        16,
    );
    true
}

/// One strip of a dispatched job: rows `[top, bottom)` of
/// the pixel and depth buffers, drawn in layer order.
#[cfg(all(feature = "soft", any(feature = "std", feature = "soft-executor")))]
fn strip_run<P: Pixel>(ptr: *mut core::ffi::c_void, top: u32, bottom: u32, _id: usize) {
    // SAFETY: The context lives on the dispatching thread
    // stack for the whole pool job. The job blocks until
    // every strip reports done, so references derived here
    // cannot outlive it. Strip row ranges are disjoint and
    // cover the height once, so the pixel and depth slices
    // for `[top, bottom)` never alias another strip.
    let ctx = unsafe { &*ptr.cast::<StripCtx<'_, P>>() };
    let width = ctx.width as usize;
    let rows = bottom.saturating_sub(top) as usize;
    // SAFETY: The disjointness contract above; the base
    // pointers come from the owning surface and depth
    // buffer, which outlive the job.
    let pixels = unsafe {
        core::slice::from_raw_parts_mut(ctx.pixels.add(top as usize * width), rows * width)
    };
    let depth_len = if ctx.depth_len >= width * ctx.height as usize {
        rows * width
    } else {
        0
    };
    // SAFETY: Same contract; a short or absent depth buffer
    // hands out an empty slice, which only backdrop and
    // world jobs read, and those dispatch only after the
    // composition sized the buffer.
    let depth = if depth_len == 0 {
        // An absent depth buffer is a null base; an empty
        // slice still needs a valid pointer.
        &mut [][..]
    } else {
        unsafe { core::slice::from_raw_parts_mut(ctx.depth.add(top as usize * width), depth_len) }
    };
    match &ctx.job {
        Job::Clear { color, fill_depth } => {
            pixels.fill(P::from_straight(*color));
            if *fill_depth {
                depth.fill(1.);
            }
        }
        Job::Flat { batch, ignore_z } => {
            let opts = if *ignore_z {
                GenericOpts::BACKDROP
            } else {
                GenericOpts::FLAT
            };
            draw_generic(
                pixels,
                ctx.width,
                ctx.height,
                [0, top, ctx.width, bottom],
                top,
                batch,
                &SourceOver,
                |_, _| 1.,
                opts,
                None,
            );
        }
        Job::Backdrop { batch } => {
            draw_generic(
                pixels,
                ctx.width,
                ctx.height,
                [0, top, ctx.width, bottom],
                top,
                batch,
                &SourceOver,
                |_, _| 1.,
                GenericOpts::BACKDROP,
                Some(depth),
            );
        }
        #[cfg(feature = "soft")]
        Job::World { batch, matrix } => {
            draw_world_batch::<P>(
                pixels, ctx.width, ctx.height, top, bottom, depth, batch, matrix,
            );
        }
        #[cfg(all(feature = "soft", feature = "mesh3d"))]
        Job::Indexed {
            mesh,
            instances,
            base,
        } => {
            draw_indexed::<P>(
                pixels, ctx.width, ctx.height, top, bottom, depth, mesh, instances, base,
            );
        }
    }
}

/// Whether the format state carries the soft rasterizer
/// state composition layers read.
fn has_soft<P: Pixel>(state: &P::State) -> bool {
    #[cfg(feature = "soft")]
    {
        state.soft().is_some()
    }
    #[cfg(not(feature = "soft"))]
    {
        let _ = state;
        false
    }
}

/// Every chunk handle in the batch must resolve in the
/// state texture store, before the composition clear.
#[cfg(all(feature = "soft", feature = "textures"))]
fn validate_textures<P: Pixel>(state: &P::State, batch: &crate::TexturedBatch) -> DrawResult {
    let soft = state.soft().ok_or(Error::UnsupportedLayer)?;
    for chunk in &batch.chunks {
        crate::soft::resolve_texture(&soft.textures, soft.texture_session, chunk.texture)?;
    }
    Ok(())
}

/// Draw one composition through the generic scan. See the
/// module docs for the validation and dispatch contract.
pub(super) fn draw_composition_generic<P: Pixel, const N: usize>(
    pixels: &mut [P],
    width: u32,
    height: u32,
    scene: &Composition<'_, N>,
    state: &mut P::State,
) -> DrawResult {
    // Size the depth buffer before validation, as the byte
    // wrappers do, so an allocation failure reports ahead
    // of a validation error on both targets.
    #[cfg(feature = "soft")]
    if composition_needs_depth(scene)
        && let Some(soft) = state.soft_mut()
    {
        crate::soft::ensure_depth_buffer(&mut soft.depth, width, height)?;
    }
    let depth_needed = validate::<P, N>(scene, state)?;
    // Clear, with the depth fill riding the same dispatch
    // when the pool takes it.
    let cleared = depth_needed
        && POOL
        && height >= 64
        && u64::from(width) * u64::from(height) >= 1 << 18
        && dispatch_clear_depth::<P>(pixels, width, height, scene.clear, state);
    if !cleared {
        if !dispatch_clear::<P>(pixels, width, height, scene.clear, state) {
            pixels.fill(P::from_straight(scene.clear));
        }
        #[cfg(feature = "soft")]
        if depth_needed && let Some(soft) = state.soft_mut() {
            soft.depth.fill(1.);
        }
    }
    for layer in &scene.layers {
        draw_layer::<P, N>(pixels, width, height, scene, layer, depth_needed, state);
    }
    Ok(())
}

/// Clear pixels and depth through the strip pool, splitting
/// pool and depth out of the format state in one borrow.
fn dispatch_clear_depth<P: Pixel>(
    pixels: &mut [P],
    width: u32,
    height: u32,
    color: Color,
    state: &mut P::State,
) -> bool {
    #[cfg(all(feature = "soft", any(feature = "std", feature = "soft-executor")))]
    {
        let Some(soft) = state.soft_mut() else {
            return false;
        };
        let pool = soft.pool.as_ref();
        let depth = &mut soft.depth[..];
        dispatch::<P>(
            pixels,
            width,
            height,
            Some(depth),
            pool,
            Job::Clear {
                color,
                fill_depth: true,
            },
        )
    }
    #[cfg(not(all(feature = "soft", any(feature = "std", feature = "soft-executor"))))]
    {
        let _ = (pixels, width, height, color, state);
        false
    }
}

/// Validate every layer before the clear, mirroring the
/// byte target arm for arm. Returns whether any layer
/// needs the depth buffer.
fn validate<P: Pixel, const N: usize>(
    scene: &Composition<'_, N>,
    state: &P::State,
) -> DrawResult<bool> {
    let soft = has_soft::<P>(state);
    let mut depth_needed = false;
    for layer in &scene.layers {
        // The world scan composites source-over only. Reject
        // a blended world batch here, before the clear,
        // instead of drawing it with the wrong blend. Flat
        // and backdrop batches take the blended scan.
        #[cfg(feature = "blend")]
        match layer {
            Layer::World(batch)
                if !batch.blend_mode().is_source_over() && !batch.vertices().is_empty() =>
            {
                return Err(Error::UnsupportedBlend);
            }
            #[cfg(feature = "mesh3d")]
            Layer::WorldView(batch, _)
                if !batch.blend_mode().is_source_over() && !batch.vertices().is_empty() =>
            {
                return Err(Error::UnsupportedBlend);
            }
            _ => {}
        }
        #[cfg(feature = "mesh3d")]
        if let Some((view, nonempty)) = (*layer).explicit_view()
            && nonempty
        {
            if !soft {
                let _ = view;
                return Err(Error::UnsupportedLayer);
            }
            match layer {
                Layer::WorldView(..) => {
                    view.validate().map_err(|_| Error::InvalidCamera)?;
                    depth_needed = true;
                }
                #[cfg(all(feature = "textures", feature = "mesh3d"))]
                Layer::TexturedWorldView(batch, _) => {
                    view.validate().map_err(|_| Error::InvalidCamera)?;
                    #[cfg(all(feature = "soft", feature = "textures"))]
                    validate_textures::<P>(state, batch)?;
                    #[cfg(not(all(feature = "soft", feature = "textures")))]
                    let _ = batch;
                    depth_needed = true;
                }
                _ => return Err(Error::UnsupportedLayer),
            }
        }
        match layer {
            Layer::Flat(_) | Layer::Backdrop(_) | Layer::Empty => {}
            Layer::World(batch) if batch.vertices().is_empty() => {}
            Layer::World(_) => {
                if !soft {
                    return Err(Error::UnsupportedLayer);
                }
                scene.camera.validate()?;
                depth_needed = true;
            }
            #[cfg(feature = "mesh3d")]
            Layer::WorldView(..) => {}
            #[cfg(feature = "mesh3d")]
            Layer::IndexedWorld(mesh, instances, _)
                if instances.is_empty() || mesh.indices().is_empty() => {}
            #[cfg(feature = "mesh3d")]
            Layer::IndexedWorld(_, instances, view) => {
                if !soft {
                    let _ = view;
                    return Err(Error::UnsupportedLayer);
                }
                match view {
                    Some(view) => {
                        view.validate().map_err(|_| Error::InvalidCamera)?;
                    }
                    None => scene.camera.validate()?,
                }
                for instance in *instances {
                    instance.validate()?;
                }
                depth_needed = true;
            }
            #[cfg(feature = "textures")]
            Layer::TexturedFlat(batch) | Layer::TexturedWorld(batch) => {
                if !batch.vertices().is_empty() {
                    if !soft {
                        return Err(Error::UnsupportedLayer);
                    }
                    if matches!(layer, Layer::TexturedWorld(_)) {
                        scene.camera.validate()?;
                        depth_needed = true;
                    }
                    #[cfg(all(feature = "soft", feature = "textures"))]
                    validate_textures::<P>(state, batch)?;
                }
            }
            #[cfg(all(feature = "textures", feature = "mesh3d"))]
            Layer::TexturedWorldView(..) => {}
        }
    }
    Ok(depth_needed)
}

/// Draw one validated layer. Dispatch failures and absent
/// pools keep the serial scan, whose output the strips
/// reproduce exactly.
fn draw_layer<P: Pixel, const N: usize>(
    pixels: &mut [P],
    width: u32,
    height: u32,
    scene: &Composition<'_, N>,
    layer: &Layer<'_>,
    depth_needed: bool,
    state: &mut P::State,
) {
    #[cfg(not(feature = "soft"))]
    let _ = scene;
    match layer {
        Layer::Empty => {}
        Layer::Flat(batch) => {
            draw_flat_layer::<P>(pixels, width, height, batch, false, false, state)
        }
        // Without a depth layer the cleared buffer is all
        // far plane, which the backdrop passes everywhere:
        // draw it flat with Z ignored.
        Layer::Backdrop(batch) => {
            draw_flat_layer::<P>(pixels, width, height, batch, true, depth_needed, state)
        }
        #[cfg(feature = "soft")]
        Layer::World(batch) => {
            let proj = crate::soft::Projection::Camera(scene.camera);
            draw_world_layer::<P>(pixels, width, height, batch, &proj, state);
        }
        #[cfg(not(feature = "soft"))]
        Layer::World(_) => {}
        #[cfg(all(feature = "soft", feature = "mesh3d"))]
        Layer::WorldView(batch, view) => {
            let proj = crate::soft::Projection::View(**view);
            draw_world_layer::<P>(pixels, width, height, batch, &proj, state);
        }
        #[cfg(all(not(feature = "soft"), feature = "mesh3d"))]
        Layer::WorldView(..) => {}
        #[cfg(all(feature = "soft", feature = "mesh3d"))]
        Layer::IndexedWorld(mesh, instances, view) => {
            let owned;
            let view = match view {
                Some(view) => view,
                None => {
                    owned = scene.camera.view();
                    &owned
                }
            };
            let base = crate::projected_matrix(width, height, view);
            draw_indexed_layer::<P>(pixels, width, height, mesh, instances, base, state);
        }
        #[cfg(all(not(feature = "soft"), feature = "mesh3d"))]
        Layer::IndexedWorld(..) => {}
        #[cfg(all(feature = "soft", feature = "textures"))]
        Layer::TexturedFlat(batch) => {
            draw_textured_flat::<P>(pixels, width, height, batch, state);
        }
        #[cfg(all(not(feature = "soft"), feature = "textures"))]
        Layer::TexturedFlat(_) => {}
        #[cfg(all(feature = "soft", feature = "textures"))]
        Layer::TexturedWorld(batch) => {
            let matrix = crate::perspective_matrix(width, height, scene.camera);
            draw_textured_world::<P>(pixels, width, height, batch, &matrix, state);
        }
        #[cfg(all(not(feature = "soft"), feature = "textures"))]
        Layer::TexturedWorld(_) => {}
        #[cfg(all(feature = "soft", feature = "textures", feature = "mesh3d"))]
        Layer::TexturedWorldView(batch, view) => {
            let matrix = crate::projected_matrix(width, height, view);
            draw_textured_world::<P>(pixels, width, height, batch, &matrix, state);
        }
        #[cfg(all(not(feature = "soft"), feature = "textures", feature = "mesh3d"))]
        Layer::TexturedWorldView(..) => {}
    }
}

/// One flat or backdrop layer. A non-source-over batch
/// stays serial, as on the byte target; the backdrop depth
/// test rides the strip job when dispatched.
fn draw_flat_layer<P: Pixel>(
    pixels: &mut [P],
    width: u32,
    height: u32,
    batch: &Batch,
    ignore_z: bool,
    backdrop_depth: bool,
    state: &mut P::State,
) {
    #[cfg(feature = "blend")]
    if !batch.blend_mode().is_source_over() {
        let mode = batch.blend_mode();
        let opts = if ignore_z {
            GenericOpts::BACKDROP
        } else {
            GenericOpts::PLAIN
        };
        #[cfg(feature = "soft")]
        let depth: Option<&mut [f32]> = if backdrop_depth {
            state.soft_mut().map(|soft| &mut soft.depth[..])
        } else {
            None
        };
        #[cfg(not(feature = "soft"))]
        let depth: Option<&mut [f32]> = None;
        draw_generic(
            pixels,
            width,
            height,
            [0, 0, width, height],
            0,
            batch,
            &Blended(&mode),
            |_, _| 1.,
            opts,
            depth,
        );
        return;
    }
    if backdrop_depth {
        #[cfg(all(feature = "soft", any(feature = "std", feature = "soft-executor")))]
        if height >= 64
            && !batch.vertices().is_empty()
            && crate::soft::backdrop_work_estimate(
                batch,
                width,
                height,
                crate::soft::BACKDROP_DISPATCH_MIN_WORK,
            ) >= crate::soft::BACKDROP_DISPATCH_MIN_WORK
            && let Some(soft) = state.soft_mut()
        {
            // Pool and depth split out of the state in one
            // borrow; the job carries both bases.
            let pool = soft.pool.as_ref();
            let depth = &mut soft.depth[..];
            if dispatch::<P>(
                pixels,
                width,
                height,
                Some(depth),
                pool,
                Job::Backdrop { batch },
            ) {
                return;
            }
        }
        #[cfg(feature = "soft")]
        let depth: Option<&mut [f32]> = state.soft_mut().map(|soft| &mut soft.depth[..]);
        #[cfg(not(feature = "soft"))]
        let depth: Option<&mut [f32]> = None;
        draw_generic(
            pixels,
            width,
            height,
            [0, 0, width, height],
            0,
            batch,
            &SourceOver,
            |_, _| 1.,
            GenericOpts::BACKDROP,
            depth,
        );
        return;
    }
    if dispatch_flat::<P>(pixels, width, height, batch, ignore_z, state) {
        return;
    }
    let opts = if ignore_z {
        GenericOpts::BACKDROP
    } else {
        GenericOpts::FLAT
    };
    draw_generic(
        pixels,
        width,
        height,
        [0, 0, width, height],
        0,
        batch,
        &SourceOver,
        |_, _| 1.,
        opts,
        None,
    );
}

/// One world layer, dispatched when the sampled projected
/// work repays the pool wake, mirroring the byte gate.
#[cfg(feature = "soft")]
fn draw_world_layer<P: Pixel>(
    pixels: &mut [P],
    width: u32,
    height: u32,
    batch: &Batch,
    proj: &crate::soft::Projection,
    state: &mut P::State,
) {
    let matrix = crate::soft::projection_matrix(proj, width, height);
    #[cfg(any(feature = "std", feature = "soft-executor"))]
    if height >= 64
        && !batch.vertices().is_empty()
        && crate::soft::world_work_estimate(
            batch,
            proj,
            width,
            height,
            crate::soft::WORLD_DISPATCH_MIN_WORK,
        ) >= crate::soft::WORLD_DISPATCH_MIN_WORK
        && let Some(soft) = state.soft_mut()
    {
        let pool = soft.pool.as_ref();
        let depth = &mut soft.depth[..];
        if dispatch::<P>(
            pixels,
            width,
            height,
            Some(depth),
            pool,
            Job::World { batch, matrix },
        ) {
            return;
        }
    }
    let Some(soft) = state.soft_mut() else {
        return;
    };
    draw_world_batch::<P>(
        pixels,
        width,
        height,
        0,
        height,
        &mut soft.depth,
        batch,
        &matrix,
    );
}

/// Project one batch triangle into the raw world form, or
/// `None` when any vertex sits behind the camera or is not
/// finite. Mirrors the byte rasterizer projection.
#[cfg(feature = "soft")]
fn project_raw(
    matrix: &[[f32; 4]; 4],
    tri: &[Vertex; 3],
    width: u32,
    height: u32,
) -> Option<crate::soft::WorldTriRaw> {
    let mut screen = [[0.; 2]; 3];
    let mut inv_w = [0.; 3];
    let mut depth = [0.; 3];
    let mut colors = [[0f32; 4]; 3];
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

#[cfg(feature = "soft")]
#[allow(clippy::too_many_arguments)]
fn draw_world_batch<P: Pixel>(
    pixels: &mut [P],
    width: u32,
    height: u32,
    top: u32,
    bottom: u32,
    depth: &mut [f32],
    batch: &Batch,
    matrix: &[[f32; 4]; 4],
) {
    for tri in batch.vertices().as_chunks::<3>().0 {
        if let Some(raw) = project_raw(matrix, tri, width, height) {
            rasterize_world::<P>(pixels, width, height, top, bottom, depth, raw);
        }
    }
}

#[cfg(all(feature = "soft", feature = "mesh3d"))]
fn draw_indexed_layer<P: Pixel>(
    pixels: &mut [P],
    width: u32,
    height: u32,
    mesh: &crate::Mesh,
    instances: &[crate::Transform3D],
    base: [[f32; 4]; 4],
    state: &mut P::State,
) {
    #[cfg(any(feature = "std", feature = "soft-executor"))]
    {
        let total = instances
            .len()
            .saturating_mul(mesh.indices().as_chunks::<3>().0.len());
        if height >= 64
            && total >= crate::soft::WORLD_DISPATCH_MIN_TRIS
            && let Some(soft) = state.soft_mut()
        {
            let pool = soft.pool.as_ref();
            let depth = &mut soft.depth[..];
            if dispatch::<P>(
                pixels,
                width,
                height,
                Some(depth),
                pool,
                Job::Indexed {
                    mesh,
                    instances,
                    base,
                },
            ) {
                return;
            }
        }
    }
    let Some(soft) = state.soft_mut() else {
        return;
    };
    draw_indexed::<P>(
        pixels,
        width,
        height,
        0,
        height,
        &mut soft.depth,
        mesh,
        instances,
        &base,
    );
}

#[cfg(all(feature = "soft", feature = "mesh3d"))]
#[allow(clippy::too_many_arguments)]
fn draw_indexed<P: Pixel>(
    pixels: &mut [P],
    width: u32,
    height: u32,
    top: u32,
    bottom: u32,
    depth: &mut [f32],
    mesh: &crate::Mesh,
    instances: &[crate::Transform3D],
    base: &[[f32; 4]; 4],
) {
    // Compose projection times instance once per instance,
    // as the byte indexed path does, instead of
    // materializing f32 world positions.
    for instance in instances {
        let composed = crate::multiply_matrix(base, &instance.columns());
        for indices in mesh.indices().as_chunks::<3>().0 {
            let tri = indices.map(|index| mesh.vertices()[index as usize]);
            if let Some(raw) = project_raw(&composed, &tri, width, height) {
                rasterize_world::<P>(pixels, width, height, top, bottom, depth, raw);
            }
        }
    }
}

/// One world triangle through the exact scalar reference:
/// perspective-correct color, affine NDC depth quantized
/// to f32 before the strict LESS test so ties resolve to
/// the first draw, and depth written even at alpha zero.
/// `pixels` and `depth` hold rows `[top, bottom)`.
#[cfg(feature = "soft")]
fn rasterize_world<P: Pixel>(
    pixels: &mut [P],
    width: u32,
    height: u32,
    top: u32,
    bottom: u32,
    depth: &mut [f32],
    raw: crate::soft::WorldTriRaw,
) {
    let (raw, top_left, area) = crate::soft::normalize_world(&raw);
    if area == 0. {
        return;
    }
    let xs = [raw.screen[0][0], raw.screen[1][0], raw.screen[2][0]];
    let ys = [raw.screen[0][1], raw.screen[1][1], raw.screen[2][1]];
    let x_start = clamp_floor_u32(xs.iter().copied().fold(f64::INFINITY, f64::min), width);
    let x_end = clamp_ceil_u32(xs.iter().copied().fold(f64::NEG_INFINITY, f64::max), width);
    let y_start =
        clamp_floor_u32(ys.iter().copied().fold(f64::INFINITY, f64::min), height).max(top);
    let y_end =
        clamp_ceil_u32(ys.iter().copied().fold(f64::NEG_INFINITY, f64::max), height).min(bottom);
    for y in y_start..y_end {
        let row = (y - top) as usize * width as usize;
        for x in x_start..x_end {
            let Some((src, frag_depth)) = crate::soft::eval_world_pixel(
                &raw,
                top_left,
                area,
                f64::from(x) + 0.5,
                f64::from(y) + 0.5,
            ) else {
                continue;
            };
            if !(0. ..=1.).contains(&frag_depth) {
                continue;
            }
            let depth32 = frag_depth as f32;
            let index = row + x as usize;
            if depth32 >= depth[index] {
                continue;
            }
            let straight = P::from_encoded_straight(src.map(|channel| channel as f32));
            blend_fragment(&mut pixels[index], straight, 1., &SourceOver);
            depth[index] = depth32;
        }
    }
}

/// One flat textured vertex in rasterizer units.
#[cfg(all(feature = "soft", feature = "textures"))]
#[derive(Clone, Copy)]
struct TexNode {
    x: f64,
    y: f64,
    z: f64,
    tint: [f64; 4],
    uv: [f64; 2],
}

#[cfg(all(feature = "soft", feature = "textures"))]
fn tex_node(vertex: &crate::TexturedVertex) -> Option<TexNode> {
    if !vertex.position.iter().all(|v| v.is_finite()) || !vertex.uv.iter().all(|v| v.is_finite()) {
        return None;
    }
    Some(TexNode {
        x: f64::from(vertex.position[0]),
        y: f64::from(vertex.position[1]),
        z: f64::from(vertex.position[2]),
        tint: crate::color01(vertex.color),
        uv: [f64::from(vertex.uv[0]), f64::from(vertex.uv[1])],
    })
}

#[cfg(all(feature = "soft", feature = "textures"))]
fn lerp_tex_node(a: TexNode, b: TexNode, t: f64) -> TexNode {
    TexNode {
        x: a.x + (b.x - a.x) * t,
        y: a.y + (b.y - a.y) * t,
        z: a.z + (b.z - a.z) * t,
        tint: core::array::from_fn(|c| a.tint[c] + (b.tint[c] - a.tint[c]) * t),
        uv: [
            a.uv[0] + (b.uv[0] - a.uv[0]) * t,
            a.uv[1] + (b.uv[1] - a.uv[1]) * t,
        ],
    }
}

/// Clip a textured polygon against one Z plane, keeping
/// the side the flat scalar path keeps.
#[cfg(all(feature = "soft", feature = "textures"))]
fn clip_tex_z(input: &[TexNode], plane: f64, above: bool, out: &mut [TexNode; 8]) -> usize {
    let distance = |node: &TexNode| {
        if above {
            node.z - plane
        } else {
            plane - node.z
        }
    };
    let mut count = 0;
    for i in 0..input.len() {
        let current = input[i];
        let previous = input[(i + input.len() - 1) % input.len()];
        let (dc, dp) = (distance(&current), distance(&previous));
        if dc >= 0. {
            if dp < 0. {
                out[count] = lerp_tex_node(previous, current, dp / (dp - dc));
                count += 1;
            }
            out[count] = current;
            count += 1;
        } else if dp >= 0. {
            out[count] = lerp_tex_node(previous, current, dp / (dp - dc));
            count += 1;
        }
    }
    count
}

#[cfg(all(feature = "soft", feature = "textures"))]
fn draw_textured_flat<P: Pixel>(
    pixels: &mut [P],
    width: u32,
    height: u32,
    batch: &crate::TexturedBatch,
    state: &mut P::State,
) {
    let Some(soft) = state.soft() else {
        return;
    };
    for chunk in &batch.chunks {
        let Ok(texture) =
            crate::soft::resolve_texture(&soft.textures, soft.texture_session, chunk.texture)
        else {
            continue;
        };
        let first = chunk.first as usize;
        let last = first + chunk.count as usize;
        let Some(vertices) = batch.vertices().get(first..last) else {
            continue;
        };
        for tri in vertices.as_chunks::<3>().0 {
            draw_textured_flat_triangle::<P>(pixels, width, height, tri, texture);
        }
    }
}

#[cfg(all(feature = "soft", feature = "textures"))]
fn draw_textured_flat_triangle<P: Pixel>(
    pixels: &mut [P],
    width: u32,
    height: u32,
    tri: &[crate::TexturedVertex; 3],
    texture: &crate::soft::SoftTexture,
) {
    let mut nodes = [TexNode {
        x: 0.,
        y: 0.,
        z: 0.,
        tint: [0.; 4],
        uv: [0.; 2],
    }; 3];
    for (node, vertex) in nodes.iter_mut().zip(tri.iter()) {
        let Some(value) = tex_node(vertex) else {
            return;
        };
        *node = value;
    }
    let min_z = nodes.iter().map(|n| n.z).fold(f64::INFINITY, f64::min);
    let max_z = nodes.iter().map(|n| n.z).fold(f64::NEG_INFINITY, f64::max);
    if max_z < -1. || min_z > 1. {
        return;
    }
    if min_z >= -1. && max_z <= 1. {
        rasterize_textured_flat::<P>(pixels, width, height, &nodes, texture);
        return;
    }
    let mut first = [
        nodes[0], nodes[1], nodes[2], nodes[0], nodes[0], nodes[0], nodes[0], nodes[0],
    ];
    let mut second = first;
    if min_z < -1. && max_z > 1. {
        let kept = clip_tex_z(&first[..3], -1., true, &mut second);
        let count = clip_tex_z(&second[..kept], 1., false, &mut first);
        rasterize_textured_polygon::<P>(pixels, width, height, &first[..count], texture);
    } else if min_z < -1. {
        let kept = clip_tex_z(&first[..3], -1., true, &mut second);
        rasterize_textured_polygon::<P>(pixels, width, height, &second[..kept], texture);
    } else {
        let kept = clip_tex_z(&first[..3], 1., false, &mut second);
        rasterize_textured_polygon::<P>(pixels, width, height, &second[..kept], texture);
    }
}

#[cfg(all(feature = "soft", feature = "textures"))]
fn rasterize_textured_polygon<P: Pixel>(
    pixels: &mut [P],
    width: u32,
    height: u32,
    polygon: &[TexNode],
    texture: &crate::soft::SoftTexture,
) {
    for i in 1..polygon.len().saturating_sub(1) {
        rasterize_textured_flat::<P>(
            pixels,
            width,
            height,
            &[polygon[0], polygon[i], polygon[i + 1]],
            texture,
        );
    }
}

/// Flat textured scan: affine UV and tint, linear filtering
/// with clamp to edge over straight texels, tint multiplied
/// per fragment, composited in the working space.
#[cfg(all(feature = "soft", feature = "textures"))]
fn rasterize_textured_flat<P: Pixel>(
    pixels: &mut [P],
    width: u32,
    height: u32,
    tri: &[TexNode; 3],
    texture: &crate::soft::SoftTexture,
) {
    let signed = edge_xy(tri[0].x, tri[0].y, tri[1].x, tri[1].y, tri[2].x, tri[2].y);
    if signed == 0. {
        return;
    }
    let nodes = if signed < 0. {
        [tri[0], tri[2], tri[1]]
    } else {
        *tri
    };
    let area = signed.abs();
    let inv_area = 1. / area;
    let xs = [nodes[0].x, nodes[1].x, nodes[2].x];
    let ys = [nodes[0].y, nodes[1].y, nodes[2].y];
    let top_left = [
        top_left_xy(xs[1], ys[1], xs[2], ys[2]),
        top_left_xy(xs[2], ys[2], xs[0], ys[0]),
        top_left_xy(xs[0], ys[0], xs[1], ys[1]),
    ];
    let x_start = clamp_floor_u32(xs.iter().copied().fold(f64::INFINITY, f64::min), width);
    let x_end = clamp_ceil_u32(xs.iter().copied().fold(f64::NEG_INFINITY, f64::max), width);
    let y_start = clamp_floor_u32(ys.iter().copied().fold(f64::INFINITY, f64::min), height);
    let y_end = clamp_ceil_u32(ys.iter().copied().fold(f64::NEG_INFINITY, f64::max), height);
    for y in y_start..y_end {
        for x in x_start..x_end {
            let w = crate::offscreen::weights_at(xs, ys, f64::from(x) + 0.5, f64::from(y) + 0.5);
            if !(0..3).all(|i| w[i] > 0. || (w[i] == 0. && top_left[i])) {
                continue;
            }
            let mut uv = [0.; 2];
            let mut tint = [0.; 4];
            for i in 0..3 {
                let lambda = w[i] * inv_area;
                uv[0] += lambda * nodes[i].uv[0];
                uv[1] += lambda * nodes[i].uv[1];
                for c in 0..4 {
                    tint[c] += lambda * nodes[i].tint[c];
                }
            }
            let texel = texture.sample(uv[0], uv[1]);
            let src = core::array::from_fn(|c| (texel[c] * tint[c]) as f32);
            let straight = P::from_encoded_straight(src);
            let index = y as usize * width as usize + x as usize;
            blend_fragment(&mut pixels[index], straight, 1., &SourceOver);
        }
    }
}

#[cfg(all(feature = "soft", feature = "textures"))]
fn draw_textured_world<P: Pixel>(
    pixels: &mut [P],
    width: u32,
    height: u32,
    batch: &crate::TexturedBatch,
    matrix: &[[f32; 4]; 4],
    state: &mut P::State,
) {
    let Some(soft) = state.soft_mut() else {
        return;
    };
    // Split the state fields the scan reads together: the
    // texture store immutably, the depth buffer mutably.
    let textures = &soft.textures;
    let session = soft.texture_session;
    let depth = &mut soft.depth;
    for chunk in &batch.chunks {
        let Ok(texture) = crate::soft::resolve_texture(textures, session, chunk.texture) else {
            continue;
        };
        let first = chunk.first as usize;
        let last = first + chunk.count as usize;
        let Some(vertices) = batch.vertices().get(first..last) else {
            continue;
        };
        for tri in vertices.as_chunks::<3>().0 {
            draw_textured_world_triangle::<P>(pixels, width, height, depth, tri, texture, matrix);
        }
    }
}

/// World textured scan: perspective-correct UV and tint
/// through inverse w, affine NDC depth with the strict
/// LESS test, sampling and compositing as the flat scan.
#[cfg(all(feature = "soft", feature = "textures"))]
fn draw_textured_world_triangle<P: Pixel>(
    pixels: &mut [P],
    width: u32,
    height: u32,
    depth: &mut [f32],
    tri: &[crate::TexturedVertex; 3],
    texture: &crate::soft::SoftTexture,
    matrix: &[[f32; 4]; 4],
) {
    let mut screen = [[0.; 2]; 3];
    let mut inv_w = [0.; 3];
    let mut depths = [0.; 3];
    let mut uv = [[0.; 2]; 3];
    let mut tint = [[0.; 4]; 3];
    for i in 0..3 {
        if !tri[i].uv.iter().all(|v| v.is_finite()) {
            return;
        }
        let Some(projected) =
            crate::soft::project_with_matrix(matrix, width, height, tri[i].position)
        else {
            return;
        };
        screen[i] = projected.screen;
        inv_w[i] = projected.inv_w;
        depths[i] = projected.depth;
        uv[i] = [f64::from(tri[i].uv[0]), f64::from(tri[i].uv[1])];
        tint[i] = crate::color01(tri[i].color);
    }
    let signed = edge_xy(
        screen[0][0],
        screen[0][1],
        screen[1][0],
        screen[1][1],
        screen[2][0],
        screen[2][1],
    );
    if signed == 0. {
        return;
    }
    let order = if signed < 0. { [0, 2, 1] } else { [0, 1, 2] };
    let reorder = |values: &[[f64; 2]; 3]| [values[order[0]], values[order[1]], values[order[2]]];
    let screen = reorder(&screen);
    let uv = reorder(&uv);
    let inv_w = [inv_w[order[0]], inv_w[order[1]], inv_w[order[2]]];
    let depths = [depths[order[0]], depths[order[1]], depths[order[2]]];
    let tint = [tint[order[0]], tint[order[1]], tint[order[2]]];
    let area = signed.abs();
    let inv_area = 1. / area;
    let xs = [screen[0][0], screen[1][0], screen[2][0]];
    let ys = [screen[0][1], screen[1][1], screen[2][1]];
    let top_left = [
        top_left_xy(xs[1], ys[1], xs[2], ys[2]),
        top_left_xy(xs[2], ys[2], xs[0], ys[0]),
        top_left_xy(xs[0], ys[0], xs[1], ys[1]),
    ];
    let x_start = clamp_floor_u32(xs.iter().copied().fold(f64::INFINITY, f64::min), width);
    let x_end = clamp_ceil_u32(xs.iter().copied().fold(f64::NEG_INFINITY, f64::max), width);
    let y_start = clamp_floor_u32(ys.iter().copied().fold(f64::INFINITY, f64::min), height);
    let y_end = clamp_ceil_u32(ys.iter().copied().fold(f64::NEG_INFINITY, f64::max), height);
    for y in y_start..y_end {
        for x in x_start..x_end {
            let w = crate::offscreen::weights_at(xs, ys, f64::from(x) + 0.5, f64::from(y) + 0.5);
            if !(0..3).all(|i| w[i] > 0. || (w[i] == 0. && top_left[i])) {
                continue;
            }
            let mut iw = 0.;
            let mut uvw = [0.; 2];
            let mut tintw = [0.; 4];
            let mut zw = 0.;
            for i in 0..3 {
                let lambda = w[i] * inv_area;
                iw += lambda * inv_w[i];
                uvw[0] += lambda * uv[i][0] * inv_w[i];
                uvw[1] += lambda * uv[i][1] * inv_w[i];
                for c in 0..4 {
                    tintw[c] += lambda * tint[i][c] * inv_w[i];
                }
                zw += lambda * depths[i];
            }
            if !(iw.is_finite() && iw > 0.) || !(0. ..=1.).contains(&zw) {
                continue;
            }
            let depth32 = zw as f32;
            let index = y as usize * width as usize + x as usize;
            if depth32 >= depth[index] {
                continue;
            }
            let sample = texture.sample(uvw[0] / iw, uvw[1] / iw);
            let src = core::array::from_fn(|c| (sample[c] * (tintw[c] / iw)) as f32);
            let straight = P::from_encoded_straight(src);
            blend_fragment(&mut pixels[index], straight, 1., &SourceOver);
            depth[index] = depth32;
        }
    }
}
