use super::{Gpu, device::Result, ffi as vk};
use std::ptr::null;

pub(super) unsafe fn record(
    cmd: vk::CommandBuffer,
    image: vk::Image,
    extent: vk::Extent2D,
    out: vk::Buffer,
) {
    let to_copy = vk::ImageMemoryBarrier {
        old_layout: vk::IMAGE_LAYOUT_PRESENT_SRC,
        new_layout: vk::IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
        src_access_mask: vk::ACCESS_COLOR_ATTACHMENT_WRITE_BIT,
        dst_access_mask: vk::ACCESS_TRANSFER_READ_BIT,
        src_queue_family_index: u32::MAX,
        dst_queue_family_index: u32::MAX,
        image,
        subresource_range: vk::ImageSubresourceRange {
            aspect_mask: vk::IMAGE_ASPECT_COLOR_BIT,
            level_count: 1,
            layer_count: 1,
            ..Default::default()
        },
        ..Default::default()
    };
    let to_present = vk::ImageMemoryBarrier {
        old_layout: to_copy.new_layout,
        new_layout: to_copy.old_layout,
        src_access_mask: vk::ACCESS_TRANSFER_READ_BIT,
        dst_access_mask: 0,
        ..to_copy
    };
    let host = vk::MemoryBarrier {
        src_access_mask: vk::ACCESS_TRANSFER_WRITE_BIT,
        dst_access_mask: vk::ACCESS_HOST_READ_BIT,
        ..Default::default()
    };
    let region = vk::BufferImageCopy {
        image_subresource: vk::ImageSubresourceLayers {
            aspect_mask: vk::IMAGE_ASPECT_COLOR_BIT,
            layer_count: 1,
            ..Default::default()
        },
        image_extent: vk::Extent3D {
            width: extent.width,
            height: extent.height,
            depth: 1,
        },
        ..Default::default()
    };
    unsafe {
        vk::cmd_pipeline_barrier(
            cmd,
            vk::PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT,
            vk::PIPELINE_STAGE_TRANSFER_BIT,
            0,
            0,
            null(),
            0,
            null(),
            1,
            &to_copy,
        );
        vk::cmd_copy_image_to_buffer(cmd, image, to_copy.new_layout, out, 1, &region);
        vk::cmd_pipeline_barrier(
            cmd,
            vk::PIPELINE_STAGE_TRANSFER_BIT,
            vk::PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT | vk::PIPELINE_STAGE_HOST_BIT,
            0,
            1,
            &host,
            0,
            null(),
            1,
            &to_present,
        );
    }
}

impl<const N: usize> Gpu<'_, N> {
    pub(crate) fn pixels(&self) -> Result<Vec<u8>> {
        crate::platform::checks::profile::profile_begin(
            crate::platform::checks::profile::Phase::Readback,
        );
        let frame = &self.chain.frames[self.chain.last];
        frame.wait()?;
        let data = &frame.readback;
        // The transfer barrier and fence make the coherent host allocation readable.
        let mapped = unsafe { std::slice::from_raw_parts(data.data, data.bytes) };
        let mut rgba = Vec::with_capacity(data.bytes);
        for row in mapped.rchunks_exact(self.chain.extent.width as usize * 4) {
            for &texel in row.as_chunks::<4>().0 {
                let [a, b, c, alpha] = texel;
                let color = match self.chain.format {
                    vk::FORMAT_R8G8B8A8_UNORM => [a, b, c, alpha],
                    vk::FORMAT_B8G8R8A8_UNORM => [c, b, a, alpha],
                    format => {
                        let v = u32::from_le_bytes(texel);
                        let channel =
                            |shift: u32| ((((v >> shift) & 1023) * 255 + 511) / 1023) as u8;
                        // The A2 formats carry only two alpha bits.
                        // Expand them instead of inventing full alpha.
                        let alpha = (((v >> 30) & 3) * 85) as u8;
                        if format == vk::FORMAT_A2R10G10B10_UNORM_PACK32 {
                            [channel(20), channel(10), channel(0), alpha]
                        } else {
                            [channel(0), channel(10), channel(20), alpha]
                        }
                    }
                };
                rgba.extend_from_slice(&color);
            }
        }
        crate::platform::checks::profile::profile_end(
            crate::platform::checks::profile::Phase::Readback,
        );
        Ok(rgba)
    }
}
