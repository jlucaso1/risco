use super::{
    device::{Context, Result, check, create, destroy_if_present},
    ffi as vk,
    memory::{self, Buffer},
};
use crate::{Composition, DrawResult, Error, Image, ImageRect, Texture};
#[cfg(feature = "external-image")]
use crate::{ExternalImage, ImageLease};

// Retained staging never grows past this. Bigger uploads use a one-off
// buffer, so a single large image cannot pin a large staging allocation
// for the life of the renderer.
const MAX_STAGING: usize = 4 * 1024 * 1024;
use std::mem::MaybeUninit;
use std::ptr::null;

struct SlotSpec {
    width: u32,
    height: u32,
    identity: SlotIdentity,
    revision: u64,
    format: u32,
    components: vk::ComponentMapping,
}

/// What a slot holds. An image slot tracks the image id. A font slot
/// tracks its owning dynamic font, and only vector-font builds can
/// create one. A provider slot holds a generic coverage page whose
/// bytes the caller replaces whole. An external slot holds leased
/// producer frames of one fixed size, replaced whole per lease. A
/// fixed font slot owns neither and never updates. The revision
/// last uploaded sits beside the identity.
#[derive(Clone, Copy, Default)]
enum SlotIdentity {
    Image {
        id: u64,
    },
    #[cfg(feature = "vector-font")]
    Font {
        font_id: u64,
    },
    #[cfg(feature = "font-atlas")]
    Provider,
    #[cfg(feature = "external-image")]
    External,
    #[default]
    FixedFont,
}

#[derive(Clone, Copy, PartialEq)]
enum UploadKind {
    Fresh,
    Update,
}

impl UploadKind {
    /// Opening barrier layout, source access and source stage.
    fn opening(self) -> (u32, u32, u32) {
        match self {
            Self::Fresh => (
                vk::IMAGE_LAYOUT_UNDEFINED,
                0,
                vk::PIPELINE_STAGE_TRANSFER_BIT,
            ),
            Self::Update => (
                vk::IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL,
                vk::ACCESS_SHADER_READ_BIT,
                vk::PIPELINE_STAGE_FRAGMENT_SHADER_BIT,
            ),
        }
    }
}

struct UploadSpec<'a> {
    source: &'a [u8],
    /// Byte distance between source row starts. Packed sources
    /// pass `width * bytes_per_texel`; a leased external frame
    /// passes its producer stride, padding included.
    source_stride: usize,
    bytes_per_texel: usize,
    /// Swap red and blue per texel during the staging copy, for
    /// BGRA external frames. The slot format stays
    /// `R8G8B8A8_UNORM` either way, so a later frame may change
    /// byte order without recreating the texture, and no extra
    /// full-frame allocation ever appears.
    swap_rb: bool,
    rect: ImageRect,
    kind: UploadKind,
}

/// Copy validated upload rows into tight staging bytes. The
/// caller proved the rectangle fits the source stride and
/// length; `dst` holds exactly `rect.width * rect.height *
/// bytes_per_texel` bytes. Padding between source rows is never
/// read, and `swap_rb` exchanges red and blue in place during
/// the copy, so BGRA costs no intermediate frame.
///
/// `dst` is uninitialized mapped staging memory, so it is taken
/// as [`MaybeUninit`] and every byte is written before anything
/// reads it; no `&mut [u8]` ever covers the uninitialized bytes.
fn copy_upload_rows(
    dst: &mut [MaybeUninit<u8>],
    source: &[u8],
    source_stride: usize,
    rect: ImageRect,
    bytes_per_texel: usize,
    swap_rb: bool,
) {
    let row_bytes = rect.width as usize * bytes_per_texel;
    if !swap_rb && rect.x == 0 && row_bytes == source_stride {
        // Full-width packed rows are contiguous in the source, so
        // one copy replaces the per-row loop.
        let start = rect.y as usize * source_stride;
        write_uninit(dst, &source[start..start + dst.len()]);
        return;
    }
    for row in 0..rect.height as usize {
        let start = (rect.y as usize + row) * source_stride + rect.x as usize * bytes_per_texel;
        let src = &source[start..start + row_bytes];
        let dst = &mut dst[row * row_bytes..(row + 1) * row_bytes];
        if swap_rb {
            for (dst, src) in dst
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(src.as_chunks::<4>().0)
            {
                *dst = [
                    MaybeUninit::new(src[2]),
                    MaybeUninit::new(src[1]),
                    MaybeUninit::new(src[0]),
                    MaybeUninit::new(src[3]),
                ];
            }
        } else {
            write_uninit(dst, src);
        }
    }
}

/// Initialize `dst` with `src`, which the caller sliced to the
/// same length.
fn write_uninit(dst: &mut [MaybeUninit<u8>], src: &[u8]) {
    assert_eq!(dst.len(), src.len());
    // SAFETY: Both slices are valid for `src.len()` bytes (the
    // destination for writes through the `&mut`, the source for
    // reads), `u8` alignment is 1, and `ptr::copy` permits
    // overlap. The bytes written are exactly the source bytes,
    // so `dst` is initialized on return.
    unsafe {
        std::ptr::copy(src.as_ptr(), dst.as_mut_ptr().cast::<u8>(), src.len());
    }
}

/// Whether one slot may take a leased frame: external slots
/// only, at the size the slot was created with. Byte order may
/// change between frames because the staging copy swizzles into
/// the one slot format. Checked before any upload work, so a
/// rejected frame leaves the slot and the device untouched.
#[cfg(feature = "external-image")]
fn validate_external_update(
    identity: SlotIdentity,
    slot_width: u32,
    slot_height: u32,
    image: ExternalImage<'_>,
) -> DrawResult {
    match identity {
        SlotIdentity::External if slot_width == image.width() && slot_height == image.height() => {
            Ok(())
        }
        _ => Err(Error::InvalidImage),
    }
}

#[derive(Default)]
pub(super) struct LiveSlot {
    identity: SlotIdentity,
    revision: u64,
    width: u32,
    height: u32,
    device: vk::Device,
    image: vk::Image,
    memory: vk::DeviceMemory,
    pub view: vk::ImageView,
    pool: vk::DescriptorPool,
    pub set: vk::DescriptorSet,
}

impl Drop for LiveSlot {
    drop_on_device!(self, device, {
        destroy_if_present(self.device, self.pool, vk::destroy_descriptor_pool);
        destroy_if_present(self.device, self.view, vk::destroy_image_view);
        destroy_if_present(self.device, self.image, vk::destroy_image);
        destroy_if_present(self.device, self.memory, vk::free_memory);
    });
}

enum SlotState {
    Dead,
    Live(LiveSlot),
}

pub(super) struct VkSlot {
    pub generation: u32,
    state: SlotState,
}

impl VkSlot {
    fn dead(generation: u32) -> Self {
        Self {
            generation,
            state: SlotState::Dead,
        }
    }

    fn live(&self) -> Option<&LiveSlot> {
        match &self.state {
            SlotState::Live(slot) => Some(slot),
            SlotState::Dead => None,
        }
    }
}

/// Device-owned texture storage. It outlives swapchain rebuilds, unlike the
/// pipelines in `Chain`. One descriptor pool per texture keeps pool sizing
/// trivial. Slots drop before the sampler and set layout in `Handles`
/// because allocated sets reference both.
pub(super) struct TextureStore {
    slots: Vec<VkSlot>,
    handles: Handles,
    // Reusable host-visible copy source. It drops with the store, before
    // the device in `Gpu`, and only grows up to MAX_STAGING bytes.
    staging: Buffer,
    session: u64,
    max_dimension: u32,
}

#[derive(Default)]
struct Handles {
    sampler: vk::Sampler,
    set_layout: vk::DescriptorSetLayout,
    upload_pool: vk::CommandPool,
    // One upload command buffer and fence for the store. The fence
    // starts signaled and every upload waits it after submitting, so
    // resetting the fence before a submit never meets pending work.
    upload_command: vk::CommandBuffer,
    upload_fence: vk::Fence,
    device: vk::Device,
}

impl Drop for Handles {
    drop_on_device!(self, device, {
        destroy_if_present(self.device, self.upload_fence, vk::destroy_fence);
        destroy_if_present(self.device, self.upload_pool, vk::destroy_command_pool);
        destroy_if_present(
            self.device,
            self.set_layout,
            vk::destroy_descriptor_set_layout,
        );
        destroy_if_present(self.device, self.sampler, vk::destroy_sampler);
    });
}

// Error precedence for a settled upload. Confirmed device loss wins
// over the earlier wait error so the renderer ends its session at
// once. Submit and wait losses keep their existing precedence.
fn upload_outcome(recorded: Result<()>, wait_error: Option<Error>, idle_lost: bool) -> Result<()> {
    if idle_lost {
        return Err(Error::DeviceLost);
    }
    match (recorded, wait_error) {
        (Ok(()), None) => Ok(()),
        (Ok(()), Some(error)) => Err(error),
        (Err(error), _) => Err(error),
    }
}

impl TextureStore {
    pub fn new(ctx: &Context) -> Result<Self> {
        let device = ctx.device;
        // The guard owns every handle from the first acquisition on. Any
        // later failure drops it and destroys only what exists so far.
        let mut handles = Handles {
            device,
            ..Handles::default()
        };
        let sampler_info = vk::SamplerCreateInfo {
            mag_filter: vk::FILTER_LINEAR,
            min_filter: vk::FILTER_LINEAR,
            mipmap_mode: vk::SAMPLER_MIPMAP_MODE_LINEAR,
            address_mode_u: vk::SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE,
            address_mode_v: vk::SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE,
            address_mode_w: vk::SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE,
            border_color: vk::BORDER_COLOR_FLOAT_TRANSPARENT_BLACK,
            ..Default::default()
        };
        let binding = vk::DescriptorSetLayoutBinding {
            binding: 0,
            descriptor_type: vk::DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER,
            descriptor_count: 1,
            stage_flags: vk::SHADER_STAGE_FRAGMENT_BIT,
            ..Default::default()
        };
        let layout_info = vk::DescriptorSetLayoutCreateInfo {
            binding_count: 1,
            p_bindings: &binding,
            ..Default::default()
        };
        let pool_info = vk::CommandPoolCreateInfo {
            queue_family_index: ctx.family,
            flags: vk::COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT,
            ..Default::default()
        };
        let mut alloc = vk::CommandBufferAllocateInfo {
            level: vk::COMMAND_BUFFER_LEVEL_PRIMARY,
            command_buffer_count: 1,
            ..Default::default()
        };
        let signaled = vk::FenceCreateInfo {
            flags: vk::FENCE_CREATE_SIGNALED_BIT,
            ..Default::default()
        };
        // The device is live from the owning Context and every Info
        // outlives its call. The Handles guard owns partial results,
        // so a failure destroys only what was created.
        unsafe {
            handles.sampler = create(|out| vk::create_sampler(device, &sampler_info, null(), out))?;
            handles.set_layout =
                create(|out| vk::create_descriptor_set_layout(device, &layout_info, null(), out))?;
            handles.upload_pool =
                create(|out| vk::create_command_pool(device, &pool_info, null(), out))?;
            alloc.command_pool = handles.upload_pool;
            handles.upload_command =
                create(|out| vk::allocate_command_buffers(device, &alloc, out))?;
            handles.upload_fence = create(|out| vk::create_fence(device, &signaled, null(), out))?;
        }
        Ok(Self {
            slots: Vec::new(),
            handles,
            staging: Buffer::default(),
            session: crate::texture::next_id()?,
            max_dimension: ctx.max_image_dimension_2d(),
        })
    }

    pub(super) fn set_layout(&self) -> vk::DescriptorSetLayout {
        self.handles.set_layout
    }

    pub(super) fn slot(&self, texture: Texture) -> Result<&LiveSlot> {
        if texture.session != self.session {
            return Err(Error::InvalidTexture);
        }
        self.slots
            .get(texture.slot as usize)
            .filter(|slot| slot.generation == texture.generation)
            .and_then(|slot| slot.live())
            .ok_or(Error::InvalidTexture)
    }

    fn format_supported(&self, ctx: &Context, format: u32) -> bool {
        let mut properties = vk::PhysicalDeviceFormatProperties::default();
        unsafe {
            vk::get_physical_device_format_properties(ctx.physical, format, &mut properties);
        }
        let needed = vk::FORMAT_FEATURE_SAMPLED_IMAGE_BIT
            | vk::FORMAT_FEATURE_SAMPLED_IMAGE_FILTER_LINEAR_BIT
            | vk::FORMAT_FEATURE_TRANSFER_DST_BIT;
        properties.optimal_tiling_features & needed == needed
    }

    fn create_slot(&self, ctx: &Context, spec: SlotSpec) -> Result<LiveSlot> {
        let SlotSpec {
            width,
            height,
            identity,
            revision,
            format,
            components,
        } = spec;
        if width > self.max_dimension || height > self.max_dimension {
            return Err(Error::InvalidImage);
        }
        if !self.format_supported(ctx, format) {
            return Err(Error::UnsupportedFormat);
        }
        let device = ctx.device;
        let mut slot = LiveSlot {
            identity,
            revision,
            width,
            height,
            device,
            ..LiveSlot::default()
        };
        let info = vk::ImageCreateInfo {
            image_type: vk::IMAGE_TYPE_2D,
            format,
            extent: vk::Extent3D {
                width: slot.width,
                height: slot.height,
                depth: 1,
            },
            mip_levels: 1,
            array_layers: 1,
            samples: vk::SAMPLE_COUNT_1_BIT,
            tiling: vk::IMAGE_TILING_OPTIMAL,
            usage: vk::IMAGE_USAGE_TRANSFER_DST_BIT | vk::IMAGE_USAGE_SAMPLED_BIT,
            sharing_mode: vk::SHARING_MODE_EXCLUSIVE,
            initial_layout: vk::IMAGE_LAYOUT_UNDEFINED,
            ..Default::default()
        };
        let size = vk::DescriptorPoolSize {
            descriptor_type: vk::DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER,
            descriptor_count: 1,
        };
        let pool_info = vk::DescriptorPoolCreateInfo {
            max_sets: 1,
            pool_size_count: 1,
            p_pool_sizes: &size,
            ..Default::default()
        };
        let mut alloc_info = vk::DescriptorSetAllocateInfo {
            descriptor_set_count: 1,
            p_set_layouts: &self.handles.set_layout,
            ..Default::default()
        };
        // The device is live from the owning Context and every Info
        // outlives its call. The slot drop owns partial results, so a
        // failure destroys only what was created.
        unsafe {
            slot.image = create(|out| vk::create_image(device, &info, null(), out))?;
            let mut requirements = vk::MemoryRequirements::default();
            vk::get_image_memory_requirements(device, slot.image, &mut requirements);
            slot.memory =
                memory::allocate(ctx, requirements, vk::MEMORY_PROPERTY_DEVICE_LOCAL_BIT)?;
            check(vk::bind_image_memory(device, slot.image, slot.memory, 0))?;
            slot.view = memory::view_with_components(
                device,
                slot.image,
                format,
                vk::IMAGE_ASPECT_COLOR_BIT,
                components,
            )?;
            slot.pool = create(|out| vk::create_descriptor_pool(device, &pool_info, null(), out))?;
            alloc_info.descriptor_pool = slot.pool;
            check(vk::allocate_descriptor_sets(
                device,
                &alloc_info,
                &mut slot.set,
            ))?;
            let image_info = vk::DescriptorImageInfo {
                sampler: self.handles.sampler,
                image_view: slot.view,
                image_layout: vk::IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL,
            };
            let write = vk::WriteDescriptorSet {
                dst_set: slot.set,
                dst_binding: 0,
                dst_array_element: 0,
                descriptor_count: 1,
                descriptor_type: vk::DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER,
                p_image_info: &image_info,
                ..Default::default()
            };
            vk::update_descriptor_sets(device, 1, &write, 0, null());
        }
        Ok(slot)
    }

    fn upload(&mut self, ctx: &Context, image: vk::Image, spec: UploadSpec<'_>) -> Result<()> {
        let UploadSpec {
            source,
            source_stride,
            bytes_per_texel,
            swap_rb,
            rect,
            kind,
        } = spec;
        let bytes = (rect.width as usize)
            .checked_mul(rect.height as usize)
            .and_then(|texels| texels.checked_mul(bytes_per_texel))
            .ok_or(Error::InvalidImage)?;
        // Every offset and length the copy below touches is checked
        // in u64 before any pointer arithmetic. The last touched
        // source byte bounds both copy shapes, contiguous and per row.
        let right_bytes = (u64::from(rect.x) + u64::from(rect.width)) * bytes_per_texel as u64;
        let bottom = u64::from(rect.y) + u64::from(rect.height);
        let stride = source_stride as u64;
        let last_row_end = bottom
            .checked_mul(stride)
            .and_then(|rows| rows.checked_sub(stride))
            .and_then(|skip| skip.checked_add(right_bytes));
        if bytes_per_texel == 0
            || (swap_rb && bytes_per_texel != 4)
            || rect.width == 0
            || rect.height == 0
            || right_bytes > stride
            || last_row_end.is_none_or(|end| end > source.len() as u64)
        {
            return Err(Error::InvalidImage);
        }
        let offset_x = i32::try_from(rect.x).map_err(|_| Error::InvalidImage)?;
        let offset_y = i32::try_from(rect.y).map_err(|_| Error::InvalidImage)?;
        #[cfg(all(test, feature = "window", not(target_os = "macos")))]
        crate::platform::checks::texture_upload(bytes);
        let device = ctx.device;
        let mut temp = Buffer::default();
        if bytes > self.staging.bytes {
            // Creation uploads never pin the retained buffer. A texture
            // that is created once and never updated leaves staging empty,
            // and only updates grow it, up to MAX_STAGING.
            if kind == UploadKind::Update && bytes <= MAX_STAGING {
                self.staging = Buffer::new(ctx, bytes, vk::BUFFER_USAGE_TRANSFER_SRC_BIT)?;
            } else {
                temp = Buffer::new(ctx, bytes, vk::BUFFER_USAGE_TRANSFER_SRC_BIT)?;
            }
        }
        let staging = if temp.data.is_null() {
            &self.staging
        } else {
            &temp
        };
        if staging.data.is_null() || staging.bytes < bytes {
            return Err(Error::InvalidImage);
        }
        // SAFETY: The staging allocation is host visible with capacity at
        // least `bytes` of mapped storage (checked just above, and the
        // pointer is non-null), so the slice below covers exactly the
        // bytes this upload writes. It is a `MaybeUninit` slice because
        // the mapped bytes may be uninitialized; the row copy writes
        // every one of them from the validated source rows before the
        // copy command below reads them, and no other reference aliases
        // the staging allocation during the copy. Both staging forms
        // live until the fence wait below, and fresh images cannot be
        // bound by any submission yet. The leased source bytes, when
        // the source is an external frame, are read only in this copy,
        // so the producer may reuse its frame once the call returns.
        let staging_bytes = unsafe {
            std::slice::from_raw_parts_mut(staging.data.cast::<MaybeUninit<u8>>(), bytes)
        };
        copy_upload_rows(
            staging_bytes,
            source,
            source_stride,
            rect,
            bytes_per_texel,
            swap_rb,
        );
        let cmd = self.handles.upload_command;
        let fence = self.handles.upload_fence;
        let subresource = memory::subresource_range(vk::IMAGE_ASPECT_COLOR_BIT);
        let (old_layout, src_access, src_stage) = kind.opening();
        let to_transfer = vk::ImageMemoryBarrier {
            old_layout,
            new_layout: vk::IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
            src_access_mask: src_access,
            dst_access_mask: vk::ACCESS_TRANSFER_WRITE_BIT,
            src_queue_family_index: vk::QUEUE_FAMILY_IGNORED,
            dst_queue_family_index: vk::QUEUE_FAMILY_IGNORED,
            image,
            subresource_range: subresource,
            ..Default::default()
        };
        let to_sampled = vk::ImageMemoryBarrier {
            old_layout: vk::IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
            new_layout: vk::IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL,
            src_access_mask: vk::ACCESS_TRANSFER_WRITE_BIT,
            dst_access_mask: vk::ACCESS_SHADER_READ_BIT,
            ..to_transfer
        };
        let region = memory::image_copy(rect.width, rect.height, offset_x, offset_y);
        let recorded = (|| -> Result<()> {
            unsafe {
                check(vk::reset_command_buffer(cmd, 0))?;
                check(vk::begin_command_buffer(cmd, &Default::default()))?;
                memory::barrier(
                    cmd,
                    src_stage,
                    vk::PIPELINE_STAGE_TRANSFER_BIT,
                    &[],
                    &[to_transfer],
                );
                vk::cmd_copy_buffer_to_image(
                    cmd,
                    staging.handle,
                    image,
                    vk::IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
                    1,
                    &region,
                );
                memory::barrier(
                    cmd,
                    vk::PIPELINE_STAGE_TRANSFER_BIT,
                    vk::PIPELINE_STAGE_FRAGMENT_SHADER_BIT,
                    &[],
                    &[to_sampled],
                );
                check(vk::end_command_buffer(cmd))?;
                let submit = vk::SubmitInfo {
                    command_buffer_count: 1,
                    p_command_buffers: &cmd,
                    ..Default::default()
                };
                check(vk::reset_fences(device, 1, &fence))?;
                check(vk::queue_submit(ctx.queue, 1, &submit, fence))
            }
        })();
        // Vulkan devsandqueues-lost-device treats device loss as success
        // for pending state. An infinite wait settles the submission even
        // on loss. Other submit failures leave the fence unsignaled.
        let needs_wait = recorded.is_ok() || matches!(recorded, Err(Error::DeviceLost));
        let wait_error = if needs_wait {
            check(unsafe { vk::wait_for_fences(device, 1, &fence, 1, u64::MAX) }).err()
        } else {
            None
        };
        let mut idle_lost = false;
        if let Some(error) = &wait_error
            && *error != Error::DeviceLost
        {
            idle_lost = matches!(
                check(unsafe { vk::device_wait_idle(device) }),
                Err(Error::DeviceLost)
            );
        }
        upload_outcome(recorded, wait_error, idle_lost)
    }
}

impl<const N: usize> super::Gpu<'_, N> {
    fn reuse_slot(&mut self) -> DrawResult<Option<usize>> {
        let reuse =
            self.textures.slots.iter().position(|slot| {
                matches!(slot.state, SlotState::Dead) && slot.generation != u32::MAX
            });
        if reuse.is_none() {
            self.textures
                .slots
                .try_reserve(1)
                .map_err(|_| Error::OutOfMemory)?;
        }
        Ok(reuse)
    }

    fn install_slot(&mut self, slot: LiveSlot, reuse: Option<usize>) -> DrawResult<Texture> {
        // Build the handle before mutating the store. A failed conversion
        // must not leave a live but unreachable slot installed.
        let (index, generation) = match reuse {
            Some(index) => (index, self.textures.slots[index].generation + 1),
            None => (self.textures.slots.len(), 0),
        };
        let texture = Texture::new(
            self.textures.session,
            u32::try_from(index).map_err(|_| Error::CapacityOverflow)?,
            generation,
        );
        let slot = VkSlot {
            generation,
            state: SlotState::Live(slot),
        };
        match reuse {
            Some(index) => self.textures.slots[index] = slot,
            None => self.textures.slots.push(slot),
        }
        Ok(texture)
    }

    fn upload_and_install(
        &mut self,
        slot: LiveSlot,
        reuse: Option<usize>,
        source: &[u8],
        source_stride: usize,
        bytes_per_texel: usize,
        swap_rb: bool,
    ) -> DrawResult<Texture> {
        let full = ImageRect::new(0, 0, slot.width, slot.height);
        self.textures.upload(
            &self.ctx,
            slot.image,
            UploadSpec {
                source,
                source_stride,
                bytes_per_texel,
                swap_rb,
                rect: full,
                kind: UploadKind::Fresh,
            },
        )?;
        self.install_slot(slot, reuse)
    }

    pub(crate) fn create_texture(&mut self, image: &Image) -> DrawResult<Texture> {
        #[cfg(all(test, feature = "window", not(target_os = "macos")))]
        if let Some(error) = self.fail_next.take() {
            return Err(error);
        }
        let reuse = self.reuse_slot()?;
        let slot = self.textures.create_slot(
            &self.ctx,
            SlotSpec {
                width: image.width(),
                height: image.height(),
                identity: SlotIdentity::Image { id: image.id },
                revision: image.revision,
                format: vk::FORMAT_R8G8B8A8_UNORM,
                components: vk::ComponentMapping::default(),
            },
        )?;
        self.upload_and_install(
            slot,
            reuse,
            image.pixels(),
            image.width() as usize * 4,
            4,
            false,
        )
    }

    #[cfg(feature = "vector-font")]
    pub(crate) fn create_font_texture(
        &mut self,
        coverage: &crate::FontCoverage,
    ) -> DrawResult<Texture> {
        self.create_coverage_texture(
            coverage.width(),
            coverage.height(),
            coverage.pixels(),
            SlotIdentity::FixedFont,
            0,
        )
    }

    /// Upload a dynamic atlas page. The slot records the font
    /// revision it was created at, so later updates copy only the
    /// dirtied rectangle (or the whole page after a journal gap).
    #[cfg(feature = "vector-font")]
    pub(crate) fn create_dynamic_font_texture(
        &mut self,
        font: &crate::DynamicFont,
    ) -> DrawResult<Texture> {
        self.create_coverage_texture(
            font.atlas_width(),
            font.atlas_height(),
            font.atlas_pixels(),
            SlotIdentity::Font {
                font_id: font.font_id(),
            },
            font.atlas_revision(),
        )
    }

    #[cfg(any(feature = "vector-font", feature = "font-atlas"))]
    fn create_coverage_texture(
        &mut self,
        width: u32,
        height: u32,
        pixels: &[u8],
        identity: SlotIdentity,
        revision: u64,
    ) -> DrawResult<Texture> {
        #[cfg(all(test, feature = "window", not(target_os = "macos")))]
        if let Some(error) = self.fail_next.take() {
            return Err(error);
        }
        let reuse = self.reuse_slot()?;
        // R8_UNORM with a view that reads white RGB and coverage in
        // alpha uploads one byte per texel. Device padding varies.
        // A device without linear sampled R8 transfer destinations
        // takes the expanded RGBA fallback for this upload only.
        let (format, components, source, bytes_per_texel) = if self
            .textures
            .format_supported(&self.ctx, vk::FORMAT_R8_UNORM)
        {
            (
                vk::FORMAT_R8_UNORM,
                vk::ComponentMapping {
                    r: vk::COMPONENT_SWIZZLE_ONE,
                    g: vk::COMPONENT_SWIZZLE_ONE,
                    b: vk::COMPONENT_SWIZZLE_ONE,
                    a: vk::COMPONENT_SWIZZLE_R,
                },
                std::borrow::Cow::Borrowed(pixels),
                1,
            )
        } else {
            (
                vk::FORMAT_R8G8B8A8_UNORM,
                vk::ComponentMapping::default(),
                std::borrow::Cow::Owned(crate::texture::coverage_to_rgba(pixels)?),
                4,
            )
        };
        let slot = self.textures.create_slot(
            &self.ctx,
            SlotSpec {
                width,
                height,
                identity,
                revision,
                format,
                components,
            },
        )?;
        self.upload_and_install(
            slot,
            reuse,
            &source,
            width as usize * bytes_per_texel,
            bytes_per_texel,
            false,
        )
    }

    /// Copy the atlas rectangle dirtied since this texture last
    /// synced with its font. An unchanged revision copies nothing.
    /// A texture that is not a font texture, or whose page size
    /// differs from the font, fails without touching the device.
    /// On hardware without sampled R8 filtering the upload takes
    /// the expanded RGBA form of the whole page, like creation.
    #[cfg(feature = "vector-font")]
    pub(crate) fn update_dynamic_font_texture(
        &mut self,
        texture: Texture,
        font: &crate::DynamicFont,
    ) -> DrawResult {
        #[cfg(all(test, feature = "window", not(target_os = "macos")))]
        if let Some(error) = self.fail_next.take() {
            return Err(error);
        }
        let (image_handle, revision) = {
            let slot = self.textures.slot(texture)?;
            match slot.identity {
                SlotIdentity::Image { .. } => return Err(Error::InvalidTexture),
                #[cfg(feature = "external-image")]
                SlotIdentity::External => return Err(Error::InvalidTexture),
                // A fixed font slot owns no dynamic font id, so it fails
                // the font check the zero id used to fail.
                SlotIdentity::FixedFont => return Err(Error::InvalidFont),
                #[cfg(feature = "font-atlas")]
                SlotIdentity::Provider => return Err(Error::InvalidFont),
                SlotIdentity::Font { font_id } => {
                    if font_id != font.font_id() {
                        return Err(Error::InvalidFont);
                    }
                    if slot.width != font.atlas_width() || slot.height != font.atlas_height() {
                        return Err(Error::InvalidFont);
                    }
                    (slot.image, slot.revision)
                }
            }
        };
        let rect = match font.atlas_upload_since(revision) {
            crate::vector_font::AtlasUpload::Unchanged => return Ok(()),
            crate::vector_font::AtlasUpload::Full => {
                ImageRect::new(0, 0, font.atlas_width(), font.atlas_height())
            }
            crate::vector_font::AtlasUpload::Rect(x, y, w, h) => ImageRect::new(x, y, w, h),
        };
        let (source, bytes_per_texel) = if self
            .textures
            .format_supported(&self.ctx, vk::FORMAT_R8_UNORM)
        {
            (std::borrow::Cow::Borrowed(font.atlas_pixels()), 1)
        } else {
            (
                std::borrow::Cow::Owned(crate::texture::coverage_to_rgba(font.atlas_pixels())?),
                4,
            )
        };
        self.textures.upload(
            &self.ctx,
            image_handle,
            UploadSpec {
                source: &source,
                source_stride: font.atlas_width() as usize * bytes_per_texel,
                bytes_per_texel,
                swap_rb: false,
                rect,
                kind: UploadKind::Update,
            },
        )?;
        if let SlotState::Live(slot) = &mut self.textures.slots[texture.slot as usize].state {
            slot.revision = font.atlas_revision();
        }
        Ok(())
    }

    /// Upload a provider coverage page at one byte per texel,
    /// sampled as white with coverage in alpha. The page is
    /// validated before any slot is created, so a malformed atlas
    /// installs nothing.
    #[cfg(feature = "font-atlas")]
    pub(crate) fn create_provider_texture(
        &mut self,
        atlas: crate::FontAtlas<'_>,
    ) -> DrawResult<Texture> {
        atlas.validate()?;
        self.create_coverage_texture(
            atlas.width,
            atlas.height,
            atlas.pixels,
            SlotIdentity::Provider,
            atlas.revision,
        )
    }

    /// Replace a provider page whole. A provider atlas carries no
    /// dirty rectangle and no identity the renderer can check, so
    /// the caller gates on the atlas revision and every call
    /// uploads the full page: one byte per texel on the
    /// single-channel path, the expanded RGBA page on hardware
    /// without sampled R8 filtering, like creation. A texture that
    /// is not a provider texture, or whose page size differs from
    /// the atlas, fails without touching the device, and a
    /// malformed atlas fails before the slot is read.
    #[cfg(feature = "font-atlas")]
    pub(crate) fn update_provider_texture(
        &mut self,
        texture: Texture,
        atlas: crate::FontAtlas<'_>,
    ) -> DrawResult {
        atlas.validate()?;
        #[cfg(all(test, feature = "window", not(target_os = "macos")))]
        if let Some(error) = self.fail_next.take() {
            return Err(error);
        }
        let image_handle = {
            let slot = self.textures.slot(texture)?;
            match slot.identity {
                SlotIdentity::Image { .. } => return Err(Error::InvalidTexture),
                #[cfg(feature = "external-image")]
                SlotIdentity::External => return Err(Error::InvalidTexture),
                SlotIdentity::FixedFont => return Err(Error::InvalidFont),
                #[cfg(feature = "vector-font")]
                SlotIdentity::Font { .. } => return Err(Error::InvalidFont),
                SlotIdentity::Provider => {
                    if slot.width != atlas.width || slot.height != atlas.height {
                        return Err(Error::InvalidFont);
                    }
                    slot.image
                }
            }
        };
        let (source, bytes_per_texel) = if self
            .textures
            .format_supported(&self.ctx, vk::FORMAT_R8_UNORM)
        {
            (std::borrow::Cow::Borrowed(atlas.pixels), 1)
        } else {
            (
                std::borrow::Cow::Owned(crate::texture::coverage_to_rgba(atlas.pixels)?),
                4,
            )
        };
        self.textures.upload(
            &self.ctx,
            image_handle,
            UploadSpec {
                source: &source,
                source_stride: atlas.width as usize * bytes_per_texel,
                bytes_per_texel,
                swap_rb: false,
                rect: ImageRect::new(0, 0, atlas.width, atlas.height),
                kind: UploadKind::Update,
            },
        )?;
        if let SlotState::Live(slot) = &mut self.textures.slots[texture.slot as usize].state {
            slot.revision = atlas.revision;
        }
        Ok(())
    }

    pub(crate) fn update_texture(&mut self, texture: Texture, image: &Image) -> DrawResult {
        #[cfg(all(test, feature = "window", not(target_os = "macos")))]
        if let Some(error) = self.fail_next.take() {
            return Err(error);
        }
        let (image_handle, revision) = {
            let slot = self.textures.slot(texture)?;
            match slot.identity {
                SlotIdentity::Image { id } if id == image.id => (slot.image, slot.revision),
                _ => return Err(Error::InvalidImage),
            }
        };
        // The opening barrier orders the copy after fragment reads from
        // earlier submissions on this queue. Its fence protects staging.
        let rect = match image.upload_plan(revision) {
            crate::texture::UploadPlan::Unchanged => return Ok(()),
            crate::texture::UploadPlan::Partial(rect) => rect,
            crate::texture::UploadPlan::Full => ImageRect::new(0, 0, image.width(), image.height()),
        };
        self.textures.upload(
            &self.ctx,
            image_handle,
            UploadSpec {
                source: image.pixels(),
                source_stride: image.width() as usize * 4,
                bytes_per_texel: 4,
                swap_rb: false,
                rect,
                kind: UploadKind::Update,
            },
        )?;
        if let SlotState::Live(slot) = &mut self.textures.slots[texture.slot as usize].state {
            slot.revision = image.revision;
        }
        Ok(())
    }

    /// Upload one leased external frame into a new texture slot.
    /// The leased rows copy straight into staging at the
    /// producer stride, BGRA swizzling during that copy, and the
    /// upload fence is waited before returning, so on `Ok` the
    /// upload has completed and the producer may reuse or
    /// release the frame at once. On error no slot is installed
    /// and the leased bytes are likewise never read again. The
    /// lease itself is borrowed and never released here.
    #[cfg(feature = "external-image")]
    pub(crate) fn create_external_texture<R: FnOnce()>(
        &mut self,
        lease: &ImageLease<'_, R>,
    ) -> DrawResult<Texture> {
        #[cfg(all(test, feature = "window", not(target_os = "macos")))]
        if let Some(error) = self.fail_next.take() {
            return Err(error);
        }
        let image = lease.image();
        let reuse = self.reuse_slot()?;
        let slot = self.textures.create_slot(
            &self.ctx,
            SlotSpec {
                width: image.width(),
                height: image.height(),
                identity: SlotIdentity::External,
                revision: 0,
                format: vk::FORMAT_R8G8B8A8_UNORM,
                components: vk::ComponentMapping::default(),
            },
        )?;
        self.upload_and_install(
            slot,
            reuse,
            image.pixels(),
            image.stride_bytes(),
            4,
            image.format().swap_rb(),
        )
    }

    /// Replace an external texture whole from the next leased
    /// frame. The texture must come from
    /// `create_external_texture` at the same size; byte order
    /// may change between frames. Handle and size are validated
    /// before any upload work, so a rejected frame leaves the
    /// slot untouched. Completion and lease rules match
    /// `create_external_texture`: the fence wait settles before
    /// returning, on success and on failure alike the leased
    /// bytes are never read again.
    #[cfg(feature = "external-image")]
    pub(crate) fn update_external_texture<R: FnOnce()>(
        &mut self,
        texture: Texture,
        lease: &ImageLease<'_, R>,
    ) -> DrawResult {
        #[cfg(all(test, feature = "window", not(target_os = "macos")))]
        if let Some(error) = self.fail_next.take() {
            return Err(error);
        }
        let image = lease.image();
        let image_handle = {
            let slot = self.textures.slot(texture)?;
            validate_external_update(slot.identity, slot.width, slot.height, image)?;
            slot.image
        };
        self.textures.upload(
            &self.ctx,
            image_handle,
            UploadSpec {
                source: image.pixels(),
                source_stride: image.stride_bytes(),
                bytes_per_texel: 4,
                swap_rb: image.format().swap_rb(),
                rect: ImageRect::new(0, 0, image.width(), image.height()),
                kind: UploadKind::Update,
            },
        )
    }

    // Resident retained staging bytes. Creation leaves this at zero.
    #[cfg(all(test, feature = "window", not(target_os = "macos")))]
    pub(crate) fn texture_staging_bytes(&self) -> usize {
        self.textures.staging.bytes
    }

    pub(crate) fn destroy_texture(&mut self, texture: Texture) -> DrawResult {
        #[cfg(all(test, feature = "window", not(target_os = "macos")))]
        if let Some(error) = self.fail_next.take() {
            return Err(error);
        }
        self.textures.slot(texture)?;
        check(unsafe { vk::device_wait_idle(self.ctx.device) })?;
        let index = texture.slot as usize;
        let generation = self.textures.slots[index].generation;
        let dead = VkSlot::dead(generation);
        let old = std::mem::replace(&mut self.textures.slots[index], dead);
        drop(old);
        Ok(())
    }

    pub(crate) fn validate_textures(&self, scene: &Composition<'_, N>) -> Result<()> {
        for layer in &scene.layers {
            if let Some(batch) = layer.textured() {
                for chunk in &batch.chunks {
                    self.textures.slot(chunk.texture)?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(all(test, feature = "window", not(target_os = "macos")))]
mod tests {
    use super::{MaybeUninit, copy_upload_rows, upload_outcome};
    use crate::{Error, ImageRect};

    #[test]
    fn idle_device_loss_overrides_the_wait_error() {
        assert_eq!(upload_outcome(Ok(()), None, false), Ok(()));
        assert_eq!(
            upload_outcome(Ok(()), Some(Error::OutOfMemory), false),
            Err(Error::OutOfMemory)
        );
        assert_eq!(
            upload_outcome(Ok(()), Some(Error::OutOfMemory), true),
            Err(Error::DeviceLost)
        );
        assert_eq!(
            upload_outcome(Ok(()), Some(Error::DeviceLost), false),
            Err(Error::DeviceLost)
        );
        assert_eq!(
            upload_outcome(Err(Error::DeviceLost), Some(Error::DeviceLost), false),
            Err(Error::DeviceLost)
        );
        assert_eq!(
            upload_outcome(Err(Error::OutOfMemory), None, false),
            Err(Error::OutOfMemory)
        );
    }

    #[test]
    fn staging_copy_honors_stride_padding_and_bgra_swap() {
        // 2x2 BGRA at stride 12 with poisoned padding: staging
        // receives tight RGBA, padding never read. The destination
        // starts uninitialized, as mapped staging does; each copy
        // below writes every byte of it, which is what makes the
        // `assume_init_ref` reads sound.
        let source: [u8; 20] = [
            30, 20, 10, 255, 70, 60, 50, 128, 0xEE, 0xEE, 0xEE, 0xEE, //
            110, 100, 90, 64, 150, 140, 130, 0,
        ];
        let mut dst = [MaybeUninit::uninit(); 16];
        copy_upload_rows(&mut dst, &source, 12, ImageRect::new(0, 0, 2, 2), 4, true);
        assert_eq!(
            unsafe { dst.assume_init_ref() },
            &[
                10, 20, 30, 255, 50, 60, 70, 128, //
                90, 100, 110, 64, 130, 140, 150, 0,
            ]
        );

        // The same rows without the swap copy verbatim, and a
        // sub-rectangle reads only its own texels.
        let mut dst = [MaybeUninit::uninit(); 8];
        copy_upload_rows(&mut dst, &source, 12, ImageRect::new(1, 0, 1, 2), 4, false);
        assert_eq!(
            unsafe { dst.assume_init_ref() },
            &[70, 60, 50, 128, 150, 140, 130, 0]
        );

        // Packed full-width rows take the contiguous copy.
        let packed: [u8; 16] = core::array::from_fn(|i| i as u8);
        let mut dst = [MaybeUninit::uninit(); 16];
        copy_upload_rows(&mut dst, &packed, 8, ImageRect::new(0, 0, 2, 2), 4, false);
        assert_eq!(unsafe { dst.assume_init_ref() }, &packed);
    }

    #[cfg(feature = "external-image")]
    #[test]
    fn external_update_validation_rejects_before_upload() {
        use super::{SlotIdentity, validate_external_update};
        use crate::{ExternalFormat, ExternalImage};
        let pixels = [0u8; 64];
        let frame = |width, height, format| {
            ExternalImage::new(width, height, width as usize * 4, format, &pixels).unwrap()
        };
        // Same size in either byte order is accepted, repeatedly:
        // format may change between leased frames.
        for _ in 0..2 {
            assert_eq!(
                validate_external_update(
                    SlotIdentity::External,
                    2,
                    2,
                    frame(2, 2, ExternalFormat::Rgba8)
                ),
                Ok(())
            );
            assert_eq!(
                validate_external_update(
                    SlotIdentity::External,
                    2,
                    2,
                    frame(2, 2, ExternalFormat::Bgra8)
                ),
                Ok(())
            );
        }
        // Size mismatch and non-external slots reject, which the
        // caller checks before any upload work begins.
        for (identity, width, height) in [
            (SlotIdentity::External, 3, 2),
            (SlotIdentity::External, 2, 1),
            (SlotIdentity::Image { id: 1 }, 2, 2),
            (SlotIdentity::FixedFont, 2, 2),
        ] {
            assert_eq!(
                validate_external_update(
                    identity,
                    2,
                    2,
                    frame(width, height, ExternalFormat::Rgba8)
                ),
                Err(Error::InvalidImage)
            );
        }
    }
}
