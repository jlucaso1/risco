use super::{
    device::{Context, Result, check, create},
    ffi as vk,
    memory::{self, Buffer},
    pipeline::{self, Matrix, Pipelines},
};
use crate::{Color, Scene, Vertex};
use std::ptr::null;

#[derive(PartialEq, Clone, Copy)]
struct DrawKey {
    counts: [u32; 3],
    clear: Color,
    camera: [u32; 2],
}

pub(super) struct Frame {
    device: vk::Device,
    pub command: vk::CommandBuffer,
    pub acquired: vk::Semaphore,
    pub rendered: vk::Semaphore,
    pub fence: vk::Fence,
    color: vk::ImageView,
    framebuffer: vk::Framebuffer,
    upload: Buffer,
    recorded: Option<DrawKey>,
    #[cfg(test)]
    pub readback: Buffer,
    #[cfg(test)]
    image: vk::Image,
}

impl Frame {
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

    pub fn prepare(
        &mut self,
        ctx: &Context,
        pipes: &Pipelines,
        extent: vk::Extent2D,
        scene: &Scene,
    ) -> Result<()> {
        self.wait()?;
        let layers = [
            scene.background.vertices(),
            scene.world.vertices(),
            scene.overlay.vertices(),
        ];
        let total = layers.iter().map(|v| v.len()).sum::<usize>();
        if total > u32::MAX as usize {
            return Err("scene too large");
        }
        let bytes = total * size_of::<Vertex>();
        if bytes > self.upload.bytes {
            let capacity = bytes.checked_next_power_of_two().ok_or("scene too large")?;
            self.upload = Buffer::new(ctx, capacity, vk::BUFFER_USAGE_VERTEX_BUFFER_BIT)?;
            self.recorded = None;
        }
        // The image fence covers its last read. Coherent mappings become visible on submission.
        let mut dst = self.upload.data;
        for layer in layers {
            if !layer.is_empty() {
                let len = size_of_val(layer);
                unsafe {
                    std::ptr::copy_nonoverlapping(layer.as_ptr().cast::<u8>(), dst, len);
                    dst = dst.add(len);
                }
            }
        }
        let key = DrawKey {
            counts: layers.map(|v| v.len() as u32),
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

    fn record(
        &self,
        pipes: &Pipelines,
        extent: vk::Extent2D,
        scene: &Scene,
        key: DrawKey,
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
                let (pipeline, matrix) = if i == 1 {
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

impl Drop for Frame {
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
