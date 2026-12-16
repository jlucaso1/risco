use super::{
    device::{Context, Result, check, create},
    ffi as vk,
    memory::{self, Buffer},
    pipeline::{self, Matrix, Pipelines},
};
use crate::{Batch, Color, Composition, Error, Layer, Vertex};
use std::{mem::MaybeUninit, num::NonZeroUsize, ptr::null};

#[derive(PartialEq, Clone, Copy)]
struct DrawKey<const N: usize> {
    counts: [u32; N],
    world: [bool; N],
    clear: Color,
    camera: [u32; 2],
}

#[derive(Default)]
pub(crate) struct RetainedUpload {
    version: u32,
    floor: u32,
    edits: [std::ops::Range<u32>; 2],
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
            edits: [0..0, 0..0],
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

    #[cold]
    fn shift(&mut self, next: std::ops::Range<u32>) {
        // A slot older than the discarded history must receive the full batch.
        if !self.edits[1].is_empty() && self.edits[1] != next {
            self.floor = self.version - 2;
        }
        self.edits[1] = std::mem::replace(&mut self.edits[0], next);
    }
}

#[derive(Default)]
struct Upload {
    id: Option<NonZeroUsize>,
    offset: u32,
    version: u32,
}

impl Upload {
    #[inline(never)]
    fn write(&mut self, dst: &mut [MaybeUninit<Vertex>], offset: usize, batch: &Batch) {
        let vertices = batch.vertices();
        let mut copy = |range: std::ops::Range<usize>| {
            #[cfg(test)]
            crate::linux::checks::upload(range.len());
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
            let [a, b] = &r.edits;
            let mut span = a.clone();
            if !b.is_empty() && self.version + 1 < r.version {
                if a.end < b.start || b.end < a.start {
                    copy(b.start as usize..b.end as usize);
                } else {
                    span = a.start.min(b.start)..a.end.max(b.end);
                }
            }
            copy(span.start as usize..span.end as usize);
        }
        self.id = id;
        self.offset = offset as u32;
        self.version = r.version;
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
    upload: Buffer,
    recorded: Option<DrawKey<N>>,
    uploaded: [Upload; N],
    #[cfg(test)]
    pub readback: Buffer,
    #[cfg(test)]
    image: vk::Image,
}

impl<const N: usize> Frame<N> {
    pub fn new(
        ctx: &Context,
        pool: vk::CommandPool,
        pass: vk::RenderPass,
        extent: vk::Extent2D,
        image: vk::Image,
        format: u32,
        depth: vk::ImageView,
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
            upload: Default::default(),
            recorded: None,
            uploaded: std::array::from_fn(|_| Upload::default()),
            #[cfg(test)]
            readback: Default::default(),
            #[cfg(test)]
            image,
        };
        frame.color = memory::view(device, image, format, vk::IMAGE_ASPECT_COLOR_BIT)?;
        let views = [frame.color, depth];
        let fb = vk::FramebufferCreateInfo {
            render_pass: pass,
            attachment_count: 2,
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
        #[cfg(test)]
        {
            frame.readback = Buffer::new(
                ctx,
                extent.width as usize * extent.height as usize * 4,
                vk::BUFFER_USAGE_TRANSFER_DST_BIT,
            )?;
        }
        Ok(frame)
    }

    pub fn wait(&self) -> Result<()> {
        match unsafe { vk::get_fence_status(self.device, self.fence) } {
            vk::NOT_READY => {
                check(unsafe { vk::wait_for_fences(self.device, 1, &self.fence, 1, u64::MAX) })
            }
            code => check(code),
        }
    }

    #[inline(always)]
    pub fn prepare(
        &mut self,
        ctx: &Context,
        pipes: &Pipelines,
        extent: vk::Extent2D,
        scene: &Composition<'_, N>,
    ) -> Result<()> {
        self.wait()?;
        let counts = scene
            .layers
            .map(|layer| layer.batch().map_or(0, |b| b.vertices().len()));
        let total = counts
            .iter()
            .try_fold(0usize, |n, &len| n.checked_add(len))
            .filter(|&n| n <= u32::MAX as usize)
            .ok_or(Error::CapacityOverflow)?;
        let bytes = total * size_of::<Vertex>();
        if bytes > self.upload.bytes {
            let capacity = bytes
                .checked_next_power_of_two()
                .ok_or(Error::CapacityOverflow)?;
            #[cfg(test)]
            crate::linux::checks::allocated(capacity);
            self.upload = Buffer::new(ctx, capacity, vk::BUFFER_USAGE_VERTEX_BUFFER_BIT)?;
            self.recorded = None;
            self.uploaded = std::array::from_fn(|_| Upload::default());
        }
        if total != 0 {
            // SAFETY: The image fence has completed, the offset-zero mapping is
            // aligned for Vertex, and its capacity covers the complete draw list.
            let dst = unsafe {
                std::slice::from_raw_parts_mut(
                    self.upload.data.cast::<MaybeUninit<Vertex>>(),
                    total,
                )
            };
            let mut offset = 0;
            for (slot, layer) in self.uploaded.iter_mut().zip(scene.layers) {
                if let Some(batch) = layer.batch() {
                    slot.write(dst, offset, batch);
                    offset += batch.vertices().len();
                } else {
                    *slot = Upload::default();
                }
            }
        }
        let key = DrawKey {
            counts: counts.map(|n| n as u32),
            world: scene.layers.map(|l| matches!(l, Layer::World(_))),
            clear: scene.clear,
            camera: [
                scene.camera.distance.to_bits(),
                scene.camera.pitch_degrees.to_bits(),
            ],
        };
        if self.recorded != Some(key) {
            self.record(pipes, extent, scene, key)?;
            self.recorded = Some(key);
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
    ) -> Result<()> {
        let clear = [key.clear.map(|c| c as f32 / 255.), [1., 0., 0., 0.]];
        let begin = vk::RenderPassBeginInfo {
            render_pass: pipes.pass,
            framebuffer: self.framebuffer,
            render_area: vk::Rect2D {
                extent,
                ..Default::default()
            },
            clear_value_count: 2,
            p_clear_values: clear.as_ptr(),
            ..Default::default()
        };
        let cmd = self.command;
        let size = [extent.width as i32, extent.height as i32];
        let flat = pipeline::screen(size);
        let world = pipeline::perspective(size, scene.camera);
        unsafe {
            check(vk::begin_command_buffer(cmd, &Default::default()))?;
            vk::cmd_begin_render_pass(cmd, &begin, vk::SUBPASS_CONTENTS_INLINE);
            if !self.upload.handle.0.is_null() {
                vk::cmd_bind_vertex_buffers(cmd, 0, 1, &self.upload.handle, &0);
            }
            let mut first = 0;
            for (i, count) in key.counts.into_iter().enumerate() {
                if count == 0 {
                    continue;
                }
                let (pipeline, matrix) = if key.world[i] {
                    (pipes.world, &world)
                } else {
                    (pipes.flat, &flat)
                };
                vk::cmd_bind_pipeline(cmd, vk::PIPELINE_BIND_POINT_GRAPHICS, pipeline);
                vk::cmd_push_constants(
                    cmd,
                    pipes.layout,
                    vk::SHADER_STAGE_VERTEX_BIT,
                    0,
                    size_of::<Matrix>() as u32,
                    std::ptr::from_ref(matrix).cast(),
                );
                #[cfg(test)]
                crate::linux::checks::draw(count as usize);
                vk::cmd_draw(cmd, count, 1, first, 0);
                first += count;
            }
            vk::cmd_end_render_pass(cmd);
            #[cfg(test)]
            super::readback::record(cmd, self.image, extent, self.readback.handle);
            check(vk::end_command_buffer(cmd))
        }
    }
}

impl<const N: usize> Drop for Frame<N> {
    fn drop(&mut self) {
        if self.device.0.is_null() {
            return;
        }
        unsafe {
            vk::destroy_semaphore(self.device, self.acquired, null());
            vk::destroy_semaphore(self.device, self.rendered, null());
            vk::destroy_fence(self.device, self.fence, null());
            vk::destroy_framebuffer(self.device, self.framebuffer, null());
            vk::destroy_image_view(self.device, self.color, null());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(crate::linux::checks::take_upload(), 96);
        first.write(&mut a, 0, &batch);
        assert_eq!(crate::linux::checks::take_upload(), 0);
        second.write(&mut b, 0, &batch);
        assert_eq!(crate::linux::checks::take_upload(), 96);
        batch.edit(1..2).unwrap()[0].color = [1; 4];
        first.write(&mut a, 0, &batch);
        assert_eq!(crate::linux::checks::take_upload(), 16);
        batch.edit(4..5).unwrap()[0].color = [2; 4];
        batch.retain();
        second.write(&mut b, 0, &batch);
        assert_eq!(crate::linux::checks::take_upload(), 32);
        assert_eq!(batch.upload.edits, [4..5, 1..2]);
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
        assert!(batch.upload.edits[0].is_empty());
        batch.edit(8..9).unwrap()[0].color = [7; 4];
        second.write(&mut b, 0, &batch);
        assert_eq!(read(&b[..9]), batch.vertices());
        second = Upload::default();
        b.fill(blank);
        second.write(&mut b, 0, &batch);
        assert_eq!(read(&b[..9]), batch.vertices());
    }

    #[test]
    fn distant_edits_and_stale_images() {
        use crate::linux::checks::take_upload;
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
        assert_eq!(take_upload(), 100002 * 16);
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
}
