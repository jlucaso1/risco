// Seven device-owned types repeat one guard: a null device means
// construction never finished, so nothing exists to destroy. The
// macro generates the drop method with that guard around the body
// written at each site. The receiver token travels with the body so
// both keep one hygiene context.
macro_rules! drop_on_device {
    ($self_:tt, $device:ident, { $($body:tt)* }) => {
        fn drop(&mut $self_) {
            if $self_.$device.0.is_null() {
                return;
            }
            unsafe {
                $($body)*
            }
        }
    };
}

// The standalone probe also includes device.rs and ffi.rs, but always
// uses the system loader. Only the host-only library omits these imports.
#[cfg(all(feature = "window", not(target_os = "macos")))]
macro_rules! linked {
    (@fallback $call:expr) => { return $call };
    ($($tokens:tt)*) => { $($tokens)* };
}
#[cfg(any(not(feature = "window"), target_os = "macos"))]
macro_rules! linked {
    (@fallback $call:expr) => {
        unreachable!("missing host dispatch scope")
    };
    ($($tokens:tt)*) => {};
}

mod device;
#[cfg(all(test, feature = "window", not(target_os = "macos")))]
mod evidence;
pub(super) mod ffi;
mod frame;
mod memory;
mod pipeline;
#[cfg(all(test, feature = "window", not(target_os = "macos")))]
mod readback;
#[cfg(feature = "textures")]
mod texture;

#[cfg(all(feature = "window", not(target_os = "macos")))]
use super::Connection;

#[derive(Clone, Copy)]
enum Target<'a> {
    #[cfg(all(feature = "window", not(target_os = "macos")))]
    Native(&'a Connection),
    #[cfg(feature = "vulkan-host")]
    Host(&'a super::VulkanTarget),
}
impl Target<'_> {
    fn size(self) -> [i32; 2] {
        match self {
            #[cfg(all(feature = "window", not(target_os = "macos")))]
            Self::Native(window) => window.size(),
            #[cfg(feature = "vulkan-host")]
            Self::Host(window) => window.size(),
        }
    }
    fn note_presented(self) {
        #[cfg(all(feature = "window", not(target_os = "macos")))]
        match self {
            Self::Native(window) => window.note_presented(),
            #[cfg(feature = "vulkan-host")]
            Self::Host(_) => {}
        }
    }
}
#[cfg(all(test, feature = "window", not(target_os = "macos")))]
use crate::platform::checks::profile::Phase;
use crate::{Composition, Error};
use device::{Context, Result, check, create, enumerate};
use ffi as vk;
pub(crate) use frame::RetainedUpload;
use frame::{Frame, FrameBuffers};
use memory::Depth;
pub(super) use pipeline::Attachments;
use pipeline::Pipelines;
use std::{ffi::CStr, ptr::null};

pub(super) struct Gpu<'a, const N: usize = 3> {
    // The chain and textures must drop before the device, and the surface
    // before the platform connection.
    chain: Chain<N>,
    pipes: Pipelines,
    #[cfg(feature = "textures")]
    textures: texture::TextureStore,
    ctx: Context,
    unlocked: bool,
    /// Reused conversion storage for damage rectangles, kept
    /// here so a swapchain recreation keeps the allocation.
    /// Bounded by the rectangle cap in `present_rects`.
    #[cfg(feature = "vulkan-damage")]
    damage_rects: Vec<vk::RectLayer>,
    window: Target<'a>,
    #[cfg(all(test, feature = "window", not(target_os = "macos")))]
    fail_next: Option<Error>,
}

#[cfg(all(feature = "window", not(target_os = "macos")))]
fn create_surface(ctx: &Context, window: &Connection) -> Result<vk::Surface> {
    #[cfg(target_os = "linux")]
    {
        let info = vk::WaylandSurfaceCreateInfo {
            display: window.display,
            surface: window.surface,
            ..Default::default()
        };
        create(|out| unsafe { vk::create_wayland_surface(ctx.instance, &info, null(), out) })
    }
    #[cfg(target_os = "windows")]
    {
        let info = vk::Win32SurfaceCreateInfo {
            hinstance: window.hinstance,
            hwnd: window.hwnd,
            ..Default::default()
        };
        create(|out| unsafe { vk::create_win32_surface(ctx.instance, &info, null(), out) })
    }
}

impl<'a, const N: usize> Gpu<'a, N> {
    #[cfg(feature = "vulkan-host")]
    pub fn open_host(window: &'a super::VulkanTarget, attachments: Attachments) -> Result<Self> {
        let mut ctx = Context::host(vk::Instance(window.instance), vk::Surface(window.surface));
        for physical in ctx.devices()? {
            if ctx.connect(physical)? {
                return Self::finish(Target::Host(window), ctx, true, attachments);
            }
        }
        Err(Error::NoDevice)
    }

    #[cfg(all(feature = "window", not(target_os = "macos")))]
    pub fn open(window: &'a Connection) -> Result<Self> {
        #[cfg(target_os = "windows")]
        let surface_ext = c"VK_KHR_win32_surface";
        #[cfg(target_os = "linux")]
        let surface_ext = c"VK_KHR_wayland_surface";
        let mut ctx = Context::new([c"VK_KHR_surface", surface_ext])?;
        ctx.surface = create_surface(&ctx, window)?;
        for physical in ctx.devices()? {
            if ctx.connect(physical)? {
                return Self::finish(
                    Target::Native(window),
                    ctx,
                    window.pacing() == super::Pacing::Unlocked,
                    Attachments::ColorDepth,
                );
            }
        }
        Err(Error::NoDevice)
    }

    /// Renderer over host-owned Vulkan handles on a host window. The
    /// swapchain, pipelines and buffers stay owned here and drop
    /// before the borrowed context releases nothing.
    #[cfg(all(feature = "embed", not(target_os = "macos")))]
    pub fn open_borrowed(
        window: &'a Connection,
        vulkan: &super::BorrowedVulkan<'_>,
    ) -> Result<Self> {
        let ctx = device::Context::borrowed(
            vk::Instance(vulkan.instance),
            vk::PhysicalDevice(vulkan.physical),
            vk::Device(vulkan.device),
            vk::Surface(vulkan.surface),
            vulkan.queue_family,
            vk::Queue(vulkan.queue),
        )?;
        Self::finish(Target::Native(window), ctx, false, Attachments::ColorDepth)
    }

    fn finish(
        window: Target<'a>,
        ctx: Context,
        unlocked: bool,
        attachments: Attachments,
    ) -> Result<Self> {
        #[cfg(feature = "textures")]
        let textures = texture::TextureStore::new(&ctx)?;
        let mut pipes = Pipelines::empty(attachments);
        let chain = Chain::new(
            &ctx,
            window.size(),
            Default::default(),
            &mut pipes,
            &mut [],
            unlocked,
            #[cfg(feature = "textures")]
            textures.set_layout(),
        )?;
        Ok(Self {
            chain,
            pipes,
            #[cfg(feature = "textures")]
            textures,
            ctx,
            unlocked,
            #[cfg(feature = "vulkan-damage")]
            damage_rects: Vec::new(),
            window,
            #[cfg(all(test, feature = "window", not(target_os = "macos")))]
            fail_next: None,
        })
    }

    #[cfg(feature = "vulkan-host")]
    pub(super) fn attachments(&self) -> Attachments {
        self.pipes.attachments
    }

    pub fn renderer(&self) -> &CStr {
        self.ctx.name()
    }

    /// Whether this device blends non-source-over batches. False
    /// without the `blend-gpu` feature, on a device without the
    /// advanced blend extension and coherent operations, on
    /// borrowed host handles whose enablement cannot be queried,
    /// and on a surface offering only A2 formats, whose two alpha
    /// bits cannot carry the backdrop coverage advanced blending
    /// recovers the straight backdrop color from.
    #[cfg(feature = "blend")]
    pub fn advanced_blend(&self) -> bool {
        #[cfg(feature = "blend-gpu")]
        {
            self.ctx.advanced_blend && format_blends_advanced(self.chain.format)
        }
        #[cfg(not(feature = "blend-gpu"))]
        {
            false
        }
    }

    #[cfg(all(test, feature = "window", not(target_os = "macos")))]
    pub(super) fn fail_next(&mut self, error: Error) {
        self.fail_next = Some(error);
    }

    pub fn render(
        &mut self,
        scene: &Composition<'_, N>,
        #[cfg(feature = "vulkan-damage")] damage: Option<&[super::DamageRect]>,
    ) -> Result<()> {
        #[cfg(all(test, feature = "window", not(target_os = "macos")))]
        if let Some(error) = self.fail_next.take() {
            return Err(error);
        }
        #[cfg(feature = "mesh3d")]
        super::validate_mesh_layers(scene)?;
        let uses_camera = scene.layers.iter().any(|layer| match layer {
            crate::Layer::World(b) => !b.vertices().is_empty(),
            #[cfg(feature = "textures")]
            crate::Layer::TexturedWorld(b) => !b.vertices().is_empty(),
            #[cfg(feature = "mesh3d")]
            crate::Layer::IndexedWorld(mesh, instances, None) => {
                !instances.is_empty() && !mesh.indices().is_empty()
            }
            _ => false,
        });
        if uses_camera {
            scene.camera.validate()?;
        }
        #[cfg(feature = "textures")]
        self.validate_textures(scene)?;
        let size = self.window.size();
        if size[0] <= 0 || size[1] <= 0 {
            return Err(Error::InvalidWindow);
        }
        for _ in 0..3 {
            if self.chain.size != size || self.chain.stale {
                self.chain = Chain::new(
                    &self.ctx,
                    size,
                    self.chain.swapchain,
                    &mut self.pipes,
                    &mut self.chain.frames,
                    self.unlocked,
                    #[cfg(feature = "textures")]
                    self.textures.set_layout(),
                )?;
            }
            let mut index = 0;
            #[cfg(all(test, feature = "window", not(target_os = "macos")))]
            crate::platform::checks::profile::profile_begin(Phase::Acquire);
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
            #[cfg(all(test, feature = "window", not(target_os = "macos")))]
            crate::platform::checks::profile::profile_end(Phase::Acquire);
            match acquired {
                vk::ERROR_OUT_OF_DATE => {
                    self.chain.stale = true;
                    continue;
                }
                vk::SUBOPTIMAL => self.chain.stale = true,
                code => check(code)?,
            }
            self.chain.submit(
                &self.ctx,
                &mut self.pipes,
                index,
                scene,
                uses_camera,
                #[cfg(feature = "textures")]
                &self.textures,
            )?;
            #[cfg(all(test, feature = "window", not(target_os = "macos")))]
            crate::platform::checks::profile::profile_begin(Phase::Present);
            let result = self.chain.present(
                self.ctx.queue,
                index,
                #[cfg(feature = "vulkan-damage")]
                damage,
                #[cfg(feature = "vulkan-damage")]
                &mut self.damage_rects,
                #[cfg(feature = "vulkan-damage")]
                self.ctx.incremental_present,
            );
            #[cfg(all(test, feature = "window", not(target_os = "macos")))]
            crate::platform::checks::profile::profile_end(Phase::Present);
            match result {
                vk::ERROR_OUT_OF_DATE => self.chain.stale = true,
                vk::SUBOPTIMAL => {
                    self.chain.stale = true;
                    self.window.note_presented();
                    return Ok(());
                }
                code => {
                    let presented = check(code);
                    if presented.is_ok() {
                        self.window.note_presented();
                    }
                    return presented;
                }
            }
        }
        Err(Error::OutOfDate)
    }
}

/// A lender context the way `open` builds one, for the
/// borrowed-path check. The check hands its handles to guest
/// renderers one at a time, which is the single-surface use a
/// borrowing host makes.
#[cfg(all(test, feature = "embed", not(target_os = "macos")))]
pub(super) struct Lender(device::Context);

#[cfg(all(test, feature = "embed", not(target_os = "macos")))]
impl Lender {
    pub(super) fn borrowed(&self) -> super::BorrowedVulkan<'_> {
        super::BorrowedVulkan {
            instance: self.0.instance.0,
            physical: self.0.physical.0,
            device: self.0.device.0,
            queue: self.0.queue.0,
            queue_family: self.0.family,
            surface: self.0.surface.0,
            _borrow: std::marker::PhantomData,
        }
    }
}

#[cfg(all(test, feature = "embed", not(target_os = "macos")))]
pub(super) fn lender(window: &Connection) -> Result<Lender> {
    #[cfg(target_os = "windows")]
    let surface_ext = c"VK_KHR_win32_surface";
    #[cfg(target_os = "linux")]
    let surface_ext = c"VK_KHR_wayland_surface";
    let mut ctx = device::Context::new([c"VK_KHR_surface", surface_ext])?;
    ctx.surface = create_surface(&ctx, window)?;
    for physical in ctx.devices()? {
        if ctx.connect(physical)? {
            return Ok(Lender(ctx));
        }
    }
    Err(Error::NoDevice)
}

/// Present mode for one window. Mailbox wins in both pacings: it
/// shows the newest finished frame and never tears. Unlocked
/// pacing, whose whole point is running ahead of refresh, falls
/// back to immediate presentation when mailbox is not offered,
/// because FIFO there would pace acquisition at refresh and
/// defeat the choice. Immediate can tear. Compositor pacing never
/// selects it, so a tearing mode is always an explicit opt-in.
/// FIFO is guaranteed by the specification, so it stays the last
/// resort even for a mode list that omits it.
fn choose_present_mode(modes: &[u32], unlocked: bool) -> u32 {
    if modes.contains(&vk::PRESENT_MODE_MAILBOX) {
        vk::PRESENT_MODE_MAILBOX
    } else if unlocked && modes.contains(&vk::PRESENT_MODE_IMMEDIATE) {
        vk::PRESENT_MODE_IMMEDIATE
    } else {
        vk::PRESENT_MODE_FIFO
    }
}

/// Whether a swapchain format carries enough alpha precision for
/// advanced blending to recover the straight backdrop color.
#[cfg(feature = "blend-gpu")]
fn format_blends_advanced(format: u32) -> bool {
    matches!(
        format,
        vk::FORMAT_B8G8R8A8_UNORM | vk::FORMAT_R8G8B8A8_UNORM
    )
}

fn choose_format(formats: &[vk::SurfaceFormat], eight_bit_first: bool) -> Result<u32> {
    // A CPU rasterizer packs and blends every fragment itself, so the
    // smoother 10-bit gradient costs real time there. Advanced
    // blending recovers the straight backdrop color from the stored
    // premultiplied color and alpha, which the two alpha bits of the
    // A2 formats quantize past use, so a device that blends that way
    // also takes the 8-bit alpha formats first. Other hardware
    // stores 10 bits in the ROPs for free, so keep the depth there.
    let order: [u32; 4] = if eight_bit_first {
        [
            vk::FORMAT_B8G8R8A8_UNORM,
            vk::FORMAT_R8G8B8A8_UNORM,
            vk::FORMAT_A2R10G10B10_UNORM_PACK32,
            vk::FORMAT_A2B10G10R10_UNORM_PACK32,
        ]
    } else {
        [
            vk::FORMAT_A2R10G10B10_UNORM_PACK32,
            vk::FORMAT_A2B10G10R10_UNORM_PACK32,
            vk::FORMAT_B8G8R8A8_UNORM,
            vk::FORMAT_R8G8B8A8_UNORM,
        ]
    };
    for format in order {
        if formats
            .iter()
            .any(|f| f.format == format && f.color_space == vk::COLOR_SPACE_SRGB_NONLINEAR)
        {
            return Ok(format);
        }
    }
    Err(Error::UnsupportedFormat)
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

fn swapchain_extent(
    caps: &vk::SurfaceCapabilities,
    size: [i32; 2],
    device_limit: u32,
) -> Option<vk::Extent2D> {
    let extent = if caps.current_extent.width == u32::MAX {
        if size[0] <= 0 || size[1] <= 0 {
            return None;
        }
        let max_width = caps.max_image_extent.width.min(device_limit);
        let max_height = caps.max_image_extent.height.min(device_limit);
        if caps.min_image_extent.width > max_width || caps.min_image_extent.height > max_height {
            return None;
        }
        vk::Extent2D {
            width: (size[0] as u32).clamp(caps.min_image_extent.width, max_width),
            height: (size[1] as u32).clamp(caps.min_image_extent.height, max_height),
        }
    } else {
        caps.current_extent
    };
    (extent.width > 0
        && extent.height > 0
        && extent.width <= device_limit
        && extent.height <= device_limit)
        .then_some(extent)
}

fn config(
    ctx: &Context,
    size: [i32; 2],
    old_swapchain: vk::Swapchain,
    unlocked: bool,
) -> Result<vk::SwapchainCreateInfo> {
    let physical = ctx.physical;
    let surface = ctx.surface;
    let caps: vk::SurfaceCapabilities;
    let formats;
    let modes;
    // SAFETY: physical and surface are the connected context's live
    // handles, and every local outlives its call.
    unsafe {
        caps = create(|out| vk::get_physical_device_surface_capabilities(physical, surface, out))?;
        formats =
            enumerate(|n, p| vk::get_physical_device_surface_formats(physical, surface, n, p))?;
        modes = enumerate(|n, p| {
            vk::get_physical_device_surface_present_modes(physical, surface, n, p)
        })?;
    }
    let eight_bit_first = ctx.properties.device_type == vk::PHYSICAL_DEVICE_TYPE_CPU || {
        #[cfg(feature = "blend-gpu")]
        {
            ctx.advanced_blend
        }
        #[cfg(not(feature = "blend-gpu"))]
        {
            false
        }
    };
    let image_format = choose_format(&formats, eight_bit_first)?;
    let image_extent =
        swapchain_extent(&caps, size, ctx.max_image_dimension_2d()).ok_or(Error::OutOfDate)?;
    // The framebuffer holds premultiplied color, so tell the
    // compositor to treat it that way when the surface allows it.
    let composite_alpha = [
        vk::COMPOSITE_ALPHA_PRE_MULTIPLIED_BIT,
        vk::COMPOSITE_ALPHA_OPAQUE_BIT,
    ]
    .into_iter()
    .find(|bit| caps.supported_composite_alpha & bit != 0)
    .ok_or(Error::UnsupportedFormat)?;
    let image_usage = vk::IMAGE_USAGE_COLOR_ATTACHMENT_BIT;
    #[cfg(all(test, feature = "window", not(target_os = "macos")))]
    let image_usage = image_usage | vk::IMAGE_USAGE_TRANSFER_SRC_BIT;
    if caps.supported_usage_flags & image_usage != image_usage {
        return Err(Error::UnsupportedFormat);
    }
    let present_mode = choose_present_mode(&modes, unlocked);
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

/// Convert caller damage into present rectangles in `scratch`,
/// clamped to the swapchain extent. Returns whether `scratch`
/// holds a region to chain. Empty damage, and rectangles that
/// clamp to nothing, return `false` for a whole-frame present:
/// the extension encodes zero rectangles as the whole image,
/// so empty damage cannot be named there. More than 64
/// surviving rectangles collapse to their bounding box, which
/// bounds the retained scratch at 64 rectangles and only ever
/// over-damages.
#[cfg(feature = "vulkan-damage")]
fn present_rects(
    scratch: &mut Vec<vk::RectLayer>,
    rects: &[super::DamageRect],
    extent: vk::Extent2D,
) -> bool {
    const MAX_RECTS: usize = 64;
    scratch.clear();
    // Rectangle offsets are signed. An extent past that range
    // cannot name its far edge, so present it whole instead of
    // narrowing an offset.
    if extent.width > i32::MAX as u32 || extent.height > i32::MAX as u32 {
        return false;
    }
    let mut bounds: Option<[u32; 4]> = None;
    let mut overflow = false;
    for rect in rects {
        let Some(rect) = rect.clamped(extent.width, extent.height) else {
            continue;
        };
        let far = [rect.x + rect.width, rect.y + rect.height];
        match &mut bounds {
            Some(bounds) => {
                bounds[0] = bounds[0].min(rect.x);
                bounds[1] = bounds[1].min(rect.y);
                bounds[2] = bounds[2].max(far[0]);
                bounds[3] = bounds[3].max(far[1]);
            }
            None => bounds = Some([rect.x, rect.y, far[0], far[1]]),
        }
        if scratch.len() < MAX_RECTS {
            scratch.push(vk::RectLayer {
                offset: vk::Offset2D {
                    x: rect.x as i32,
                    y: rect.y as i32,
                },
                extent: vk::Extent2D {
                    width: rect.width,
                    height: rect.height,
                },
                layer: 0,
            });
        } else {
            overflow = true;
        }
    }
    let Some(bounds) = bounds else {
        return false;
    };
    if overflow {
        scratch.clear();
        scratch.push(vk::RectLayer {
            offset: vk::Offset2D {
                x: bounds[0] as i32,
                y: bounds[1] as i32,
            },
            extent: vk::Extent2D {
                width: bounds[2] - bounds[0],
                height: bounds[3] - bounds[1],
            },
            layer: 0,
        });
    }
    true
}

struct Chain<const N: usize> {
    device: vk::Device,
    swapchain: vk::Swapchain,
    pool: vk::CommandPool,
    spare: vk::Semaphore,
    frames: Vec<Frame<N>>,
    depth: Depth,
    size: [i32; 2],
    extent: vk::Extent2D,
    stale: bool,
    /// Whether this swapchain has presented successfully.
    /// Damage names a difference from the previous present on
    /// the same swapchain, so the first present widens to the
    /// whole frame whatever the caller named.
    #[cfg(feature = "vulkan-damage")]
    presented: bool,
    /// Rectangles chained on the last present, or `None` for a
    /// whole-frame present. Test-only observation, so the GPU
    /// check can assert the effective region selection that
    /// pixel readback cannot see.
    #[cfg(all(test, feature = "vulkan-damage"))]
    last_region: Option<usize>,
    #[cfg(any(
        all(test, feature = "window", not(target_os = "macos")),
        feature = "blend-gpu"
    ))]
    format: u32,
    #[cfg(all(test, feature = "window", not(target_os = "macos")))]
    last: usize,
}

impl<const N: usize> Chain<N> {
    fn new(
        ctx: &Context,
        size: [i32; 2],
        old: vk::Swapchain,
        pipes: &mut Pipelines,
        reused: &mut [Frame<N>],
        unlocked: bool,
        #[cfg(feature = "textures")] set_layout: vk::DescriptorSetLayout,
    ) -> Result<Self> {
        let info = config(ctx, size, old, unlocked)?;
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
            stale: false,
            #[cfg(feature = "vulkan-damage")]
            presented: false,
            #[cfg(all(test, feature = "vulkan-damage"))]
            last_region: None,
            #[cfg(any(
                all(test, feature = "window", not(target_os = "macos")),
                feature = "blend-gpu"
            ))]
            format: info.image_format,
            #[cfg(all(test, feature = "window", not(target_os = "macos")))]
            last: 0,
        };
        let images;
        unsafe {
            chain.swapchain = create(|out| vk::create_swapchain(device, &info, null(), out))?;
            images = enumerate(|n, p| vk::get_swapchain_images(device, chain.swapchain, n, p))?;
        }
        if !reused.is_empty() || pipes.format != info.image_format {
            // Wait for any in-flight command buffers before replacing
            // pipelines or reusing frame-owned buffers.
            unsafe {
                vk::device_wait_idle(device);
            }
        }
        if pipes.format != info.image_format {
            *pipes = Pipelines::new(
                device,
                pipes.attachments,
                info.image_format,
                #[cfg(feature = "textures")]
                set_layout,
            )?;
        }
        if pipes.attachments.depth() {
            chain.depth = Depth::new(ctx, extent)?;
        }
        let pool = vk::CommandPoolCreateInfo {
            queue_family_index: ctx.family,
            flags: vk::COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT,
            ..Default::default()
        };
        unsafe {
            chain.pool = create(|out| vk::create_command_pool(device, &pool, null(), out))?;
            chain.spare =
                create(|out| vk::create_semaphore(device, &Default::default(), null(), out))?;
        }
        chain
            .frames
            .try_reserve_exact(images.len())
            .map_err(|_| Error::OutOfMemory)?;
        let mut reused_iter = reused.iter_mut();
        for image in images {
            let buffers = reused_iter
                .next()
                .map_or_else(FrameBuffers::default, Frame::take_buffers);
            chain.frames.push(Frame::new(
                ctx,
                chain.pool,
                pipes.pass,
                extent,
                image,
                info.image_format,
                chain.depth.view,
                buffers,
            )?);
        }
        Ok(chain)
    }

    #[inline(always)]
    fn submit(
        &mut self,
        ctx: &Context,
        pipes: &mut Pipelines,
        index: u32,
        scene: &Composition<'_, N>,
        uses_camera: bool,
        #[cfg(feature = "textures")] textures: &texture::TextureStore,
    ) -> Result<()> {
        let frame = &mut self.frames[index as usize];
        frame.prepare(
            ctx,
            pipes,
            self.extent,
            scene,
            uses_camera,
            #[cfg(feature = "textures")]
            textures,
        )?;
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
        #[cfg(all(test, feature = "window", not(target_os = "macos")))]
        {
            self.last = index as usize;
        }
        #[cfg(all(test, feature = "window", not(target_os = "macos")))]
        crate::platform::checks::profile::profile_begin(Phase::Submit);
        let submitted = unsafe {
            check(vk::reset_fences(ctx.device, 1, &frame.fence))?;
            check(vk::queue_submit(ctx.queue, 1, &info, frame.fence))
        };
        #[cfg(all(test, feature = "window", not(target_os = "macos")))]
        crate::platform::checks::profile::profile_end(Phase::Submit);
        submitted
    }

    fn present(
        &mut self,
        queue: vk::Queue,
        index: u32,
        #[cfg(feature = "vulkan-damage")] damage: Option<&[super::DamageRect]>,
        #[cfg(feature = "vulkan-damage")] scratch: &mut Vec<vk::RectLayer>,
        #[cfg(feature = "vulkan-damage")] incremental: bool,
    ) -> i32 {
        #[cfg_attr(not(feature = "vulkan-damage"), allow(unused_mut))]
        let mut info = vk::PresentInfo {
            wait_semaphore_count: 1,
            p_wait_semaphores: &self.frames[index as usize].rendered,
            swapchain_count: 1,
            p_swapchains: &self.swapchain,
            p_image_indices: &index,
            ..Default::default()
        };
        // The region chain lives in these locals until the
        // present call returns. Rectangles are framebuffer
        // coordinates, which the extension reads relative to
        // the surface current transform; the swapchain
        // pre-transform is that same transform, so buffer
        // pixels name the region unchanged. Without the
        // extension, without a predecessor on this swapchain,
        // or with damage that clamps to nothing, no chain is
        // attached and the whole frame presents.
        #[cfg(feature = "vulkan-damage")]
        let region;
        #[cfg(feature = "vulkan-damage")]
        let regions;
        #[cfg(feature = "vulkan-damage")]
        if incremental
            && self.presented
            && let Some(rects) = damage
            && present_rects(scratch, rects, self.extent)
        {
            region = vk::PresentRegion {
                rectangle_count: scratch.len() as u32,
                p_rectangles: scratch.as_ptr(),
            };
            regions = vk::PresentRegions {
                swapchain_count: 1,
                p_regions: &region,
                ..Default::default()
            };
            info.p_next = (&regions as *const vk::PresentRegions).cast();
            #[cfg(all(test, feature = "window", not(target_os = "macos")))]
            {
                self.last_region = Some(scratch.len());
            }
        }
        #[cfg(all(test, feature = "vulkan-damage"))]
        if info.p_next.is_null() {
            self.last_region = None;
        }
        let code = unsafe { vk::queue_present(queue, &info) };
        #[cfg(feature = "vulkan-damage")]
        if code == vk::SUCCESS || code == vk::SUBOPTIMAL {
            self.presented = true;
        }
        code
    }
}

impl<const N: usize> Drop for Chain<N> {
    drop_on_device!(self, device, {
        vk::device_wait_idle(self.device);
        vk::destroy_command_pool(self.device, self.pool, null());
        self.frames.clear();
        vk::destroy_semaphore(self.device, self.spare, null());
        vk::destroy_swapchain(self.device, self.swapchain, null());
    });
}

#[cfg(all(test, feature = "window", not(target_os = "macos")))]
impl<const N: usize> Gpu<'_, N> {
    pub(super) fn invalidate(&mut self) {
        self.chain.stale = true;
    }

    #[cfg(all(target_os = "linux", feature = "textures"))]
    pub(super) fn instance_address(&self) -> usize {
        self.ctx.instance.0 as usize
    }

    #[cfg(feature = "vulkan-damage")]
    pub(super) fn incremental_present(&self) -> bool {
        self.ctx.incremental_present
    }

    #[cfg(feature = "vulkan-damage")]
    pub(super) fn last_present_rectangles(&self) -> Option<usize> {
        self.chain.last_region
    }

    pub(super) fn image_index(&self) -> usize {
        self.chain.last
    }

    pub(super) fn image_count(&self) -> usize {
        self.chain.frames.len()
    }

    pub(super) fn framebuffer_extent(&self) -> [u32; 2] {
        [self.chain.extent.width, self.chain.extent.height]
    }

    pub(super) fn two_bit_alpha(&self) -> bool {
        matches!(
            self.chain.format,
            vk::FORMAT_A2R10G10B10_UNORM_PACK32 | vk::FORMAT_A2B10G10R10_UNORM_PACK32
        )
    }

    pub(super) fn render_pixels(&mut self, scene: &Composition<'_, N>) -> Result<Vec<u8>> {
        self.render(
            scene,
            #[cfg(feature = "vulkan-damage")]
            None,
        )?;
        assert_eq!(self.chain.size, self.window.size());
        self.pixels()
    }
}

#[cfg(all(test, feature = "window", not(target_os = "macos")))]
mod tests {
    use super::*;

    fn caps(min: u32, max: u32) -> vk::SurfaceCapabilities {
        vk::SurfaceCapabilities {
            min_image_extent: vk::Extent2D {
                width: min,
                height: min,
            },
            max_image_extent: vk::Extent2D {
                width: max,
                height: max,
            },
            ..Default::default()
        }
    }

    fn size_of(e: Option<vk::Extent2D>) -> Option<(u32, u32)> {
        e.map(|e| (e.width, e.height))
    }

    #[test]
    fn present_mode_prefers_mailbox_and_gates_immediate_behind_unlocked() {
        let (fifo, mailbox, immediate) = (
            vk::PRESENT_MODE_FIFO,
            vk::PRESENT_MODE_MAILBOX,
            vk::PRESENT_MODE_IMMEDIATE,
        );
        // Mailbox wins in both pacings, tear-free.
        assert_eq!(
            choose_present_mode(&[fifo, mailbox, immediate], false),
            mailbox
        );
        assert_eq!(
            choose_present_mode(&[fifo, mailbox, immediate], true),
            mailbox
        );
        assert_eq!(choose_present_mode(&[mailbox], true), mailbox);
        // Without mailbox, immediate is unlocked-only: compositor
        // pacing keeps FIFO rather than ever tearing unasked.
        assert_eq!(choose_present_mode(&[fifo, immediate], true), immediate);
        assert_eq!(choose_present_mode(&[fifo, immediate], false), fifo);
        // FIFO alone, or an empty list, falls back in both pacings.
        assert_eq!(choose_present_mode(&[fifo], true), fifo);
        assert_eq!(choose_present_mode(&[fifo], false), fifo);
        assert_eq!(choose_present_mode(&[], true), fifo);
        assert_eq!(choose_present_mode(&[], false), fifo);
    }

    #[test]
    fn zero_extent_is_rejected_before_swapchain_creation() {
        let mut caps = caps(1, 4096);
        caps.current_extent = vk::Extent2D {
            width: u32::MAX,
            height: u32::MAX,
        };
        assert_eq!(size_of(swapchain_extent(&caps, [0, 240], 4096)), None);
        caps.current_extent = vk::Extent2D {
            width: 0,
            height: 0,
        };
        assert_eq!(size_of(swapchain_extent(&caps, [320, 240], 4096)), None);
        caps.current_extent = vk::Extent2D {
            width: u32::MAX,
            height: u32::MAX,
        };
        assert_eq!(
            size_of(swapchain_extent(&caps, [320, 240], 4096)),
            Some((320, 240))
        );
        assert_eq!(
            size_of(swapchain_extent(&caps, [8192, 240], 4096)),
            Some((4096, 240))
        );
    }

    #[test]
    fn extent_is_checked_against_the_device_limit() {
        let mut caps = caps(1, 8192);
        caps.current_extent = vk::Extent2D {
            width: u32::MAX,
            height: u32::MAX,
        };
        assert_eq!(
            size_of(swapchain_extent(&caps, [8192, 240], 4096)),
            Some((4096, 240))
        );
        caps.min_image_extent.width = 5000;
        assert_eq!(size_of(swapchain_extent(&caps, [8192, 240], 4096)), None);
        caps.min_image_extent.width = 1;
        caps.current_extent = vk::Extent2D {
            width: 800,
            height: 240,
        };
        caps.max_image_extent.width = 100;
        assert_eq!(
            size_of(swapchain_extent(&caps, [800, 240], 4096)),
            Some((800, 240))
        );
        caps.current_extent.width = 8192;
        assert_eq!(size_of(swapchain_extent(&caps, [8192, 240], 4096)), None);
    }

    #[test]
    fn format_preference_matches_the_device_kind() {
        let srgb = |format| vk::SurfaceFormat {
            format,
            color_space: vk::COLOR_SPACE_SRGB_NONLINEAR,
        };
        let all = [
            srgb(vk::FORMAT_A2R10G10B10_UNORM_PACK32),
            srgb(vk::FORMAT_A2B10G10R10_UNORM_PACK32),
            srgb(vk::FORMAT_B8G8R8A8_UNORM),
            srgb(vk::FORMAT_R8G8B8A8_UNORM),
        ];
        assert_eq!(
            choose_format(&all, true).ok(),
            Some(vk::FORMAT_B8G8R8A8_UNORM)
        );
        assert_eq!(
            choose_format(&all, false).ok(),
            Some(vk::FORMAT_A2R10G10B10_UNORM_PACK32)
        );
        let ten_bit_only = [srgb(vk::FORMAT_A2R10G10B10_UNORM_PACK32)];
        assert_eq!(
            choose_format(&ten_bit_only, true).ok(),
            Some(vk::FORMAT_A2R10G10B10_UNORM_PACK32)
        );
        let eight_bit_only = [srgb(vk::FORMAT_B8G8R8A8_UNORM)];
        assert_eq!(
            choose_format(&eight_bit_only, false).ok(),
            Some(vk::FORMAT_B8G8R8A8_UNORM)
        );
        let wrong_color_space = [vk::SurfaceFormat {
            format: vk::FORMAT_B8G8R8A8_UNORM,
            color_space: 1,
        }];
        assert!(choose_format(&wrong_color_space, true).is_err());
        assert!(choose_format(&[], false).is_err());
    }

    #[cfg(feature = "blend-gpu")]
    #[test]
    fn advanced_blending_needs_eight_bit_alpha() {
        assert!(format_blends_advanced(vk::FORMAT_B8G8R8A8_UNORM));
        assert!(format_blends_advanced(vk::FORMAT_R8G8B8A8_UNORM));
        assert!(!format_blends_advanced(vk::FORMAT_A2R10G10B10_UNORM_PACK32));
        assert!(!format_blends_advanced(vk::FORMAT_A2B10G10R10_UNORM_PACK32));
    }

    #[cfg(feature = "vulkan-damage")]
    #[test]
    fn present_rects_clamp_collapse_and_widen() {
        use super::super::DamageRect;
        let extent = vk::Extent2D {
            width: 100,
            height: 80,
        };
        let mut scratch = Vec::new();
        let shape = |scratch: &Vec<vk::RectLayer>| {
            scratch
                .iter()
                .map(|r| {
                    [
                        r.offset.x,
                        r.offset.y,
                        r.extent.width as i32,
                        r.extent.height as i32,
                        r.layer as i32,
                    ]
                })
                .collect::<Vec<_>>()
        };
        // Rectangles clamp to the extent and keep their order.
        assert!(present_rects(
            &mut scratch,
            &[DamageRect::new(90, 70, 30, 30), DamageRect::new(1, 2, 3, 4),],
            extent
        ));
        assert_eq!(shape(&scratch), [[90, 70, 10, 10, 0], [1, 2, 3, 4, 0]]);
        // Empty damage and rectangles that clamp to nothing
        // widen to the whole frame: the extension encodes zero
        // rectangles as the whole image.
        assert!(!present_rects(&mut scratch, &[], extent));
        assert!(scratch.is_empty());
        assert!(!present_rects(
            &mut scratch,
            &[DamageRect::new(100, 0, 5, 5), DamageRect::new(0, 0, 0, 9)],
            extent
        ));
        // Exactly at the cap every rectangle survives. One more
        // collapses to the bounding box of all of them.
        let rects: Vec<DamageRect> = (0..64)
            .map(|i| DamageRect::new(i % 10, i / 10, 1, 1))
            .collect();
        assert!(present_rects(&mut scratch, &rects, extent));
        assert_eq!(scratch.len(), 64);
        let mut rects = rects;
        rects.push(DamageRect::new(50, 60, 10, 10));
        assert!(present_rects(&mut scratch, &rects, extent));
        assert_eq!(shape(&scratch), [[0, 0, 60, 70, 0]]);
        // An extent past the signed offset range widens instead
        // of narrowing an offset.
        assert!(!present_rects(
            &mut scratch,
            &[DamageRect::new(0, 0, 1, 1)],
            vk::Extent2D {
                width: i32::MAX as u32 + 1,
                height: 80,
            }
        ));
    }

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

    #[cfg(feature = "mesh3d")]
    #[test]
    fn projected_camera_view_matches_perspective() {
        for camera in [
            crate::Camera::default(),
            crate::Camera {
                distance: 6.,
                pitch_degrees: 18.,
            },
            crate::Camera {
                distance: 2.5,
                pitch_degrees: -33.,
            },
        ] {
            let direct = pipeline::perspective([800, 520], camera);
            let factored = pipeline::projected([800, 520], &camera.view());
            for (a, b) in direct.iter().flatten().zip(factored.iter().flatten()) {
                assert!((a - b).abs() < 1e-5, "{a} vs {b}");
            }
        }
    }
}
