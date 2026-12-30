#[cfg(all(test, feature = "window", not(target_os = "macos")))]
use super::device::destroy_if_present;
#[cfg(feature = "textures")]
use super::texture::TextureStore;
use super::{
    device::{Context, Result, check, create},
    ffi as vk,
    memory::{self, Buffer},
    pipeline::{self, ClearPlan, Matrix, Pipelines},
};
#[cfg(feature = "textures")]
use crate::TexturedVertex;
#[cfg(all(test, feature = "window", not(target_os = "macos")))]
use crate::platform::checks::profile::Phase;
use crate::{Batch, Color, Composition, Error, Layer, Vertex};
#[cfg(any(feature = "textures", feature = "mesh3d"))]
use std::num::NonZeroU64;
use std::{mem::MaybeUninit, num::NonZeroUsize, ptr::null};

/// Which matrix and depth state a plain layer records with. Part
/// of the draw key because switching a slot between spaces changes
/// the pipeline and push constants without changing any count.
#[derive(PartialEq, Clone, Copy)]
enum Space {
    Flat,
    Backdrop,
    World,
}

#[derive(PartialEq, Clone, Copy)]
struct DrawKey<const N: usize> {
    counts: [u32; N],
    #[cfg(feature = "mesh3d")]
    instance_counts: [u32; N],
    space: [Space; N],
    // The layer draws only alpha-255 vertices, so its recording
    // binds the blend-disabled variant of its space's pipeline.
    // Part of the key because an in-place alpha edit changes the
    // pipeline without changing any count.
    opaque: [bool; N],
    // The layer's blend mode. Part of the key because switching a
    // retained batch's mode changes the pipeline without changing
    // any count or vertex.
    #[cfg(feature = "blend-gpu")]
    blend: [crate::BlendMode; N],
    // Which attachments the recording's render pass clears. Part of
    // the key because the same draws can stop needing a clear when
    // geometry edits change what the layers prove about coverage.
    clear_plan: ClearPlan,
    #[cfg(feature = "textures")]
    tex_counts: [u32; N],
    #[cfg(feature = "textures")]
    tex_chunks: [(u64, u64); N],
    clear: Color,
    camera: [u32; 2],
}

#[cfg(feature = "textures")]
#[derive(Clone, Copy)]
struct TexSlot {
    batch_id: NonZeroU64,
    revision: u64,
    offset: u32,
    len: u32,
}

#[derive(Default)]
pub(crate) struct RetainedUpload {
    version: u32,
    floor: u32,
    edits: [std::ops::Range<u32>; 3],
}

impl RetainedUpload {
    pub(crate) fn reset(&mut self, fresh: bool) {
        // A rewind can keep the key alive for handles in the unchanged prefix.
        let version = if fresh {
            0
        } else {
            self.version.saturating_add(1)
        };
        *self = Self {
            version,
            floor: version,
            edits: [0..0, 0..0, 0..0],
        };
    }

    #[inline]
    pub(crate) fn mark(&mut self, range: std::ops::Range<usize>) {
        if range.is_empty() {
            return;
        }
        self.version = self.version.saturating_add(1);
        let next = range.start as u32..range.end as u32;
        if self.edits[0] != next {
            self.shift(next);
        }
    }

    pub(crate) fn version_now(&self) -> u32 {
        self.version
    }

    #[cfg(test)]
    pub(crate) fn floor(&self) -> u32 {
        self.floor
    }

    #[cfg(test)]
    pub(crate) fn edits(&self) -> [std::ops::Range<u32>; 3] {
        self.edits.clone()
    }

    #[cold]
    fn shift(&mut self, next: std::ops::Range<u32>) {
        // The rotation below discards edits[2]. It only needs the
        // collapse-or-evict handling when that range is lost, that
        // is, when no retained slot or the incoming range repeats it.
        let lost = !self.edits[2].is_empty()
            && self.edits[2] != next
            && self.edits[2] != self.edits[0]
            && self.edits[2] != self.edits[1];
        if lost {
            // Collapsing keeps the floor because the union covers every
            // range a slot at or above the floor can have missed. The cap
            // bounds repeated collapses, since a collapsed range counts
            // toward the sum of parts at the next eviction.
            let mut start = next.start;
            let mut end = next.end;
            let mut parts = (next.end - next.start) as u64;
            for range in &self.edits {
                if !range.is_empty() {
                    start = start.min(range.start);
                    end = end.max(range.end);
                    parts += (range.end - range.start) as u64;
                }
            }
            let union = (end - start) as u64;
            if union <= 16_384 && union <= parts.saturating_mul(4) {
                self.edits = [start..end, 0..0, 0..0];
                return;
            }
            // A slot older than the discarded history must receive the full batch.
            self.floor = self.version - 3;
        }
        let prev1 = std::mem::replace(&mut self.edits[1], 0..0);
        let prev0 = std::mem::replace(&mut self.edits[0], next);
        self.edits[1] = prev0;
        self.edits[2] = prev1;
    }
}

#[cfg(feature = "mesh3d")]
#[derive(Clone, Copy, PartialEq)]
struct MeshSlot {
    id: NonZeroU64,
    vertex_offset: u32,
    index_offset: u32,
}

#[cfg(feature = "mesh3d")]
const MIN_INSTANCES: usize = 256;

#[cfg(feature = "mesh3d")]
fn instance_run<'a>(layer: &crate::Layer<'a>) -> Option<&'a [crate::Transform3D]> {
    match layer {
        crate::Layer::IndexedWorld(mesh, instances, _)
            if instances.len() >= MIN_INSTANCES && !mesh.indices().is_empty() =>
        {
            Some(instances)
        }
        _ => None,
    }
}

#[cfg(feature = "mesh3d")]
fn drawing_mesh<'a>(layer: &crate::Layer<'a>) -> Option<&'a crate::Mesh> {
    match layer {
        crate::Layer::IndexedWorld(mesh, instances, _)
            if !instances.is_empty() && !mesh.indices().is_empty() =>
        {
            Some(mesh)
        }
        _ => None,
    }
}

/// Whether the layer's draw is proven opaque. Textured draws stay
/// unproven because texel alpha is unknown. A mixed batch falls
/// back to the blending pipeline as a whole, preserving draw order
/// and depth. For a retained batch the verdict is cached against
/// its retain stamp (unique key, journal version, length): every
/// content change to a retained batch journals a version bump, and
/// appending past the retained length drops the stamp, so a cached
/// verdict can never outlive the contents it describes. Anything
/// without a stamp rescans, one byte per vertex.
fn layer_opaque(layer: &Layer<'_>, cache: &mut Option<(NonZeroUsize, u32, u32, bool)>) -> bool {
    let batch = (*layer).batch();
    if let Some(batch) = batch {
        // A blended batch blends even at alpha one, where the
        // blend-disabled variant would write the source unchanged
        // and skip the mode. It is never proven opaque, which
        // also keeps the clear-skip proofs from treating its
        // coverage as source-over paint.
        #[cfg(feature = "blend-gpu")]
        if !batch.blend_mode().is_source_over() {
            *cache = None;
            return false;
        }
        if batch.vertices().is_empty() {
            *cache = None;
            return false;
        }
        if let Some((key, version, len)) = batch.retain_stamp() {
            if let Some((k, v, l, verdict)) = *cache
                && (k, v, l) == (key, version, len)
            {
                return verdict;
            }
            let verdict = crate::vertices_opaque(batch.vertices());
            *cache = Some((key, version, len, verdict));
            return verdict;
        }
        *cache = None;
        return crate::vertices_opaque(batch.vertices());
    }
    match layer {
        #[cfg(feature = "mesh3d")]
        Layer::IndexedWorld(mesh, instances, _) => {
            !instances.is_empty() && !mesh.indices().is_empty() && mesh.opaque
        }
        _ => false,
    }
}

/// Flat and textured-flat pipelines never test or write depth, so a
/// composition whose drawing layers are all in flat space leaves the
/// depth attachment unread and its clear is pure waste.
fn needs_depth<const N: usize>(space: &[Space; N], draws: &[bool; N]) -> bool {
    (0..N).any(|i| draws[i] && space[i] != Space::Flat)
}

/// One stored quad as an axis-aligned band. Only the two orders
/// `Batch::quad` can emit for a rectangle qualify: exact corner
/// positions, zero Z, and full alpha everywhere, so the band paints
/// every pixel it spans with no blending ambiguity.
fn rect_band(vertices: &[Vertex]) -> Option<(f32, f32, f32, f32)> {
    if vertices.len() != 6
        || vertices.iter().any(|v| {
            !v.position.iter().all(|c| c.is_finite()) || v.position[2] != 0. || v.color[3] != 255
        })
    {
        return None;
    }
    let corner = |i: usize| (vertices[i].position[0], vertices[i].position[1]);
    let (x0, y0) = corner(0);
    let (x1, _) = corner(1);
    let (_, y1) = corner(2);
    if !(x1 > x0 && y1 > y0) {
        return None;
    }
    let first_diagonal = [(x0, y0), (x1, y0), (x1, y1), (x0, y0), (x1, y1), (x0, y1)];
    let second_diagonal = [(x0, y0), (x1, y0), (x0, y1), (x1, y0), (x1, y1), (x0, y1)];
    if (0..6).all(|i| corner(i) == first_diagonal[i])
        || (0..6).all(|i| corner(i) == second_diagonal[i])
    {
        Some((x0, x1, y0, y1))
    } else {
        None
    }
}

/// Whether the leading quads of a batch provably paint the whole
/// framebuffer. Bands must span the full width and chain without a
/// gap from the top edge to the bottom edge. The scan is capped so
/// a batch that never proves coverage costs a bounded check.
fn prefix_covers(vertices: &[Vertex], extent: vk::Extent2D) -> bool {
    let (width, height) = (extent.width as f32, extent.height as f32);
    let mut reach = 0.0f32;
    let mut started = false;
    for group in vertices.chunks(6).take(64) {
        let Some((x0, x1, y0, y1)) = rect_band(group) else {
            break;
        };
        if x0 > 0. || x1 < width || (started && y0 > reach) || (!started && y0 > 0.) {
            break;
        }
        started = true;
        reach = reach.max(y1);
        if reach >= height {
            return true;
        }
    }
    false
}

/// Whether the first drawing layer is a proven-opaque flat batch
/// whose prefix paints the whole framebuffer, making the color
/// clear invisible. Anything before it draws nothing by construction.
fn first_flat_covers<const N: usize>(
    scene: &Composition<'_, N>,
    opaque: &[bool; N],
    draws: &[bool; N],
    extent: vk::Extent2D,
) -> bool {
    let Some(i) = (0..N).find(|&i| draws[i]) else {
        return false;
    };
    if !opaque[i] {
        return false;
    }
    match scene.layers[i] {
        Layer::Flat(batch) => prefix_covers(batch.vertices(), extent),
        _ => false,
    }
}

/// Whether an opaque backdrop whose prefix paints the whole
/// framebuffer makes the color clear invisible. Every drawing layer
/// before it must also be proven opaque, so each of its fragments
/// either writes the source color unchanged or fails a depth test
/// against a fragment that did: a pixel no earlier draw touched
/// still holds the cleared far depth, where the backdrop passes,
/// and a pixel an earlier draw touched already holds its color.
/// Textured draws never qualify because texel alpha is unknown, and
/// the depth clear stays in every plan this returns true for.
fn backdrop_covers<const N: usize>(
    scene: &Composition<'_, N>,
    opaque: &[bool; N],
    draws: &[bool; N],
    extent: vk::Extent2D,
) -> bool {
    for i in 0..N {
        if !draws[i] {
            continue;
        }
        if let Layer::Backdrop(batch) = scene.layers[i] {
            if !opaque[i] {
                return false;
            }
            if prefix_covers(batch.vertices(), extent) {
                return true;
            }
            continue;
        }
        if !opaque[i] {
            return false;
        }
    }
    false
}

#[derive(Default)]
struct Upload {
    id: Option<NonZeroUsize>,
    offset: u32,
    version: u32,
}

/// Which pipeline and matrix the recording currently holds bound.
/// Plain layers select between the flat, backdrop and world matrices. Custom
/// layers push a different matrix on every draw, so consecutive
/// draws on the same pipeline only push constants, never rebind.
#[derive(Clone, Copy, PartialEq)]
enum Cached {
    Plain(vk::Pipeline, Space),
    #[cfg(feature = "mesh3d")]
    Custom(vk::Pipeline),
    #[cfg(feature = "mesh3d")]
    Instanced(vk::Pipeline),
}

struct Binder {
    cmd: vk::CommandBuffer,
    flat: Matrix,
    backdrop: Matrix,
    world: Matrix,
    buffer: vk::Buffer,
    #[cfg(feature = "mesh3d")]
    instance_buffer: vk::Buffer,
    #[cfg(feature = "mesh3d")]
    bound_index: vk::Buffer,
    bound: Option<Cached>,
}

impl Binder {
    fn new(cmd: vk::CommandBuffer, flat: Matrix, backdrop: Matrix, world: Matrix) -> Self {
        Self {
            cmd,
            flat,
            backdrop,
            world,
            buffer: Default::default(),
            #[cfg(feature = "mesh3d")]
            instance_buffer: Default::default(),
            #[cfg(feature = "mesh3d")]
            bound_index: Default::default(),
            bound: None,
        }
    }

    fn bind_buffer(&mut self, buffer: vk::Buffer) {
        if self.buffer != buffer {
            // SAFETY: Recording into `cmd` inside the render pass.
            unsafe {
                vk::cmd_bind_vertex_buffers(self.cmd, 0, 1, &buffer, &0);
            }
            #[cfg(all(test, feature = "window", not(target_os = "macos")))]
            crate::platform::checks::bind_vertex();
            self.buffer = buffer;
        }
    }

    fn push(&self, layout: vk::PipelineLayout, matrix: &Matrix) {
        // SAFETY: Recording into `cmd` inside the render pass. The
        // layout and matrix outlive this call.
        unsafe {
            vk::cmd_push_constants(
                self.cmd,
                layout,
                vk::SHADER_STAGE_VERTEX_BIT,
                0,
                size_of::<Matrix>() as u32,
                std::ptr::from_ref(matrix).cast(),
            );
        }
        #[cfg(all(test, feature = "window", not(target_os = "macos")))]
        crate::platform::checks::push_matrix();
    }

    fn bind_pipeline(&mut self, pipeline: vk::Pipeline) {
        // SAFETY: Recording into `cmd` inside the render pass.
        unsafe {
            vk::cmd_bind_pipeline(self.cmd, vk::PIPELINE_BIND_POINT_GRAPHICS, pipeline);
        }
        #[cfg(all(test, feature = "window", not(target_os = "macos")))]
        crate::platform::checks::bind_pipeline();
    }

    fn plain(
        &mut self,
        pipeline: vk::Pipeline,
        layout: vk::PipelineLayout,
        space: Space,
        buffer: vk::Buffer,
    ) {
        self.bind_buffer(buffer);
        if self.bound == Some(Cached::Plain(pipeline, space)) {
            return;
        }
        self.bind_pipeline(pipeline);
        let matrix = match space {
            Space::Flat => &self.flat,
            Space::Backdrop => &self.backdrop,
            Space::World => &self.world,
        };
        self.push(layout, matrix);
        self.bound = Some(Cached::Plain(pipeline, space));
    }

    #[cfg(feature = "mesh3d")]
    fn custom(
        &mut self,
        pipeline: vk::Pipeline,
        layout: vk::PipelineLayout,
        matrix: &Matrix,
        buffer: vk::Buffer,
    ) {
        self.bind_buffer(buffer);
        if self.bound != Some(Cached::Custom(pipeline)) {
            self.bind_pipeline(pipeline);
            self.bound = Some(Cached::Custom(pipeline));
        }
        self.push(layout, matrix);
    }

    // Dispatch one non-indexed layer through its explicit view when
    // it has one, and through the space matrix otherwise.
    fn bind_layer(
        &mut self,
        pipeline: vk::Pipeline,
        layout: vk::PipelineLayout,
        space: Space,
        buffer: vk::Buffer,
        _layer: &crate::Layer<'_>,
        _size: [i32; 2],
    ) {
        #[cfg(feature = "mesh3d")]
        if let Some((view, _)) = _layer.explicit_view() {
            self.custom(pipeline, layout, &pipeline::projected(_size, view), buffer);
            return;
        }
        self.plain(pipeline, layout, space, buffer);
    }

    #[cfg(feature = "mesh3d")]
    fn instanced(
        &mut self,
        pipeline: vk::Pipeline,
        mesh_buffer: vk::Buffer,
        instance_buffer: vk::Buffer,
    ) {
        if self.buffer != mesh_buffer || self.instance_buffer != instance_buffer {
            let buffers = [mesh_buffer, instance_buffer];
            let offsets = [0u64; 2];
            // SAFETY: Recording into `cmd` inside the render pass. Both
            // buffers outlive the recording and the offsets are zero.
            unsafe {
                vk::cmd_bind_vertex_buffers(self.cmd, 0, 2, buffers.as_ptr(), offsets.as_ptr());
            }
            #[cfg(all(test, feature = "window", not(target_os = "macos")))]
            crate::platform::checks::bind_vertex();
            self.buffer = mesh_buffer;
            self.instance_buffer = instance_buffer;
        }
        if self.bound != Some(Cached::Instanced(pipeline)) {
            self.bind_pipeline(pipeline);
            self.bound = Some(Cached::Instanced(pipeline));
        }
    }

    fn begin_render_pass(&self, begin: &vk::RenderPassBeginInfo) {
        // SAFETY: Recording into `cmd` after begin_command_buffer.
        unsafe {
            vk::cmd_begin_render_pass(self.cmd, begin, vk::SUBPASS_CONTENTS_INLINE);
        }
    }

    fn set_viewport_scissor(&self, extent: vk::Extent2D) {
        let viewport = vk::Viewport {
            width: extent.width as f32,
            height: extent.height as f32,
            max_depth: 1.,
            ..Default::default()
        };
        let scissor = vk::Rect2D {
            extent,
            ..Default::default()
        };
        // SAFETY: Recording into `cmd` inside the render pass.
        unsafe {
            vk::cmd_set_viewport(self.cmd, 0, 1, &viewport);
            vk::cmd_set_scissor(self.cmd, 0, 1, &scissor);
        }
    }

    #[cfg(feature = "textures")]
    fn bind_descriptor_set(&self, layout: vk::PipelineLayout, set: vk::DescriptorSet) {
        // SAFETY: Recording into `cmd` inside the render pass. The set
        // belongs to a live slot in the texture store.
        unsafe {
            vk::cmd_bind_descriptor_sets(
                self.cmd,
                vk::PIPELINE_BIND_POINT_GRAPHICS,
                layout,
                0,
                1,
                &set,
                0,
                null(),
            );
        }
    }

    fn draw(&self, count: u32, first_vertex: u32) {
        // SAFETY: Recording into `cmd` inside the render pass.
        unsafe {
            vk::cmd_draw(self.cmd, count, 1, first_vertex, 0);
        }
    }

    #[cfg(feature = "mesh3d")]
    fn draw_indexed(
        &self,
        index_count: u32,
        instance_count: u32,
        first_index: u32,
        vertex_offset: i32,
        first_instance: u32,
    ) {
        // SAFETY: Recording into `cmd` inside the render pass.
        unsafe {
            vk::cmd_draw_indexed(
                self.cmd,
                index_count,
                instance_count,
                first_index,
                vertex_offset,
                first_instance,
            );
        }
    }

    #[cfg(feature = "mesh3d")]
    fn bind_index_buffer(&mut self, buffer: vk::Buffer) {
        if self.bound_index != buffer {
            // SAFETY: Recording into `cmd` inside the render pass.
            unsafe {
                vk::cmd_bind_index_buffer(self.cmd, buffer, 0, vk::INDEX_TYPE_UINT32);
            }
            self.bound_index = buffer;
        }
    }

    fn end_render_pass(&self) {
        // SAFETY: Recording into `cmd` inside the render pass.
        unsafe {
            vk::cmd_end_render_pass(self.cmd);
        }
    }

    #[cfg(all(test, feature = "window", not(target_os = "macos")))]
    fn reset_queries(&self, pool: vk::QueryPool) {
        if !pool.0.is_null() {
            // SAFETY: Recording into `cmd` before the render pass. The
            // pool is the frame's own query pool when present.
            unsafe {
                vk::cmd_reset_query_pool(self.cmd, pool, 0, 2);
                vk::cmd_write_timestamp(self.cmd, vk::PIPELINE_STAGE_TOP_OF_PIPE_BIT, pool, 0);
            }
        }
    }

    #[cfg(all(test, feature = "window", not(target_os = "macos")))]
    fn end_queries(&self, pool: vk::QueryPool) {
        if !pool.0.is_null() {
            // SAFETY: Recording into `cmd` after the render pass, so
            // the interval covers rendering only.
            unsafe {
                vk::cmd_write_timestamp(self.cmd, vk::PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT, pool, 1);
            }
        }
    }

    #[cfg(all(test, feature = "window", not(target_os = "macos")))]
    fn readback(&self, image: vk::Image, extent: vk::Extent2D, buffer: vk::Buffer) {
        // SAFETY: Recording the copy after the render pass into the
        // frame's readback buffer, as the readback module requires.
        unsafe {
            super::readback::record(self.cmd, image, extent, buffer);
        }
    }
}

impl Upload {
    #[inline(never)]
    fn write(&mut self, dst: &mut [MaybeUninit<Vertex>], offset: usize, batch: &Batch) {
        let vertices = batch.vertices();
        let mut copy = |range: std::ops::Range<usize>| {
            // A journaled suffix can run past a shorter refill. Vertices
            // beyond the retained length are never drawn.
            let range = range.start.min(vertices.len())..range.end.min(vertices.len());
            #[cfg(all(test, feature = "window", not(target_os = "macos")))]
            crate::platform::checks::upload(range.len());
            dst[offset + range.start..offset + range.end].write_copy_of_slice(&vertices[range]);
        };
        let r = &batch.upload;
        let id = if batch.retained() && r.version != u32::MAX {
            batch.key
        } else {
            None
        };
        if id.is_none() || self.id != id || self.offset as usize != offset || self.version < r.floor
        {
            copy(0..vertices.len());
        } else if self.version != r.version {
            let lag = r.version.saturating_sub(self.version);
            let take = if lag == 0 { 1 } else { lag.min(3) as usize };
            let mut spans: [std::ops::Range<u32>; 3] = [0..0, 0..0, 0..0];
            let mut count = 0;
            for range in r.edits[..take].iter().filter(|range| !range.is_empty()) {
                spans[count] = range.clone();
                count += 1;
            }
            // At most three spans, newest first. Insertion sort by
            // start keeps this allocation-free on the upload path.
            for i in 1..count {
                let mut j = i;
                while j > 0 && spans[j].start < spans[j - 1].start {
                    spans.swap(j, j - 1);
                    j -= 1;
                }
            }
            let mut merged = spans[0].clone();
            for span in &spans[1..count] {
                if span.start <= merged.end {
                    merged.end = merged.end.max(span.end);
                } else {
                    copy(merged.start as usize..merged.end as usize);
                    merged = span.clone();
                }
            }
            copy(merged.start as usize..merged.end as usize);
        }
        self.id = id;
        self.offset = offset as u32;
        self.version = r.version;
    }
}

#[derive(Clone, Copy)]
enum BufferKind {
    Vertex,
    #[cfg(feature = "mesh3d")]
    Index,
    #[cfg(feature = "mesh3d")]
    Instances,
}

fn checked_total(counts: &[usize]) -> Result<usize> {
    counts
        .iter()
        .try_fold(0usize, |n, &len| n.checked_add(len))
        .filter(|&n| n <= u32::MAX as usize)
        .ok_or(Error::CapacityOverflow)
}

/// Compute the allocation size for `bytes` with bounded 25% headroom above 64 KiB.
fn buffer_capacity(bytes: usize) -> Result<usize> {
    const THRESHOLD: usize = 64 * 1024;
    const GRAIN: usize = 4096;
    if bytes <= THRESHOLD {
        return bytes
            .checked_next_power_of_two()
            .ok_or(Error::CapacityOverflow);
    }
    let target = bytes
        .checked_add(bytes / 4)
        .ok_or(Error::CapacityOverflow)?;
    let aligned = target
        .checked_add(GRAIN - 1)
        .ok_or(Error::CapacityOverflow)?
        / GRAIN
        * GRAIN;
    Ok(aligned.max(bytes))
}

/// Grow to `buffer_capacity(bytes)`. True on replacement.
#[inline(never)]
fn grow(buffer: &mut Buffer, ctx: &Context, bytes: usize, kind: BufferKind) -> Result<bool> {
    if bytes <= buffer.bytes {
        return Ok(false);
    }
    let capacity = buffer_capacity(bytes)?;
    #[cfg(all(test, feature = "window", not(target_os = "macos")))]
    crate::platform::checks::allocated(capacity);
    let replacement = match kind {
        BufferKind::Vertex => Buffer::new(ctx, capacity, vk::BUFFER_USAGE_VERTEX_BUFFER_BIT)?,
        #[cfg(feature = "mesh3d")]
        BufferKind::Index => Buffer::new(ctx, capacity, vk::BUFFER_USAGE_INDEX_BUFFER_BIT)?,
        #[cfg(feature = "mesh3d")]
        BufferKind::Instances => Buffer::instances(ctx, capacity)?,
    };
    *buffer = replacement;
    Ok(true)
}

/// View `len` elements of a mapped host buffer as uninitialized storage.
///
/// # Safety
/// The caller must guarantee the image fence completed, so no submission
/// reads the buffer, `len` fits the buffer capacity, the mapping is
/// aligned for `T`, and the returned slice does not outlive the buffer.
unsafe fn mapped<T>(buffer: &mut Buffer, len: usize) -> &mut [MaybeUninit<T>] {
    unsafe { std::slice::from_raw_parts_mut(buffer.data.cast::<MaybeUninit<T>>(), len) }
}

pub(super) struct FrameBuffers<const N: usize> {
    upload: Buffer,
    uploaded: [Upload; N],
    // Retained-opacity verdicts keyed by batch retain stamp, one per
    // layer slot. Bounded by the layer count, like the upload slots.
    opacity: [Option<(NonZeroUsize, u32, u32, bool)>; N],
    #[cfg(feature = "mesh3d")]
    mesh_upload: Buffer,
    #[cfg(feature = "mesh3d")]
    mesh_index: Buffer,
    #[cfg(feature = "mesh3d")]
    mesh_slots: [Option<MeshSlot>; N],
    #[cfg(feature = "mesh3d")]
    instance_upload: Buffer,
    #[cfg(feature = "textures")]
    tex_upload: Buffer,
    #[cfg(feature = "textures")]
    tex_uploaded: [Option<TexSlot>; N],
    #[cfg(all(test, feature = "window", not(target_os = "macos")))]
    readback: Buffer,
}

impl<const N: usize> Default for FrameBuffers<N> {
    fn default() -> Self {
        Self {
            upload: Default::default(),
            uploaded: std::array::from_fn(|_| Upload::default()),
            opacity: [None; N],
            #[cfg(feature = "mesh3d")]
            mesh_upload: Default::default(),
            #[cfg(feature = "mesh3d")]
            mesh_index: Default::default(),
            #[cfg(feature = "mesh3d")]
            mesh_slots: [None; N],
            #[cfg(feature = "mesh3d")]
            instance_upload: Default::default(),
            #[cfg(feature = "textures")]
            tex_upload: Default::default(),
            #[cfg(feature = "textures")]
            tex_uploaded: [None; N],
            #[cfg(all(test, feature = "window", not(target_os = "macos")))]
            readback: Default::default(),
        }
    }
}

pub(super) struct Frame<const N: usize> {
    device: vk::Device,
    pub command: vk::CommandBuffer,
    pub acquired: vk::Semaphore,
    pub rendered: vk::Semaphore,
    pub fence: vk::Fence,
    color: vk::ImageView,
    framebuffer: vk::Framebuffer,
    buffers: FrameBuffers<N>,
    recorded: Option<DrawKey<N>>,
    #[cfg(all(test, feature = "window", not(target_os = "macos")))]
    image: vk::Image,
    #[cfg(all(test, feature = "window", not(target_os = "macos")))]
    pub queries: vk::QueryPool,
}

impl<const N: usize> Frame<N> {
    pub fn take_buffers(&mut self) -> FrameBuffers<N> {
        std::mem::take(&mut self.buffers)
    }

    #[cfg(all(test, feature = "window", not(target_os = "macos")))]
    pub(crate) fn readback(&self) -> &Buffer {
        &self.buffers.readback
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new(
        ctx: &Context,
        pool: vk::CommandPool,
        pass: vk::RenderPass,
        extent: vk::Extent2D,
        image: vk::Image,
        format: u32,
        depth: vk::ImageView,
        buffers: FrameBuffers<N>,
    ) -> Result<Self> {
        let device = ctx.device;
        let mut frame = Self {
            device,
            command: Default::default(),
            acquired: Default::default(),
            rendered: Default::default(),
            fence: Default::default(),
            color: Default::default(),
            framebuffer: Default::default(),
            buffers,
            recorded: None,
            #[cfg(all(test, feature = "window", not(target_os = "macos")))]
            image,
            #[cfg(all(test, feature = "window", not(target_os = "macos")))]
            queries: Default::default(),
        };
        frame.color = memory::view(device, image, format, vk::IMAGE_ASPECT_COLOR_BIT)?;
        let views = [frame.color, depth];
        let fb = vk::FramebufferCreateInfo {
            render_pass: pass,
            attachment_count: if depth.0.is_null() { 1 } else { 2 },
            p_attachments: views.as_ptr(),
            width: extent.width,
            height: extent.height,
            layers: 1,
            ..Default::default()
        };
        let alloc = vk::CommandBufferAllocateInfo {
            command_pool: pool,
            level: vk::COMMAND_BUFFER_LEVEL_PRIMARY,
            command_buffer_count: 1,
            ..Default::default()
        };
        let signaled = vk::FenceCreateInfo {
            flags: vk::FENCE_CREATE_SIGNALED_BIT,
            ..Default::default()
        };
        unsafe {
            frame.framebuffer = create(|out| vk::create_framebuffer(device, &fb, null(), out))?;
            frame.command = create(|out| vk::allocate_command_buffers(device, &alloc, out))?;
            frame.fence = create(|out| vk::create_fence(device, &signaled, null(), out))?;
            frame.acquired =
                create(|out| vk::create_semaphore(device, &Default::default(), null(), out))?;
            frame.rendered =
                create(|out| vk::create_semaphore(device, &Default::default(), null(), out))?;
        }
        #[cfg(all(test, feature = "window", not(target_os = "macos")))]
        {
            frame.buffers.readback = Buffer::new(
                ctx,
                extent.width as usize * extent.height as usize * 4,
                vk::BUFFER_USAGE_TRANSFER_DST_BIT,
            )?;
            if crate::platform::checks::measuring()
                && ctx.timestamp_valid_bits > 0
                && ctx.properties.limits.timestamp_period > 0.
            {
                let info = vk::QueryPoolCreateInfo {
                    query_type: vk::QUERY_TYPE_TIMESTAMP,
                    query_count: 2,
                    ..Default::default()
                };
                frame.queries =
                    create(|out| unsafe { vk::create_query_pool(device, &info, null(), out) })?;
            }
        }
        Ok(frame)
    }

    pub fn wait(&self) -> Result<()> {
        unsafe {
            match vk::get_fence_status(self.device, self.fence) {
                vk::NOT_READY => check(vk::wait_for_fences(
                    self.device,
                    1,
                    &self.fence,
                    1,
                    u64::MAX,
                )),
                code => check(code),
            }
        }
    }

    #[cfg(feature = "mesh3d")]
    fn prepare_indexed(
        &mut self,
        ctx: &Context,
        pipes: &mut Pipelines,
        extent: vk::Extent2D,
        scene: &Composition<'_, N>,
    ) -> Result<[u32; N]> {
        let (total_vertices, total_indices) =
            scene
                .layers
                .iter()
                .try_fold((0usize, 0usize), |(v, i), layer| {
                    Ok(match drawing_mesh(layer) {
                        Some(mesh) => (
                            // Vertex offsets feed an i32 command
                            // argument. Index offsets feed a u32.
                            v.checked_add(mesh.vertices().len())
                                .filter(|&n| n <= i32::MAX as usize)
                                .ok_or(Error::CapacityOverflow)?,
                            i.checked_add(mesh.indices().len())
                                .filter(|&n| n <= u32::MAX as usize)
                                .ok_or(Error::CapacityOverflow)?,
                        ),
                        None => (v, i),
                    })
                })?;
        if total_vertices == 0 {
            self.buffers.mesh_slots = [None; N];
        } else {
            let vertex_bytes = total_vertices
                .checked_mul(size_of::<Vertex>())
                .ok_or(Error::CapacityOverflow)?;
            if grow(
                &mut self.buffers.mesh_upload,
                ctx,
                vertex_bytes,
                BufferKind::Vertex,
            )? {
                self.recorded = None;
                self.buffers.mesh_slots = [None; N];
            }
            let index_bytes = total_indices
                .checked_mul(size_of::<u32>())
                .ok_or(Error::CapacityOverflow)?;
            if grow(
                &mut self.buffers.mesh_index,
                ctx,
                index_bytes,
                BufferKind::Index,
            )? {
                self.recorded = None;
                self.buffers.mesh_slots = [None; N];
            }
            // SAFETY: The fence completed in prepare's wait(), and the
            // grow calls above made both capacities cover the totals.
            // Meshes are immutable and keyed by their construction id, so
            // a matching slot still holds the same bytes at the same offset.
            let (vertex_dst, index_dst) = unsafe {
                (
                    mapped(&mut self.buffers.mesh_upload, total_vertices),
                    mapped(&mut self.buffers.mesh_index, total_indices),
                )
            };
            let (mut voff, mut ioff) = (0usize, 0usize);
            for (slot, layer) in self.buffers.mesh_slots.iter_mut().zip(scene.layers.iter()) {
                match drawing_mesh(layer) {
                    Some(mesh) => {
                        // Mesh ids come from mint_id and never read zero. A
                        // zero id here would break that invariant, so it
                        // falls back to copying on every frame.
                        let want = NonZeroU64::new(mesh.id).map(|id| MeshSlot {
                            id,
                            vertex_offset: voff as u32,
                            index_offset: ioff as u32,
                        });
                        if want.is_none() || *slot != want {
                            // Immutable mesh ids also identify the vertex and index counts.
                            self.recorded = None;
                            #[cfg(all(test, feature = "window", not(target_os = "macos")))]
                            crate::platform::checks::upload(mesh.vertices().len());
                            vertex_dst[voff..voff + mesh.vertices().len()]
                                .write_copy_of_slice(mesh.vertices());
                            index_dst[ioff..ioff + mesh.indices().len()]
                                .write_copy_of_slice(mesh.indices());
                            *slot = want;
                        }
                        voff += mesh.vertices().len();
                        ioff += mesh.indices().len();
                    }
                    None => *slot = None,
                }
            }
        }
        let mut instance_counts = [0u32; N];
        let mut total_instances = 0u32;
        for (count, layer) in instance_counts.iter_mut().zip(&scene.layers) {
            if let Some(run) = instance_run(layer) {
                *count = u32::try_from(run.len()).map_err(|_| Error::CapacityOverflow)?;
                total_instances = total_instances
                    .checked_add(*count)
                    .ok_or(Error::CapacityOverflow)?;
            }
        }
        let total_instances = total_instances as usize;
        if total_instances != 0 {
            for layer in scene.layers.iter() {
                if instance_run(layer).is_some() {
                    let opaque = drawing_mesh(layer).is_some_and(|mesh| mesh.opaque);
                    pipes.ensure_instanced(opaque)?;
                }
            }
            let bytes = total_instances
                .checked_mul(size_of::<Matrix>())
                .ok_or(Error::CapacityOverflow)?;
            if grow(
                &mut self.buffers.instance_upload,
                ctx,
                bytes,
                BufferKind::Instances,
            )? {
                self.recorded = None;
            }
            // SAFETY: The fence completed in prepare's wait(), the grow
            // above made the capacity cover `total_instances`, and every
            // element is written with `MaybeUninit::write` before this
            // block ends. Each matrix is the same view-projection times
            // instance product the per-instance draws pushed before.
            let dst = unsafe { mapped(&mut self.buffers.instance_upload, total_instances) };
            let size = [extent.width as i32, extent.height as i32];
            let mut world: Option<Matrix> = None;
            let mut first = 0usize;
            for layer in scene.layers.iter() {
                if let Some(instances) = instance_run(layer) {
                    let view_matrix = match layer {
                        crate::Layer::IndexedWorld(_, _, Some(view)) => {
                            pipeline::projected(size, view)
                        }
                        _ => {
                            *world.get_or_insert_with(|| pipeline::perspective(size, scene.camera))
                        }
                    };
                    for (j, instance) in instances.iter().enumerate() {
                        dst[first + j]
                            .write(crate::multiply_matrix(&view_matrix, &instance.columns()));
                    }
                    first += instances.len();
                }
            }
            debug_assert_eq!(first, total_instances);
        }
        Ok(instance_counts)
    }

    #[inline(always)]
    pub fn prepare(
        &mut self,
        ctx: &Context,
        pipes: &mut Pipelines,
        extent: vk::Extent2D,
        scene: &Composition<'_, N>,
        uses_camera: bool,
        #[cfg(feature = "textures")] textures: &TextureStore,
    ) -> Result<()> {
        #[cfg(all(test, feature = "window", not(target_os = "macos")))]
        crate::platform::checks::profile::profile_begin(Phase::Fence);
        self.wait()?;
        #[cfg(all(test, feature = "window", not(target_os = "macos")))]
        crate::platform::checks::profile::profile_end(Phase::Fence);
        #[cfg(all(test, feature = "window", not(target_os = "macos")))]
        crate::platform::checks::profile::profile_begin(Phase::Prepare);
        let counts = scene
            .layers
            .map(|layer| layer.batch().map_or(0, |b| b.vertices().len()));
        let total = checked_total(&counts)?;
        let bytes = total * size_of::<Vertex>();
        if grow(&mut self.buffers.upload, ctx, bytes, BufferKind::Vertex)? {
            self.recorded = None;
            self.buffers.uploaded = std::array::from_fn(|_| Upload::default());
        }
        if total != 0 {
            // SAFETY: The image fence has completed, the offset-zero
            // mapping is aligned for Vertex, and its capacity covers the
            // complete draw list.
            let dst = unsafe { mapped(&mut self.buffers.upload, total) };
            let mut offset = 0;
            for (slot, layer) in self.buffers.uploaded.iter_mut().zip(scene.layers) {
                if let Some(batch) = layer.batch() {
                    slot.write(dst, offset, batch);
                    offset += batch.vertices().len();
                } else {
                    *slot = Upload::default();
                }
            }
        }
        #[cfg(feature = "mesh3d")]
        let instance_counts = self.prepare_indexed(ctx, pipes, extent, scene)?;
        #[cfg(feature = "textures")]
        let tex_counts = scene
            .layers
            .map(|layer| layer.textured().map_or(0, |b| b.vertices().len()));
        #[cfg(feature = "textures")]
        {
            let total_tex = checked_total(&tex_counts)?;
            let bytes = total_tex * size_of::<TexturedVertex>();
            if grow(&mut self.buffers.tex_upload, ctx, bytes, BufferKind::Vertex)? {
                self.recorded = None;
                self.buffers.tex_uploaded = [None; N];
            }
            if total_tex != 0 {
                // SAFETY: The fence completed in prepare's wait(), and the
                // mapping capacity covers every textured vertex.
                let dst = unsafe { mapped(&mut self.buffers.tex_upload, total_tex) };
                let mut offset = 0usize;
                for (slot, layer) in self.buffers.tex_uploaded.iter_mut().zip(scene.layers) {
                    match layer.textured() {
                        Some(batch) => {
                            let len = batch.vertices().len();
                            // A batch id is minted on first append. A zero
                            // id means an empty batch, which holds no slot.
                            let batch_id = NonZeroU64::new(batch.id);
                            let held = match (*slot, batch_id) {
                                (Some(held), Some(id))
                                    if held.batch_id == id
                                        && held.offset as usize == offset
                                        && held.len as usize == len =>
                                {
                                    Some(held)
                                }
                                _ => None,
                            };
                            let fresh = held.is_some_and(|held| {
                                held.revision == batch.revision && batch.revision != u64::MAX
                            });
                            if !fresh {
                                // A same-shape slot at an older revision
                                // copies only the journaled dirty ranges;
                                // anything else copies the whole batch.
                                let plan = if batch.revision != u64::MAX {
                                    held.and_then(|held| batch.upload_plan(held.revision))
                                } else {
                                    None
                                };
                                match plan {
                                    Some(ranges) => {
                                        for (start, end) in ranges {
                                            if start < end {
                                                let range =
                                                    offset + start as usize..offset + end as usize;
                                                dst[range.clone()].write_copy_of_slice(
                                                    &batch.vertices()[start as usize..end as usize],
                                                );
                                            }
                                        }
                                    }
                                    None => {
                                        dst[offset..offset + len]
                                            .write_copy_of_slice(batch.vertices());
                                    }
                                }
                                *slot = batch_id.map(|batch_id| TexSlot {
                                    batch_id,
                                    revision: batch.revision,
                                    offset: offset as u32,
                                    len: len as u32,
                                });
                            }
                            offset += len;
                        }
                        None => *slot = None,
                    }
                }
            }
        }
        let space = scene.layers.map(|l| match l {
            Layer::Backdrop(_) => Space::Backdrop,
            Layer::World(_) => Space::World,
            #[cfg(feature = "mesh3d")]
            Layer::IndexedWorld(..) => Space::World,
            #[cfg(feature = "textures")]
            Layer::TexturedWorld(_) => Space::World,
            #[cfg(feature = "mesh3d")]
            _ if l.explicit_view().is_some() => Space::World,
            _ => Space::Flat,
        });
        let mut draws = [false; N];
        for i in 0..N {
            draws[i] = counts[i] > 0;
            #[cfg(feature = "textures")]
            {
                draws[i] |= tex_counts[i] > 0;
            }
            #[cfg(feature = "mesh3d")]
            {
                draws[i] |= drawing_mesh(&scene.layers[i]).is_some();
            }
        }
        let opaque =
            std::array::from_fn(|i| layer_opaque(&scene.layers[i], &mut self.buffers.opacity[i]));
        #[cfg(feature = "blend-gpu")]
        let blend = scene.layers.map(|layer| {
            layer
                .batch()
                .map_or(crate::BlendMode::SourceOver, |b| b.blend_mode())
        });
        let clear_plan = ClearPlan::new(
            !(first_flat_covers(scene, &opaque, &draws, extent)
                || backdrop_covers(scene, &opaque, &draws, extent)),
            needs_depth(&space, &draws),
        );
        let key = DrawKey {
            counts: counts.map(|n| n as u32),
            #[cfg(feature = "mesh3d")]
            instance_counts,
            space,
            opaque,
            #[cfg(feature = "blend-gpu")]
            blend,
            clear_plan,
            clear: scene.clear,
            camera: if uses_camera {
                [
                    scene.camera.distance.to_bits(),
                    scene.camera.pitch_degrees.to_bits(),
                ]
            } else {
                [0; 2]
            },
            #[cfg(feature = "textures")]
            tex_counts: tex_counts.map(|n| n as u32),
            #[cfg(feature = "textures")]
            tex_chunks: scene.layers.map(|layer| {
                layer
                    .textured()
                    .map_or((0, 0), |batch| (batch.id, batch.chunk_epoch))
            }),
        };
        // An opaque instanced run binds its own variant, ensured in
        // prepare_indexed. Every other opaque draw binds the
        // blend-disabled variant of its own space.
        #[cfg(feature = "mesh3d")]
        let plain_opaque = |i: usize| key.opaque[i] && instance_counts[i] == 0;
        #[cfg(not(feature = "mesh3d"))]
        let plain_opaque = |i: usize| key.opaque[i];
        if (0..N).any(|i| plain_opaque(i) && key.space[i] == Space::Flat) {
            pipes.ensure_flat_opaque()?;
        }
        if (0..N).any(|i| plain_opaque(i) && key.space[i] == Space::Backdrop) {
            pipes.ensure_backdrop_opaque()?;
        }
        if (0..N).any(|i| plain_opaque(i) && key.space[i] == Space::World) {
            pipes.ensure_world_opaque()?;
        }
        if key
            .space
            .iter()
            .zip(&key.counts)
            .any(|(&space, &count)| space == Space::Backdrop && count != 0)
        {
            pipes.ensure_backdrop()?;
        }
        // Blended variants build on first use, like the opaque
        // ones. Validation already rejected a blended batch when
        // the device cannot blend it, so a mode here always has
        // an advanced pipeline to build.
        #[cfg(feature = "blend-gpu")]
        for i in 0..N {
            if key.counts[i] != 0 && !key.blend[i].is_source_over() {
                match key.space[i] {
                    Space::Flat => pipes.ensure_flat_blend(key.blend[i])?,
                    Space::Backdrop => pipes.ensure_backdrop_blend(key.blend[i])?,
                    Space::World => pipes.ensure_world_blend(key.blend[i])?,
                }
            }
        }
        pipes.ensure_pass(key.clear_plan)?;
        let record_needed = self.recorded != Some(key);
        // Only pushed matrices are baked into commands. Instanced draws
        // read fresh matrices from this image's mapping on every submission.
        #[cfg(feature = "mesh3d")]
        let custom = scene.layers.iter().enumerate().any(|(i, layer)| {
            matches!((*layer).explicit_view(), Some((_, true)))
                || (matches!(layer, crate::Layer::IndexedWorld(..))
                    && instance_counts[i] == 0
                    && drawing_mesh(layer).is_some())
        });
        #[cfg(not(feature = "mesh3d"))]
        let custom = false;
        let record_needed = record_needed || custom;
        if record_needed {
            #[cfg(all(test, feature = "window", not(target_os = "macos")))]
            crate::platform::checks::profile::profile_end(Phase::Prepare);
            #[cfg(all(test, feature = "window", not(target_os = "macos")))]
            crate::platform::checks::profile::profile_begin(Phase::Record);
            self.record(
                pipes,
                extent,
                scene,
                key,
                #[cfg(feature = "textures")]
                textures,
            )?;
            #[cfg(all(test, feature = "window", not(target_os = "macos")))]
            crate::platform::checks::profile::profile_end(Phase::Record);
            self.recorded = (!custom).then_some(key);
        }
        #[cfg(all(test, feature = "window", not(target_os = "macos")))]
        if !record_needed {
            crate::platform::checks::profile::profile_end(Phase::Prepare);
        }
        Ok(())
    }

    #[cold]
    #[inline(never)]
    fn record(
        &self,
        pipes: &Pipelines,
        extent: vk::Extent2D,
        scene: &Composition<'_, N>,
        key: DrawKey<N>,
        #[cfg(feature = "textures")] textures: &TextureStore,
    ) -> Result<()> {
        let clear = [crate::premultiplied(key.clear), [1., 0., 0., 0.]];
        let begin = vk::RenderPassBeginInfo {
            render_pass: pipes.pass_for(key.clear_plan),
            framebuffer: self.framebuffer,
            render_area: vk::Rect2D {
                extent,
                ..Default::default()
            },
            clear_value_count: pipes.attachments.count(),
            p_clear_values: clear.as_ptr(),
            ..Default::default()
        };
        let cmd = self.command;
        let size = [extent.width as i32, extent.height as i32];
        let flat = pipeline::screen(size);
        let backdrop = pipeline::backdrop(size);
        let world = pipeline::perspective(size, scene.camera);
        let mut binder = Binder::new(cmd, flat, backdrop, world);
        // SAFETY: cmd belongs to this frame and is not recording yet.
        unsafe {
            check(vk::begin_command_buffer(cmd, &Default::default()))?;
        }
        #[cfg(all(test, feature = "window", not(target_os = "macos")))]
        binder.reset_queries(self.queries);
        binder.begin_render_pass(&begin);
        binder.set_viewport_scissor(extent);
        // Flat and world pipelines share their vertex buffer.
        let mut first = 0;
        #[cfg(feature = "mesh3d")]
        let (mut mesh_voff, mut mesh_ioff) = (0u32, 0u32);
        #[cfg(feature = "mesh3d")]
        let mut instance_first = 0u32;
        #[cfg(feature = "textures")]
        let mut tex_first = 0u32;
        for (i, count) in key.counts.into_iter().enumerate() {
            #[cfg(feature = "textures")]
            {
                let tex_count = key.tex_counts[i];
                if tex_count != 0 {
                    let batch = scene.layers[i].textured().ok_or(Error::InvalidTexture)?;
                    let pipeline = if key.space[i] == Space::World {
                        pipes.tex_world
                    } else {
                        pipes.tex_flat
                    };
                    binder.bind_layer(
                        pipeline,
                        pipes.tex_layout,
                        key.space[i],
                        self.buffers.tex_upload.handle,
                        &scene.layers[i],
                        size,
                    );
                    for chunk in &batch.chunks {
                        let slot = textures.slot(chunk.texture)?;
                        binder.bind_descriptor_set(pipes.tex_layout, slot.set);
                        #[cfg(all(test, feature = "window", not(target_os = "macos")))]
                        crate::platform::checks::draw(chunk.count as usize);
                        binder.draw(chunk.count, tex_first + chunk.first);
                    }
                    tex_first += tex_count;
                    continue;
                }
            }
            #[cfg(feature = "mesh3d")]
            if let crate::Layer::IndexedWorld(mesh, instances, view) = scene.layers[i] {
                if !instances.is_empty() && !mesh.indices().is_empty() {
                    binder.bind_index_buffer(self.buffers.mesh_index.handle);
                    let (voff, ioff) = (mesh_voff, mesh_ioff);
                    mesh_voff += mesh.vertices().len() as u32;
                    mesh_ioff += mesh.indices().len() as u32;
                    let run = key.instance_counts[i];
                    if run != 0 {
                        #[cfg(all(test, feature = "window", not(target_os = "macos")))]
                        if key.opaque[i] {
                            crate::platform::checks::opaque_draw(1);
                        }
                        binder.instanced(
                            if key.opaque[i] {
                                pipes.instanced_opaque
                            } else {
                                pipes.instanced
                            },
                            self.buffers.mesh_upload.handle,
                            self.buffers.instance_upload.handle,
                        );
                        #[cfg(all(test, feature = "window", not(target_os = "macos")))]
                        crate::platform::checks::draw(
                            mesh.indices().len().saturating_mul(run as usize),
                        );
                        // `prepare` bounded the sum of instance counts
                        // to u32::MAX in layer order.
                        binder.draw_indexed(
                            mesh.indices().len() as u32,
                            run,
                            ioff,
                            voff as i32,
                            instance_first,
                        );
                        instance_first += run;
                        continue;
                    }
                    let view_matrix = match view {
                        Some(view) => pipeline::projected(size, view),
                        None => world,
                    };
                    #[cfg(all(test, feature = "window", not(target_os = "macos")))]
                    if key.opaque[i] {
                        crate::platform::checks::opaque_draw(instances.len());
                    }
                    for instance in instances {
                        let matrix = crate::multiply_matrix(&view_matrix, &instance.columns());
                        binder.custom(
                            if key.opaque[i] {
                                pipes.world_opaque
                            } else {
                                pipes.world
                            },
                            pipes.layout,
                            &matrix,
                            self.buffers.mesh_upload.handle,
                        );
                        #[cfg(all(test, feature = "window", not(target_os = "macos")))]
                        crate::platform::checks::draw(mesh.indices().len());
                        binder.draw_indexed(mesh.indices().len() as u32, 1, ioff, voff as i32, 0);
                    }
                }
                continue;
            }
            if count == 0 {
                continue;
            }
            #[cfg(all(test, feature = "window", not(target_os = "macos")))]
            if key.opaque[i] {
                crate::platform::checks::opaque_draw(1);
            }
            let pipeline = match (key.space[i], key.opaque[i]) {
                (Space::Flat, true) => pipes.flat_opaque,
                (Space::Flat, false) => pipes.flat,
                (Space::Backdrop, true) => pipes.backdrop_opaque,
                (Space::Backdrop, false) => pipes.backdrop,
                (Space::World, true) => pipes.world_opaque,
                (Space::World, false) => pipes.world,
            };
            #[cfg(feature = "blend-gpu")]
            let pipeline = if key.blend[i].is_source_over() {
                pipeline
            } else {
                match key.space[i] {
                    Space::Flat => pipes.flat_blend(key.blend[i]),
                    Space::Backdrop => pipes.backdrop_blend(key.blend[i]),
                    Space::World => pipes.world_blend(key.blend[i]),
                }
            };
            binder.bind_layer(
                pipeline,
                pipes.layout,
                key.space[i],
                self.buffers.upload.handle,
                &scene.layers[i],
                size,
            );
            #[cfg(all(test, feature = "window", not(target_os = "macos")))]
            crate::platform::checks::draw(count as usize);
            binder.draw(count, first);
            first += count;
        }
        binder.end_render_pass();
        #[cfg(all(test, feature = "window", not(target_os = "macos")))]
        binder.end_queries(self.queries);
        #[cfg(all(test, feature = "window", not(target_os = "macos")))]
        binder.readback(self.image, extent, self.buffers.readback.handle);
        // SAFETY: Recording is complete and cmd stays valid until it ends.
        unsafe { check(vk::end_command_buffer(cmd)) }
    }
}

impl<const N: usize> Drop for Frame<N> {
    drop_on_device!(self, device, {
        #[cfg(all(test, feature = "window", not(target_os = "macos")))]
        destroy_if_present(self.device, self.queries, vk::destroy_query_pool);
        vk::destroy_semaphore(self.device, self.acquired, null());
        vk::destroy_semaphore(self.device, self.rendered, null());
        vk::destroy_fence(self.device, self.fence, null());
        vk::destroy_framebuffer(self.device, self.framebuffer, null());
        vk::destroy_image_view(self.device, self.color, null());
    });
}

#[cfg(all(test, feature = "window", not(target_os = "macos")))]
mod scale;

#[cfg(all(test, feature = "window", not(target_os = "macos")))]
mod tests {
    use super::*;

    #[test]
    fn depth_is_cleared_only_when_a_drawing_layer_tests_it() {
        assert!(!needs_depth(&[Space::Flat, Space::Flat], &[true, true]));
        assert!(!needs_depth(&[Space::World, Space::Flat], &[false, true]));
        assert!(needs_depth(&[Space::World, Space::Flat], &[true, true]));
        assert!(needs_depth(&[Space::Flat, Space::Backdrop], &[true, true]));
        assert!(!needs_depth(&[Space::Backdrop], &[false]));
    }

    #[test]
    fn full_opaque_flat_prefix_covers() {
        let extent = vk::Extent2D {
            width: 800,
            height: 600,
        };
        let mut full = Batch::default();
        full.rect(0., 0., 800., 600., [10, 20, 30, 255]).unwrap();
        assert!(prefix_covers(full.vertices(), extent));

        let mut bands = Batch::default();
        bands.rect(0., 0., 800., 300., [10, 20, 30, 255]).unwrap();
        bands.rect(0., 300., 800., 300., [10, 20, 30, 255]).unwrap();
        assert!(prefix_covers(bands.vertices(), extent));

        let mut gapped = Batch::default();
        gapped.rect(0., 0., 800., 300., [10, 20, 30, 255]).unwrap();
        gapped
            .rect(0., 301., 800., 299., [10, 20, 30, 255])
            .unwrap();
        assert!(!prefix_covers(gapped.vertices(), extent));

        let mut narrow = Batch::default();
        narrow.rect(0., 0., 799., 600., [10, 20, 30, 255]).unwrap();
        assert!(!prefix_covers(narrow.vertices(), extent));

        let mut offset = Batch::default();
        offset.rect(0., 1., 800., 600., [10, 20, 30, 255]).unwrap();
        assert!(!prefix_covers(offset.vertices(), extent));

        let vertex = |x, y, a| Vertex::new([x, y, 0.], [0, 0, 0, a]);
        let mut translucent = Batch::default();
        translucent
            .quad([
                vertex(0., 0., 255),
                vertex(800., 0., 255),
                vertex(800., 600., 254),
                vertex(0., 600., 255),
            ])
            .unwrap();
        assert!(!prefix_covers(translucent.vertices(), extent));

        let scene = Composition {
            clear: [0, 0, 255, 255],
            camera: crate::Camera::default(),
            layers: [Layer::Empty, Layer::Flat(&full)],
        };
        assert!(first_flat_covers(
            &scene,
            &[false, true],
            &[false, true],
            extent
        ));
        assert!(!first_flat_covers(
            &scene,
            &[false, false],
            &[false, true],
            extent
        ));
        let world_first = Composition {
            clear: [0, 0, 255, 255],
            camera: crate::Camera::default(),
            layers: [Layer::World(&full), Layer::Flat(&full)],
        };
        assert!(!first_flat_covers(
            &world_first,
            &[true, true],
            &[true, true],
            extent
        ));
    }

    #[test]
    fn opaque_backdrop_prefix_covers() {
        let extent = vk::Extent2D {
            width: 800,
            height: 600,
        };
        let mut world = Batch::default();
        world
            .triangle([
                Vertex::new([-1., -1., 0.], [0, 200, 0, 255]),
                Vertex::new([1., -1., 0.], [0, 200, 0, 255]),
                Vertex::new([0., 1., 0.], [0, 200, 0, 255]),
            ])
            .unwrap();
        let mut sky = Batch::default();
        sky.rect(0., 0., 800., 300., [52, 56, 129, 255]).unwrap();
        sky.rect(0., 300., 800., 300., [255, 204, 137, 255])
            .unwrap();
        let mut gapped = Batch::default();
        gapped.rect(0., 0., 800., 300., [52, 56, 129, 255]).unwrap();
        gapped
            .rect(0., 301., 800., 299., [255, 204, 137, 255])
            .unwrap();
        let scene = |gapped_sky: bool| Composition {
            clear: [0, 0, 255, 255],
            camera: crate::Camera::default(),
            layers: [
                Layer::World(&world),
                Layer::Backdrop(if gapped_sky { &gapped } else { &sky }),
                Layer::Empty,
            ],
        };
        assert!(backdrop_covers(
            &scene(false),
            &[true, true, false],
            &[true, true, false],
            extent
        ));
        assert!(!backdrop_covers(
            &scene(false),
            &[false, true, false],
            &[true, true, false],
            extent
        ));
        assert!(!backdrop_covers(
            &scene(false),
            &[true, false, false],
            &[true, true, false],
            extent
        ));
        assert!(!backdrop_covers(
            &scene(true),
            &[true, true, false],
            &[true, true, false],
            extent
        ));
        let flat_first = Composition {
            clear: [0, 0, 255, 255],
            camera: crate::Camera::default(),
            layers: [Layer::Flat(&world), Layer::Backdrop(&sky), Layer::Empty],
        };
        assert!(backdrop_covers(
            &flat_first,
            &[true, true, false],
            &[true, true, false],
            extent
        ));
        assert!(!backdrop_covers(
            &flat_first,
            &[false, true, false],
            &[true, true, false],
            extent
        ));
    }

    #[test]
    fn only_layers_with_full_alpha_are_opaque() {
        let batch = |alpha: u8| {
            let mut batch = Batch::default();
            batch
                .triangle([Vertex::new([0.; 3], [1, 2, 3, alpha]); 3])
                .unwrap();
            batch
        };
        let full = batch(255);
        let partial = batch(254);
        let empty = Batch::default();
        let mut cache = None;
        assert!(layer_opaque(&Layer::World(&full), &mut cache));
        assert!(!layer_opaque(&Layer::World(&partial), &mut cache));
        assert!(!layer_opaque(&Layer::World(&empty), &mut cache));
        assert!(layer_opaque(&Layer::Flat(&full), &mut cache));
        assert!(!layer_opaque(&Layer::Flat(&partial), &mut cache));
        assert!(layer_opaque(&Layer::Backdrop(&full), &mut cache));
        assert!(!layer_opaque(&Layer::Backdrop(&partial), &mut cache));
        assert!(!layer_opaque(&Layer::Empty, &mut cache));
        // A blended batch is never proven opaque, even at full
        // alpha: the blend-disabled pipeline would skip its mode.
        #[cfg(feature = "blend-gpu")]
        {
            let mut blended = crate::Batch::default();
            blended.rect(0., 0., 1., 1., [255, 0, 0, 255]).unwrap();
            blended.set_blend_mode(crate::BlendMode::Multiply);
            assert!(!layer_opaque(&Layer::Flat(&blended), &mut cache));
            assert!(!layer_opaque(&Layer::World(&blended), &mut cache));
            assert!(!layer_opaque(&Layer::Backdrop(&blended), &mut cache));
        }
        // A single translucent vertex anywhere keeps the batch on
        // the blending pipeline.
        let mut mixed = batch(255);
        mixed
            .triangle([Vertex::new([0.; 3], [1, 2, 3, 0]); 3])
            .unwrap();
        assert!(!layer_opaque(&Layer::World(&mixed), &mut cache));
        #[cfg(feature = "mesh3d")]
        {
            let view = crate::Transform3D::IDENTITY;
            assert!(layer_opaque(&Layer::WorldView(&full, &view), &mut cache));
            assert!(!layer_opaque(
                &Layer::WorldView(&partial, &view),
                &mut cache
            ));
            let mesh = crate::Mesh::new(&full.vertices()[..3], &[0, 1, 2]).unwrap();
            assert!(mesh.opaque);
            assert!(layer_opaque(
                &Layer::IndexedWorld(&mesh, &[view], None),
                &mut cache
            ));
            assert!(!layer_opaque(
                &Layer::IndexedWorld(&mesh, &[], None),
                &mut cache
            ));
            let translucent = crate::Mesh::new(&partial.vertices()[..3], &[0, 1, 2]).unwrap();
            assert!(!translucent.opaque);
            assert!(!layer_opaque(
                &Layer::IndexedWorld(&translucent, &[view], None),
                &mut cache
            ));
        }
    }

    #[test]
    fn opacity_cache_tracks_retained_mutations() {
        let mut batch = Batch::default();
        batch.rect(0., 0., 10., 12., [255; 4]).unwrap();
        batch.retain();
        let mut cache = None;
        assert!(layer_opaque(&Layer::Flat(&batch), &mut cache));
        assert!(cache.is_some());
        // A repeated verdict comes from the cache.
        assert!(layer_opaque(&Layer::Flat(&batch), &mut cache));
        // Appending past the retained length drops the stamp, so the
        // translucent suffix is seen by a fresh scan.
        batch
            .triangle([Vertex::new([0.; 3], [1, 2, 3, 254]); 3])
            .unwrap();
        assert!(!layer_opaque(&Layer::Flat(&batch), &mut cache));
        assert!(cache.is_none());
        // Truncating back to the retained length restores the stamp.
        batch.truncate_triangles(2);
        assert!(layer_opaque(&Layer::Flat(&batch), &mut cache));
        // An in-place alpha edit journals a version bump and flips
        // the verdict on the next scan.
        batch.edit(0..1).unwrap()[0].color[3] = 0;
        assert!(!layer_opaque(&Layer::Flat(&batch), &mut cache));
        batch.vertices_mut()[0].color[3] = 255;
        assert!(layer_opaque(&Layer::Flat(&batch), &mut cache));
        // Clearing drops retention, and the empty batch is unproven.
        batch.clear();
        assert!(!layer_opaque(&Layer::Flat(&batch), &mut cache));
    }

    #[test]
    fn each_image_catches_up_after_missing_edits_moves_and_rebuilds() {
        let mut batch = Batch::default();
        batch.rect(0., 0., 10., 12., [255; 4]).unwrap();
        batch.retain();
        let mut first = Upload::default();
        let mut second = Upload::default();
        assert!(batch.edit(5..7).is_none());
        assert!(batch.upload.edits[0].is_empty());
        let blank = MaybeUninit::new(Vertex::default());
        let mut a = [blank; 12];
        let mut b = [blank; 12];
        first.write(&mut a, 0, &batch);
        assert_eq!(crate::platform::checks::take_upload(), 96);
        first.write(&mut a, 0, &batch);
        assert_eq!(crate::platform::checks::take_upload(), 0);
        second.write(&mut b, 0, &batch);
        assert_eq!(crate::platform::checks::take_upload(), 96);
        batch.edit(1..2).unwrap()[0].color = [1; 4];
        first.write(&mut a, 0, &batch);
        assert_eq!(crate::platform::checks::take_upload(), 16);
        batch.edit(4..5).unwrap()[0].color = [2; 4];
        batch.retain();
        second.write(&mut b, 0, &batch);
        assert_eq!(crate::platform::checks::take_upload(), 32);
        assert_eq!(batch.upload.edits, [4..5, 1..2, 0..0]);
        let read = |v: &[MaybeUninit<Vertex>]| {
            // Both arrays start initialized, and every subsequent write is a full vertex.
            v.iter()
                .map(|x| unsafe { x.assume_init() })
                .collect::<Vec<_>>()
        };
        assert_eq!(read(&b[..6]), batch.vertices());
        first.write(&mut a, 6, &batch);
        assert_eq!(read(&a[6..]), batch.vertices());
        batch.clear();
        batch.rect(10., 10., 1., 1., [3; 4]).unwrap();
        batch.retain();
        second.write(&mut b, 0, &batch);
        assert_eq!(read(&b[..6]), batch.vertices());
        batch.triangle([Vertex::new([1.; 3], [5; 4]); 3]).unwrap();
        batch.retain();
        // Appending journals only the appended suffix.
        assert_eq!(batch.upload.edits[0], 6..9);
        batch.edit(8..9).unwrap()[0].color = [7; 4];
        crate::platform::checks::take_upload();
        second.write(&mut b, 0, &batch);
        assert_eq!(crate::platform::checks::take_upload(), 48);
        assert_eq!(read(&b[..9]), batch.vertices());
        second = Upload::default();
        b.fill(blank);
        second.write(&mut b, 0, &batch);
        assert_eq!(read(&b[..9]), batch.vertices());
    }

    #[test]
    fn distant_edits_and_stale_images() {
        use crate::platform::checks::take_upload;
        let mut batch = Batch::default();
        batch
            .triangles(&vec![[Vertex::default(); 3]; 33334])
            .unwrap();
        batch.retain();
        let mut memory = vec![MaybeUninit::new(Vertex::default()); 100002];
        let mut slot = Upload::default();
        slot.write(&mut memory, 0, &batch);
        take_upload();
        batch.edit(0..6).unwrap()[0].color = [1; 4];
        batch.edit(99996..100002).unwrap()[5].color = [2; 4];
        slot.write(&mut memory, 0, &batch);
        assert_eq!(take_upload(), 192);
        slot.write(&mut memory, 0, &batch);
        assert_eq!(take_upload(), 0);
        batch.edit(1..8).unwrap()[0].color = [9; 4];
        batch.edit(6..9).unwrap()[1].color = [7; 4];
        slot.write(&mut memory, 0, &batch);
        assert_eq!(take_upload(), 8 * 16);
        for i in [1, 200, 400] {
            batch.edit(i..i + 1).unwrap()[0].color = [3; 4];
        }
        slot.write(&mut memory, 0, &batch);
        assert_eq!(take_upload(), 3 * 16);
        batch.upload.version = u32::MAX - 1;
        batch.vertices_mut()[42].color = [4; 4];
        slot.write(&mut memory, 0, &batch);
        assert_eq!(take_upload(), 100002 * 16);
        for (v, want) in memory.iter().zip(batch.vertices()) {
            // Every element started initialized and writes copy complete vertices.
            assert_eq!(unsafe { v.assume_init_ref() }, want);
        }
    }

    #[test]
    fn clustered_edits_collapse_without_raising_floor() {
        use crate::platform::checks::take_upload;
        let mut batch = retained_batch(2000, 40000);
        let mut dst = blank_dst(6000);
        let mut lagging = Upload::default();
        let mut recent = Upload::default();
        lagging.write(&mut dst, 0, &batch);
        take_upload();
        recent.write(&mut dst, 0, &batch);
        take_upload();
        let floor = batch.upload.floor();
        paint(&mut batch, 1500..1506, 41000);
        paint(&mut batch, 1509..1515, 41001);
        recent.write(&mut dst, 0, &batch);
        assert_eq!(take_upload(), 12 * 16);
        assert_matches(&dst, 0, &batch, 0, 0);
        paint(&mut batch, 1518..1524, 41002);
        assert_eq!(batch.upload.edits(), [1518..1524, 1509..1515, 1500..1506]);
        assert_eq!(batch.upload.floor(), floor);
        recent.write(&mut dst, 0, &batch);
        assert_eq!(take_upload(), 6 * 16);
        assert_matches(&dst, 0, &batch, 1, 0);
        lagging.write(&mut dst, 0, &batch);
        assert_eq!(take_upload(), 18 * 16);
        assert_matches(&dst, 0, &batch, 2, 0);
        for cycle in 0..10u32 {
            paint(&mut batch, 1500..1506, 42000 + cycle * 3);
            paint(&mut batch, 1509..1515, 42001 + cycle * 3);
            paint(&mut batch, 1518..1524, 42002 + cycle * 3);
        }
        assert_eq!(batch.upload.floor(), floor);
        lagging.write(&mut dst, 0, &batch);
        assert_eq!(take_upload(), 18 * 16);
        assert_matches(&dst, 0, &batch, 3, 0);
    }

    #[test]
    fn distant_third_edit_stays_in_journal_until_fourth() {
        use crate::platform::checks::take_upload;
        let (mut batch, mut dst, mut slot) = synced_slot(4000, 50000);
        let floor = batch.upload.floor();
        paint(&mut batch, 0..6, 51000);
        paint(&mut batch, 6000..6006, 51001);
        paint(&mut batch, 11994..12000, 51002);
        assert_eq!(batch.upload.edits(), [11994..12000, 6000..6006, 0..6]);
        assert_eq!(batch.upload.floor(), floor);
        slot.write(&mut dst, 0, &batch);
        assert_eq!(take_upload(), 18 * 16);
        assert_matches(&dst, 0, &batch, 0, 0);
        paint(&mut batch, 3000..3006, 51003);
        assert_eq!(batch.upload.edits(), [3000..3006, 11994..12000, 6000..6006]);
        assert_eq!(batch.upload.floor(), batch.upload.version_now() - 3);
        assert!(batch.upload.floor() > floor);
        slot.write(&mut dst, 0, &batch);
        assert_eq!(take_upload(), 6 * 16);
        assert_matches(&dst, 0, &batch, 1, 0);
    }

    #[test]
    fn alternating_two_ranges_never_evict() {
        use crate::platform::checks::take_upload;
        let (mut batch, mut dst, mut slot) = synced_slot(4000, 52000);
        let floor = batch.upload.floor();
        for cycle in 0..10u32 {
            paint(&mut batch, 0..6, 53000 + cycle * 2);
            paint(&mut batch, 6000..6006, 53001 + cycle * 2);
            slot.write(&mut dst, 0, &batch);
            assert_eq!(take_upload(), 12 * 16);
            assert_matches(&dst, 0, &batch, cycle, 0);
        }
        assert_eq!(batch.upload.floor(), floor);
    }

    #[test]
    fn overlapping_ranges_merge_in_one_write() {
        use crate::platform::checks::take_upload;
        let (mut batch, mut dst, mut slot) = synced_slot(100, 54000);
        paint(&mut batch, 0..10, 55000);
        paint(&mut batch, 5..15, 55001);
        paint(&mut batch, 12..20, 55002);
        slot.write(&mut dst, 0, &batch);
        assert_eq!(take_upload(), 20 * 16);
        assert_matches(&dst, 0, &batch, 0, 0);
    }

    #[test]
    fn lagging_slot_below_floor_copies_full_after_eviction() {
        use crate::platform::checks::take_upload;
        let (mut batch, mut dst, mut slot) = synced_slot(4000, 56000);
        paint(&mut batch, 0..6, 57000);
        paint(&mut batch, 6000..6006, 57001);
        paint(&mut batch, 11994..12000, 57002);
        paint(&mut batch, 3000..3006, 57003);
        slot.write(&mut dst, 0, &batch);
        assert_eq!(take_upload(), 12000 * 16);
        assert_matches(&dst, 0, &batch, 0, 0);
    }

    #[test]
    fn repeated_collapses_stay_bounded_and_eventually_raise_floor() {
        use crate::platform::checks::take_upload;
        let mut batch = retained_batch(20000, 60000);
        let mut lagging_dst = blank_dst(60000);
        let mut dst = blank_dst(60000);
        let mut lagging = Upload::default();
        let mut catching = Upload::default();
        lagging.write(&mut lagging_dst, 0, &batch);
        catching.write(&mut dst, 0, &batch);
        take_upload();
        let mut raised = false;
        for i in 0..4000usize {
            let start = i * 12;
            paint(&mut batch, start..start + 6, 61000 + i as u32);
            for range in batch.upload.edits() {
                assert!(
                    range.end - range.start <= 16_384,
                    "range {range:?} at step {i}"
                );
            }
            raised |= batch.upload.floor() > 0;
            if i % 257 == 256 {
                catching.write(&mut dst, 0, &batch);
                take_upload();
                assert_matches(&dst, 0, &batch, i as u32, 0);
            }
        }
        assert!(raised);
        lagging.write(&mut lagging_dst, 0, &batch);
        assert_eq!(take_upload(), 60000 * 16);
        assert_matches(&lagging_dst, 0, &batch, 9999, 0);
    }

    #[test]
    fn buffer_capacity_uses_power_of_two_up_to_64k_and_bounded_headroom_above() {
        assert_eq!(buffer_capacity(0).unwrap(), 1);
        assert_eq!(buffer_capacity(1920).unwrap(), 2048);
        assert_eq!(buffer_capacity(53244).unwrap(), 65536);
        assert_eq!(buffer_capacity(65536).unwrap(), 65536);
        assert_eq!(buffer_capacity(65537).unwrap(), 86016);
        assert_eq!(buffer_capacity(132_992).unwrap(), 167_936);
        assert_eq!(buffer_capacity(162_720).unwrap(), 204_800);
        assert!(matches!(
            buffer_capacity(usize::MAX),
            Err(Error::CapacityOverflow)
        ));
    }

    #[test]
    fn invalid_set_width_does_not_mark_an_upload() -> Result<()> {
        use crate::Rect;
        let mut batch = Batch::default();
        let bar = batch
            .canvas()
            .track_rect(Rect::new(3e38, 0., 0., 2.), [1; 4])?;
        batch.retain();
        let blank = MaybeUninit::new(Vertex::default());
        let mut memory = [blank; 6];
        let mut slot = Upload::default();
        slot.write(&mut memory, 0, &batch);
        crate::platform::checks::take_upload();
        let upload = (
            batch.upload.version,
            batch.upload.floor,
            batch.upload.edits.clone(),
        );
        let vertices = batch.vertices().to_vec();
        for width in [-1., f32::NAN, f32::INFINITY, 3e38] {
            assert_eq!(batch.set_width(bar, width), Err(Error::InvalidGeometry));
        }
        assert_eq!(
            (
                batch.upload.version,
                batch.upload.floor,
                batch.upload.edits.clone(),
            ),
            upload
        );
        assert_eq!(batch.vertices(), vertices.as_slice());
        slot.write(&mut memory, 0, &batch);
        assert_eq!(crate::platform::checks::take_upload(), 0);
        Ok(())
    }

    #[test]
    fn same_length_rewind_refreshes_a_cached_image() -> Result<()> {
        use crate::Rect;
        let mut b = Batch::default();
        let rect = Rect::new(0., 0., 1., 1.);
        let id = b.canvas().track_rect(rect, [1; 4])?;
        let edge = b.mark()?;
        b.canvas().rect(rect, [2; 4])?;
        b.retain();
        let mut memory = [MaybeUninit::new(Vertex::default()); 12];
        let mut slot = Upload::default();
        slot.write(&mut memory, 0, &b);
        b.rewind(edge)?;
        b.canvas().rect(rect, [3; 4])?;
        b.retain();
        b.set_width(id, 2.)?;
        slot.write(&mut memory, 0, &b);
        // The slot wrote a full vertex at both positions.
        assert_eq!(unsafe { memory[1].assume_init() }.position[0], 2.);
        assert_eq!(unsafe { memory[9].assume_init() }.color, [3; 4]);
        Ok(())
    }

    fn sentinel() -> Vertex {
        Vertex::new([-999., -999., -999.], [0xEE; 4])
    }

    fn paint(batch: &mut Batch, range: std::ops::Range<usize>, seed: u32) {
        for (i, v) in batch.edit(range.clone()).unwrap().iter_mut().enumerate() {
            let n = seed.wrapping_add(i as u32);
            *v = Vertex::new(
                [n as f32, range.start as f32, 0.],
                [n as u8, (n >> 8) as u8, 7, 255],
            );
        }
    }

    fn retained_batch(triangles: usize, seed: u32) -> Batch {
        let mut batch = Batch::default();
        let mut faces = Vec::with_capacity(triangles);
        for t in 0..triangles {
            let mut face = [Vertex::default(); 3];
            for (k, v) in face.iter_mut().enumerate() {
                let i = (t * 3 + k) as u32;
                let n = seed.wrapping_add(i);
                *v = Vertex::new([n as f32, i as f32, 0.], [n as u8, (n >> 8) as u8, 3, 255]);
            }
            faces.push(face);
        }
        batch.triangles(&faces).unwrap();
        batch.retain();
        batch
    }

    // A retained batch, its blank destination and a slot that has
    // already written the batch once, with the upload meter drained.
    fn synced_slot(triangles: usize, seed: u32) -> (Batch, Vec<MaybeUninit<Vertex>>, Upload) {
        let batch = retained_batch(triangles, seed);
        let mut dst = blank_dst(3 * triangles);
        let mut slot = Upload::default();
        slot.write(&mut dst, 0, &batch);
        crate::platform::checks::take_upload();
        (batch, dst, slot)
    }

    // SAFETY: Every destination here comes from blank_dst, which initializes
    // each element with the sentinel vertex, and Upload::write only replaces
    // whole vertices. Reading a vertex back therefore never touches
    // uninitialized memory.
    pub(super) fn assert_matches(
        dst: &[MaybeUninit<Vertex>],
        offset: usize,
        batch: &Batch,
        step: u32,
        slot: u32,
    ) {
        for (i, v) in batch.vertices().iter().enumerate() {
            assert_eq!(
                unsafe { dst[offset + i].assume_init_ref() },
                v,
                "step {step} slot {slot} vertex {i}"
            );
        }
    }

    pub(super) fn blank_dst(len: usize) -> Vec<MaybeUninit<Vertex>> {
        vec![MaybeUninit::new(sentinel()); len]
    }

    #[test]
    fn offset_replacement_and_non_retained_writes_force_full_copy() {
        use crate::platform::checks::take_upload;
        let mut a = retained_batch(4, 5000);
        let b = retained_batch(4, 9000);
        let mut slot = Upload::default();
        let mut dst = blank_dst(24);
        slot.write(&mut dst, 0, &a);
        assert_eq!(take_upload(), 12 * 16);
        assert_matches(&dst, 0, &a, 0, 0);
        // A new offset invalidates the cached region but leaves the prefix alone.
        slot.write(&mut dst, 6, &a);
        assert_eq!(take_upload(), 12 * 16);
        for (i, v) in a.vertices()[..6].iter().enumerate() {
            assert_eq!(unsafe { dst[i].assume_init_ref() }, v, "prefix vertex {i}");
        }
        assert_matches(&dst[6..], 0, &a, 0, 0);
        // A different retained batch at the same offset has a different key.
        slot.write(&mut dst, 6, &b);
        assert_eq!(take_upload(), 12 * 16);
        assert_matches(&dst[6..], 0, &b, 0, 0);
        slot.write(&mut dst, 6, &a);
        assert_eq!(take_upload(), 12 * 16);
        assert_matches(&dst[6..], 0, &a, 0, 0);
        // Appending ends retention, so every write copies the whole batch.
        a.triangle([Vertex::new([42., 0., 0.], [1; 4]); 3]).unwrap();
        let mut grown = blank_dst(15);
        slot.write(&mut grown, 0, &a);
        assert_eq!(take_upload(), 15 * 16);
        assert_matches(&grown, 0, &a, 0, 0);
    }

    #[test]
    fn truncation_refill_and_saturation_match_full_copy() {
        use crate::{Rect, platform::checks::take_upload};
        // Truncation above every tracked handle keeps the key and journals
        // the discarded suffix, so a same-length refill copies only it.
        let mut batch = retained_batch(4, 20000);
        let mut slot = Upload::default();
        let mut dst = blank_dst(18);
        slot.write(&mut dst, 0, &batch);
        take_upload();
        batch.truncate_triangles(2);
        batch
            .triangles(&[[Vertex::new([77., 0., 0.], [9; 4]); 3]; 2])
            .unwrap();
        batch.retain();
        slot.write(&mut dst, 0, &batch);
        assert_eq!(take_upload(), 6 * 16);
        assert_matches(&dst, 0, &batch, 0, 0);

        // A shorter refill copies its suffix and nothing past its end; a
        // longer refill and a plain append copy only what they added.
        batch.truncate_triangles(2);
        batch
            .triangles(&[[Vertex::new([78., 0., 0.], [8; 4]); 3]])
            .unwrap();
        batch.retain();
        slot.write(&mut dst, 0, &batch);
        assert_eq!(take_upload(), 3 * 16);
        assert_matches(&dst, 0, &batch, 0, 0);
        batch.truncate_triangles(2);
        batch
            .triangles(&[[Vertex::new([79., 0., 0.], [7; 4]); 3]; 3])
            .unwrap();
        batch.retain();
        slot.write(&mut dst, 0, &batch);
        assert_eq!(take_upload(), 9 * 16);
        assert_matches(&dst, 0, &batch, 0, 0);
        // A plain append to a retained batch copies only the append.
        let mut batch = retained_batch(4, 21000);
        let mut slot = Upload::default();
        slot.write(&mut dst, 0, &batch);
        take_upload();
        batch
            .triangles(&[[Vertex::new([80., 0., 0.], [6; 4]); 3]])
            .unwrap();
        batch.retain();
        slot.write(&mut dst, 0, &batch);
        assert_eq!(take_upload(), 3 * 16);
        assert_matches(&dst, 0, &batch, 0, 0);

        // Truncation through a tracked rectangle also replaces the key.
        let mut tracked = Batch::default();
        tracked
            .canvas()
            .track_rect(Rect::new(0., 0., 1., 1.), [1; 4])
            .unwrap();
        tracked.rect(2., 0., 1., 1., [2; 4]).unwrap();
        tracked.retain();
        let mut slot = Upload::default();
        let mut dst = blank_dst(12);
        slot.write(&mut dst, 0, &tracked);
        take_upload();
        tracked.truncate_triangles(1);
        tracked.rect(5., 5., 1., 1., [3; 4]).unwrap();
        tracked
            .triangle([Vertex::new([6., 5., 0.], [4; 4]); 3])
            .unwrap();
        tracked.retain();
        slot.write(&mut dst, 0, &tracked);
        assert_eq!(take_upload(), 12 * 16);
        assert_matches(&dst, 0, &tracked, 0, 0);

        // At the revision ceiling the key stops matching and every write is full.
        // Rebuilding the batch resets the revision and partial edits resume.
        let mut batch = retained_batch(4, 30000);
        let mut slot = Upload::default();
        let mut dst = blank_dst(12);
        slot.write(&mut dst, 0, &batch);
        take_upload();
        batch.upload.version = u32::MAX - 1;
        paint(&mut batch, 3..6, 31000);
        paint(&mut batch, 3..6, 31001);
        slot.write(&mut dst, 0, &batch);
        assert_eq!(take_upload(), 12 * 16);
        assert_matches(&dst, 0, &batch, 0, 0);
        batch.clear();
        batch
            .triangles(&[[Vertex::new([88., 0., 0.], [5; 4]); 3]; 4])
            .unwrap();
        batch.retain();
        slot.write(&mut dst, 0, &batch);
        assert_eq!(take_upload(), 12 * 16);
        assert_matches(&dst, 0, &batch, 0, 0);
        paint(&mut batch, 0..3, 32000);
        slot.write(&mut dst, 0, &batch);
        assert_eq!(take_upload(), 3 * 16);
        assert_matches(&dst, 0, &batch, 0, 0);

        // An empty batch writes nothing and leaves the destination untouched.
        let empty = Batch::default();
        let mut dst = blank_dst(4);
        Upload::default().write(&mut dst, 2, &empty);
        assert_eq!(take_upload(), 0);
        assert_eq!(unsafe { dst[2].assume_init_ref() }, &sentinel());
    }

    #[test]
    fn shuffled_history_matches_full_copy_oracle() {
        use crate::platform::checks::take_upload;
        let mut slots: [Upload; 5] = Default::default();
        let mut dsts: [Vec<MaybeUninit<Vertex>>; 5] = std::array::from_fn(|_| blank_dst(192));
        let mut batches: [Batch; 3] = Default::default();
        let mut seed = 42u64;
        let mut pick = |n: usize| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            (seed >> 32) as usize % n
        };
        let (mut full, mut partial, mut empty) = (0usize, 0usize, 0usize);
        for i in 0..50_000u32 {
            let b = &mut batches[pick(3)];
            if b.vertices().is_empty() || pick(80) == 0 {
                b.clear();
                b.triangles(&[[Vertex::default(); 3]; 48]).unwrap();
                b.retain();
            }
            let edge = b.mark().unwrap();
            for j in 0..=pick(6) {
                let start = pick(144);
                let end = start + pick(145 - start);
                for v in b.edit(start..end).unwrap() {
                    v.position = [i as f32, j as f32, 0.];
                }
            }
            if pick(16) == 0 {
                b.triangle([Vertex::default(); 3]).unwrap();
                b.retain();
                b.rewind(edge).unwrap();
                b.retain();
            }
            if pick(600) == 0 {
                b.upload.version = u32::MAX - 1;
            }
            let index = pick(5);
            let offset = if pick(12) == 0 { pick(48) } else { 0 };
            let len = b.vertices().len();
            slots[index].write(&mut dsts[index], offset, b);
            let copied = take_upload();
            if len == 0 || copied == 0 {
                empty += 1;
            } else if copied == len * 16 {
                full += 1;
            } else {
                partial += 1;
            }
            assert_matches(&dsts[index], offset, b, i, index as u32);
        }
        assert!(
            full > 0 && partial > 0 && empty > 0,
            "full {full} partial {partial} empty {empty}"
        );
    }
}
