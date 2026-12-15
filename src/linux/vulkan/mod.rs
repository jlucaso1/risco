mod device;
mod ffi;
mod frame;
mod memory;
mod pipeline;
#[cfg(test)]
mod readback;

use super::wayland::Connection;
use crate::Scene;
use device::{Context, Result, check, create, enumerate};
use ffi as vk;
use frame::Frame;
use memory::Depth;
use pipeline::Pipelines;
use std::{ffi::CStr, ptr::null};

pub(super) struct Gpu<'a> {
    // The chain must drop before its device, and the surface before the Wayland connection.
    chain: Chain,
    ctx: Context,
    window: &'a Connection,
}

impl<'a> Gpu<'a> {
    pub fn open(window: &'a Connection) -> Result<Self> {
        let mut ctx = Context::new([c"VK_KHR_surface", c"VK_KHR_wayland_surface"])?;
        let info = vk::WaylandSurfaceCreateInfo {
            display: window.display,
            surface: window.surface,
            ..Default::default()
        };
        ctx.surface =
            create(|out| unsafe { vk::create_wayland_surface(ctx.instance, &info, null(), out) })?;
        for physical in ctx.devices()? {
            if ctx.connect(physical)? {
                let chain = Chain::new(&ctx, window.size(), Default::default())?;
                return Ok(Self { chain, ctx, window });
            }
        }
        Err("no Vulkan graphics queue with Wayland presentation")
    }

    pub fn renderer(&self) -> &CStr {
        self.ctx.name()
    }

    pub fn render(&mut self, scene: &Scene) -> Result<()> {
        let size = self.window.size();
        for _ in 0..3 {
            if self.chain.size != size || self.chain.stale {
                self.chain = Chain::new(&self.ctx, size, self.chain.swapchain)?;
            }
            let mut index = 0;
            let acquired = unsafe {
                vk::acquire_next_image(
                    self.ctx.device,
                    self.chain.swapchain,
                    u64::MAX,
                    self.chain.spare,
                    Default::default(),
                    &mut index,
                )
            };
            match acquired {
                vk::ERROR_OUT_OF_DATE => {
                    self.chain.stale = true;
                    continue;
                }
                vk::SUBOPTIMAL => self.chain.stale = true,
                code => check(code)?,
            }
            self.chain.submit(&self.ctx, index, scene)?;
            let result = self.chain.present(self.ctx.queue, index);
            match result {
                vk::ERROR_OUT_OF_DATE => self.chain.stale = true,
                vk::SUBOPTIMAL => {
                    self.chain.stale = true;
                    return Ok(());
                }
                code => return check(code),
            }
        }
        Err("Vulkan surface stayed out of date")
    }
}

fn choose_format(formats: &[vk::SurfaceFormat]) -> Result<u32> {
    for format in [
        vk::FORMAT_A2R10G10B10_UNORM_PACK32,
        vk::FORMAT_A2B10G10R10_UNORM_PACK32,
        vk::FORMAT_B8G8R8A8_UNORM,
        vk::FORMAT_R8G8B8A8_UNORM,
    ] {
        if formats
            .iter()
            .any(|f| f.format == format && f.color_space == vk::COLOR_SPACE_SRGB_NONLINEAR)
        {
            return Ok(format);
        }
    }
    Err("no compatible UNORM presentation format")
}

// Leave the compositor an image to scan out while another becomes available.
fn image_count(min: u32, max: u32) -> u32 {
    let preferred = min.saturating_add(1);
    if max == 0 {
        preferred
    } else {
        preferred.min(max)
    }
}

fn config(
    ctx: &Context,
    size: [i32; 2],
    old_swapchain: vk::Swapchain,
) -> Result<vk::SwapchainCreateInfo> {
    let physical = ctx.physical;
    let surface = ctx.surface;
    let caps: vk::SurfaceCapabilities = create(|out| unsafe {
        vk::get_physical_device_surface_capabilities(physical, surface, out)
    })?;
    let formats = enumerate(|n, p| unsafe {
        vk::get_physical_device_surface_formats(physical, surface, n, p)
    })?;
    let modes = enumerate(|n, p| unsafe {
        vk::get_physical_device_surface_present_modes(physical, surface, n, p)
    })?;
    let image_format = choose_format(&formats)?;
    let image_extent = if caps.current_extent.width == u32::MAX {
        vk::Extent2D {
            width: (size[0] as u32).clamp(caps.min_image_extent.width, caps.max_image_extent.width),
            height: (size[1] as u32)
                .clamp(caps.min_image_extent.height, caps.max_image_extent.height),
        }
    } else {
        caps.current_extent
    };
    let composite_alpha = [
        vk::COMPOSITE_ALPHA_OPAQUE_BIT,
        vk::COMPOSITE_ALPHA_PRE_MULTIPLIED_BIT,
    ]
    .into_iter()
    .find(|bit| caps.supported_composite_alpha & bit != 0)
    .ok_or("unsupported Wayland alpha mode")?;
    let image_usage = vk::IMAGE_USAGE_COLOR_ATTACHMENT_BIT;
    #[cfg(test)]
    let image_usage = image_usage | vk::IMAGE_USAGE_TRANSFER_SRC_BIT;
    if caps.supported_usage_flags & image_usage != image_usage {
        return Err("unsupported swapchain usage");
    }
    let present_mode = if modes.contains(&vk::PRESENT_MODE_MAILBOX) {
        vk::PRESENT_MODE_MAILBOX
    } else {
        vk::PRESENT_MODE_FIFO
    };
    Ok(vk::SwapchainCreateInfo {
        surface,
        min_image_count: image_count(caps.min_image_count, caps.max_image_count),
        image_format,
        image_color_space: vk::COLOR_SPACE_SRGB_NONLINEAR,
        image_extent,
        image_array_layers: 1,
        image_usage,
        pre_transform: caps.current_transform,
        composite_alpha,
        present_mode,
        clipped: 1,
        old_swapchain,
        ..Default::default()
    })
}

struct Chain {
    device: vk::Device,
    swapchain: vk::Swapchain,
    pool: vk::CommandPool,
    spare: vk::Semaphore,
    frames: Vec<Frame>,
    depth: Depth,
    pipes: Pipelines,
    size: [i32; 2],
    extent: vk::Extent2D,
    stale: bool,
    #[cfg(test)]
    format: u32,
    #[cfg(test)]
    last: usize,
}

impl Chain {
    fn new(ctx: &Context, size: [i32; 2], old: vk::Swapchain) -> Result<Self> {
        let info = config(ctx, size, old)?;
        let extent = info.image_extent;
        let device = ctx.device;
        let mut chain = Self {
            device,
            size,
            extent,
            swapchain: Default::default(),
            pool: Default::default(),
            spare: Default::default(),
            frames: Vec::new(),
            depth: Default::default(),
            pipes: Default::default(),
            stale: false,
            #[cfg(test)]
            format: info.image_format,
            #[cfg(test)]
            last: 0,
        };
        chain.swapchain =
            create(|out| unsafe { vk::create_swapchain(device, &info, null(), out) })?;
        let images =
            enumerate(|n, p| unsafe { vk::get_swapchain_images(device, chain.swapchain, n, p) })?;
        chain.pipes = Pipelines::new(device, info.image_format, extent)?;
        chain.depth = Depth::new(ctx, extent)?;
        let pool = vk::CommandPoolCreateInfo {
            queue_family_index: ctx.family,
            flags: vk::COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT,
            ..Default::default()
        };
        chain.pool = create(|out| unsafe { vk::create_command_pool(device, &pool, null(), out) })?;
        chain.spare = create(|out| unsafe {
            vk::create_semaphore(device, &Default::default(), null(), out)
        })?;
        chain.frames.reserve_exact(images.len());
        for image in images {
            chain.frames.push(Frame::new(
                ctx,
                chain.pool,
                chain.pipes.pass,
                extent,
                image,
                info.image_format,
                chain.depth.view,
            )?);
        }
        Ok(chain)
    }

    fn submit(&mut self, ctx: &Context, index: u32, scene: &Scene) -> Result<()> {
        let frame = &mut self.frames[index as usize];
        frame.prepare(ctx, &self.pipes, self.extent, scene)?;
        // Acquisition chooses the image. Its previous submission fence proves that
        // the old wait semaphore has been consumed and can be the next spare.
        std::mem::swap(&mut self.spare, &mut frame.acquired);
        let info = vk::SubmitInfo {
            wait_semaphore_count: 1,
            p_wait_semaphores: &frame.acquired,
            p_wait_dst_stage_mask: &vk::PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT,
            command_buffer_count: 1,
            p_command_buffers: &frame.command,
            signal_semaphore_count: 1,
            p_signal_semaphores: &frame.rendered,
            ..Default::default()
        };
        #[cfg(test)]
        {
            self.last = index as usize;
        }
        unsafe {
            check(vk::reset_fences(ctx.device, 1, &frame.fence))?;
            check(vk::queue_submit(ctx.queue, 1, &info, frame.fence))
        }
    }

    fn present(&self, queue: vk::Queue, index: u32) -> i32 {
        let info = vk::PresentInfo {
            wait_semaphore_count: 1,
            p_wait_semaphores: &self.frames[index as usize].rendered,
            swapchain_count: 1,
            p_swapchains: &self.swapchain,
            p_image_indices: &index,
            ..Default::default()
        };
        unsafe { vk::queue_present(queue, &info) }
    }
}

impl Drop for Chain {
    fn drop(&mut self) {
        if self.device.0.is_null() {
            return;
        }
        unsafe {
            vk::device_wait_idle(self.device);
            vk::destroy_command_pool(self.device, self.pool, null());
            self.frames.clear();
            vk::destroy_semaphore(self.device, self.spare, null());
            vk::destroy_swapchain(self.device, self.swapchain, null());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Vertex;

    #[test]
    fn respect_image_limits() {
        assert_eq!(image_count(4, 0), 5);
        assert_eq!(image_count(2, 2), 2);
        assert_eq!(image_count(2, 4), 3);
    }

    #[test]
    fn clip_coordinates() {
        let matrix = pipeline::screen([800, 520]);
        assert_eq!(matrix[3], [-1., -1., 0.5, 1.]);
        assert!((matrix[1][1] * 520. - 2.).abs() < 1e-6);
        let m = pipeline::perspective([800, 520], crate::Camera::default());
        for (z, wanted) in [(5., 0.), (-58., 1.)] {
            let clip_z = z * m[2][2] + m[3][2];
            let clip_w = z * m[2][3] + m[3][3];
            assert!((clip_z / clip_w - wanted).abs() < 1e-6);
        }
    }

    #[test]
    #[ignore = "requires a Wayland compositor and a Vulkan device"]
    fn present_and_read_back() -> Result<()> {
        Connection::with_window(c"Vulkan test", [320, 240], |window| {
            let mut gpu = Gpu::open(window)?;
            let mut scene = Scene::default();
            for i in 0..30 {
                if i == 15 {
                    window.resize_for_test([416, 272]);
                }
                let [w, h] = window.size().map(|n| n as f32);
                scene.reset();
                scene.clear = [0, 0, 255, 255];
                scene.camera.distance = if i >= 20 { 100. } else { 6. };
                let expected = match i % 5 {
                    0 => [0, 0, 255],
                    1 => {
                        for (z, color) in [(1., [255, 0, 0, 255]), (-1., [0, 0, 0, 255])] {
                            scene.world.triangle(
                                [[-1., -1., z], [1., -1., z], [0., 1., z]]
                                    .map(|p| Vertex::new(p, color)),
                            );
                        }
                        if i >= 20 { [0, 0, 255] } else { [255, 0, 0] }
                    }
                    2 => {
                        scene.background.rect(0., 0., w, h, [0, 255, 0, 255]);
                        scene.overlay.rect(0., 0., w, h, [255, 0, 0, 128]);
                        [128, 127, 0]
                    }
                    _ => {
                        let c = if i % 5 == 3 { [255, 0, 0] } else { [0, 255, 0] };
                        scene.overlay.rect(0., 0., w, h, [c[0], c[1], c[2], 255]);
                        c
                    }
                };
                if i == 10 {
                    gpu.chain.stale = true;
                }
                window.request_frame()?;
                gpu.render(&scene)?;
                assert_eq!(gpu.chain.size, window.size());
                let bytes = gpu.pixels()?;
                let center = (gpu.chain.extent.height / 2 * gpu.chain.extent.width
                    + gpu.chain.extent.width / 2) as usize
                    * 4;
                for (a, b) in bytes[center..center + 3].iter().zip(expected) {
                    assert!(a.abs_diff(b) <= 1, "frame {i}: {a} vs {b}");
                }
                assert!(window.next(true)?.is_some());
            }
            Ok(())
        })
    }
}
