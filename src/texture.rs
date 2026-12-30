use crate::{Color, DrawResult, Error, Rect};
use alloc::vec::Vec;

// Keep the platform paths crate::texture::{next_id, UploadPlan} valid:
// identity and upload planning live with the pixels in `image`, while
// this module owns the renderer session/slot/generation handle and the
// textured batch.
pub(crate) use crate::image::{UploadPlan, next_id};

/// Expand coverage bytes to the white RGBA shape the renderer falls
/// back to when a device cannot sample a single channel texture with
/// linear filtering. Callers build it per upload. Nothing stores it.
/// Shared by the built-in font atlases and provider atlases, which
/// reach the same single-channel upload.
#[cfg(any(
    all(
        any(
            feature = "vulkan-host",
            all(any(target_os = "linux", target_os = "windows"), feature = "window")
        ),
        any(feature = "vector-font", feature = "font-atlas")
    ),
    all(test, feature = "vector-font")
))]
pub(crate) fn coverage_to_rgba(coverage: &[u8]) -> DrawResult<Vec<u8>> {
    let bytes = coverage.len().checked_mul(4).ok_or(Error::InvalidFont)?;
    let mut rgba: Vec<u8> = Vec::new();
    crate::reserve_exact(&mut rgba, bytes)?;
    for &value in coverage {
        rgba.extend_from_slice(&[255, 255, 255, value]);
    }
    debug_assert_eq!(rgba.len(), bytes);
    Ok(rgba)
}

/// Handle to one GPU texture slot owned by the renderer that created it.
/// Handles follow an image across moves and become invalid when the owning
/// renderer is gone or the texture is destroyed. A destroyed slot can be
/// reused by a later texture on the same renderer. The generation counter
/// keeps an old handle from silently pointing at the replacement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Texture {
    pub(crate) session: u64,
    pub(crate) slot: u32,
    pub(crate) generation: u32,
}

impl Texture {
    pub(crate) const fn new(session: u64, slot: u32, generation: u32) -> Self {
        Self {
            session,
            slot,
            generation,
        }
    }
}

/// One textured vertex. The layout is 24 bytes and stays separate from the
/// 16-byte untextured [`Vertex`](crate::Vertex), so plain batches are
/// untouched by this feature. UV `(0, 0)` is the first texel of the image
/// (top left in image rows) and `(1, 1)` is the last texel.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
#[repr(C)]
pub struct TexturedVertex {
    /// Coordinates in the unit of the layer that draws the batch.
    pub position: [f32; 3],
    /// Color multiplied with the sampled texel.
    pub color: Color,
    /// Texture coordinates. `(0, 0)` samples the first texel, `(1, 1)` the last.
    pub uv: [f32; 2],
}

const _: () = {
    assert!(size_of::<TexturedVertex>() == 24);
    assert!(core::mem::offset_of!(TexturedVertex, color) == 12);
    assert!(core::mem::offset_of!(TexturedVertex, uv) == 16);
};

impl TexturedVertex {
    pub(crate) fn image_quad(
        points: [crate::Point; 4],
        [u0, v0, u1, v1]: [f32; 4],
        tint: Color,
    ) -> DrawResult<[Self; 4]> {
        if ![u0, v0, u1, v1].into_iter().all(f32::is_finite) {
            return Err(Error::InvalidGeometry);
        }
        let uv = [[u0, v0], [u1, v0], [u1, v1], [u0, v1]];
        Ok(core::array::from_fn(|i| {
            Self::new([points[i].x, points[i].y, 0.], tint, uv[i])
        }))
    }

    /// Build a textured vertex from a position, a color and UV coordinates.
    pub const fn new(position: [f32; 3], color: Color, uv: [f32; 2]) -> Self {
        Self {
            position,
            color,
            uv,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Chunk {
    pub texture: Texture,
    pub first: u32,
    pub count: u32,
}

/// Triangles tagged with the texture each chunk samples. Consecutive draws
/// with the same texture merge into one chunk, so a batch of one image stays
/// a single draw call per layer.
#[derive(Default)]
pub struct TexturedBatch {
    vertices: Vec<TexturedVertex>,
    pub(crate) chunks: Vec<Chunk>,
    pub(crate) revision: u64,
    pub(crate) chunk_epoch: u64,
    pub(crate) id: u64,
    // Upload journal: the two most recent dirty ranges with the
    // revision each was recorded at, plus the oldest revision whose
    // later changes are still fully covered by those ranges. A
    // consumer older than `covered_from` cannot be planned and
    // receives a full copy instead.
    dirty: [(u64, core::ops::Range<u32>); 2],
    covered_from: u64,
}

#[inline]
fn grow_if_needed<T>(values: &mut Vec<T>, additional: usize) -> DrawResult {
    if additional > values.capacity() - values.len() {
        crate::grow_vertices_capped(values, additional, u32::MAX as usize)?;
    }
    Ok(())
}

impl TexturedBatch {
    /// Ensures room for more triangles and for one new chunk per triangle.
    pub fn reserve_triangles(&mut self, additional: usize) -> DrawResult {
        grow_if_needed(&mut self.vertices, additional.saturating_mul(3))?;
        grow_if_needed(&mut self.chunks, additional)
    }

    #[cfg(any(
        all(
            any(target_os = "linux", target_os = "windows", target_os = "macos"),
            feature = "vector-font"
        ),
        feature = "font-provider"
    ))]
    pub(crate) fn reserve_glyphs(&mut self, count: usize) -> DrawResult {
        if count == 0 {
            return Ok(());
        }
        let vertices = count.checked_mul(6).ok_or(Error::CapacityOverflow)?;
        grow_if_needed(&mut self.vertices, vertices)?;
        // All glyphs in one draw share a texture.
        grow_if_needed(&mut self.chunks, 1)
    }

    fn touch(&mut self, range: core::ops::Range<u32>) {
        self.revision = self.revision.saturating_add(1);
        let revision = self.revision;
        if self.dirty[0].0 == revision {
            // Only reachable at the saturating ceiling, where the
            // renderer always full-copies; merge for completeness.
            let current = &mut self.dirty[0].1;
            current.start = current.start.min(range.start);
            current.end = current.end.max(range.end);
            return;
        }
        let previous = core::mem::replace(&mut self.dirty[0], (revision, range));
        let dropped = core::mem::replace(&mut self.dirty[1], previous).0;
        // The dropped range's changes are no longer covered, so only
        // consumers at or past its revision can still be planned.
        self.covered_from = self.covered_from.max(dropped);
    }

    /// Dirty vertex ranges recorded after `since`, for partial upload
    /// into a consumer that already holds the batch at that revision.
    /// Returns None when the journal no longer covers every change
    /// after `since` and the consumer must copy the whole batch.
    #[cfg(any(
        any(
            feature = "vulkan-host",
            all(any(target_os = "linux", target_os = "windows"), feature = "window")
        ),
        test
    ))]
    pub(crate) fn upload_plan(&self, since: u64) -> Option<[(u32, u32); 2]> {
        if since < self.covered_from {
            return None;
        }
        let len = self.vertices.len() as u32;
        let mut plan = [(0, 0); 2];
        let mut count = 0;
        for (revision, range) in &self.dirty {
            if *revision > since && !range.is_empty() {
                let start = range.start.min(len);
                let end = range.end.min(len);
                if start < end {
                    plan[count] = (start, end);
                    count += 1;
                }
            }
        }
        Some(plan)
    }

    pub(crate) fn append(&mut self, texture: Texture, vertices: &[TexturedVertex]) -> DrawResult {
        if self.id == 0 {
            self.id = next_id()?;
        }
        let start = self.vertices.len();
        let merged = self.chunks.last().is_some_and(|chunk| {
            chunk.texture == texture && chunk.first + chunk.count == start as u32
        });
        grow_if_needed(&mut self.vertices, vertices.len())?;
        if !merged {
            grow_if_needed(&mut self.chunks, 1)?;
        }
        self.vertices.extend_from_slice(vertices);
        if merged {
            self.chunks.last_mut().expect("checked above").count += vertices.len() as u32;
        } else {
            self.chunks.push(Chunk {
                texture,
                first: start as u32,
                count: vertices.len() as u32,
            });
        }
        self.chunk_epoch = self.chunk_epoch.wrapping_add(1);
        self.touch(start as u32..(start + vertices.len()) as u32);
        Ok(())
    }

    /// Append one textured triangle. Draws with the same texture as the
    /// previous one merge into a single chunk. On allocation failure the
    /// batch keeps its previous vertices and chunks.
    pub fn triangle(&mut self, texture: Texture, points: [TexturedVertex; 3]) -> DrawResult {
        self.append(texture, &points)
    }

    /// Append a quad as two triangles in `a, b, c, a, c, d` order. Chunk
    /// merging matches [`TexturedBatch::triangle`].
    pub fn quad(&mut self, texture: Texture, [a, b, c, d]: [TexturedVertex; 4]) -> DrawResult {
        self.append(texture, &[a, b, c, a, c, d])
    }

    /// Draw the whole image into an axis-aligned destination in layer
    /// coordinates. The straight tint multiplies every straight texel,
    /// including alpha, and the product composites source-over.
    pub fn draw_image(&mut self, texture: Texture, dst: Rect, tint: Color) -> DrawResult {
        self.draw_image_region(texture, dst, [0., 0., 1., 1.], tint)
    }

    /// Draw a UV sub-rectangle of the image. `[u0, v0, u1, v1]` follows the
    /// same convention as [`TexturedVertex::uv`].
    pub fn draw_image_region(
        &mut self,
        texture: Texture,
        dst: Rect,
        uv: [f32; 4],
        tint: Color,
    ) -> DrawResult {
        let corners = TexturedVertex::image_quad(dst.checked_corners()?, uv, tint)?;
        self.quad(texture, corners)
    }

    /// Borrow all textured vertices in append order.
    pub fn vertices(&self) -> &[TexturedVertex] {
        &self.vertices
    }

    /// Mutably borrow a vertex range. Any successful borrow counts as one
    /// edit for upload purposes.
    pub fn edit(&mut self, range: core::ops::Range<usize>) -> Option<&mut [TexturedVertex]> {
        let empty = range.is_empty();
        self.vertices.get(range.clone())?;
        if !empty {
            self.touch(range.start as u32..range.end as u32);
        }
        Some(self.vertices.get_mut(range).expect("range checked above"))
    }

    /// Borrow all textured vertices for in-place edits.
    pub fn vertices_mut(&mut self) -> &mut [TexturedVertex] {
        self.edit(0..self.vertices.len())
            .expect("full vertex range")
    }

    /// Discard triangles beyond the requested count and the chunks that
    /// covered them.
    pub fn truncate_triangles(&mut self, count: usize) {
        let len = count.saturating_mul(3);
        if len >= self.vertices.len() {
            return;
        }
        self.vertices.truncate(len);
        while let Some(chunk) = self.chunks.last_mut() {
            if (chunk.first + chunk.count) as usize <= len {
                break;
            }
            if chunk.first as usize >= len {
                self.chunks.pop();
            } else {
                chunk.count = (len - chunk.first as usize) as u32;
                break;
            }
        }
        self.chunk_epoch = self.chunk_epoch.wrapping_add(1);
        self.touch(0..len as u32);
    }

    /// Remove every vertex and chunk. The storage stays allocated.
    pub fn clear(&mut self) {
        if !self.vertices.is_empty() {
            self.chunks.clear();
            self.vertices.clear();
            self.chunk_epoch = self.chunk_epoch.wrapping_add(1);
            self.touch(0..0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TestRng;

    fn texture(slot: u32) -> Texture {
        Texture::new(1, slot, 0)
    }

    #[test]
    fn upload_plan_covers_recent_ranges_and_expires_old_ones() {
        let mut batch = TexturedBatch::default();
        let tex = texture(0);
        let tri = [TexturedVertex::default(); 3];
        batch.append(tex, &tri).unwrap();
        let first = batch.revision;
        batch.append(tex, &tri).unwrap();
        let second = batch.revision;
        // A consumer at the first revision copies only the append.
        let plan = batch.upload_plan(first).unwrap();
        assert_eq!(plan, [(3, 6), (0, 0)]);
        // A consumer at revision zero still gets both appends.
        let plan = batch.upload_plan(0).unwrap();
        assert_eq!(plan, [(3, 6), (0, 3)]);
        // A third append pushes the first out of the journal window.
        batch.append(tex, &tri).unwrap();
        assert_eq!(batch.upload_plan(0), None);
        let plan = batch.upload_plan(first).unwrap();
        assert_eq!(plan, [(6, 9), (3, 6)]);
        // An edit journals exactly the borrowed range.
        batch.edit(1..2);
        let edited = batch.revision;
        let plan = batch.upload_plan(second).unwrap();
        assert_eq!(plan, [(1, 2), (6, 9)]);
        assert_eq!(batch.upload_plan(edited), Some([(0, 0), (0, 0)]));
        // Truncation clamps recorded ranges to the surviving prefix.
        batch.truncate_triangles(1);
        let plan = batch.upload_plan(edited).unwrap();
        assert_eq!(plan, [(0, 3), (0, 0)]);
    }

    #[test]
    fn invalid_image_geometry_does_not_change_the_batch() {
        let mut batch = TexturedBatch::default();
        let rect = Rect::new(0., 0., 2., 2.);
        batch.draw_image(texture(0), rect, [255; 4]).unwrap();
        let revision = batch.revision;
        assert_eq!(
            batch.draw_image_region(texture(1), rect, [0., 0., f32::NAN, 1.], [255; 4]),
            Err(Error::InvalidGeometry)
        );
        assert_eq!(
            batch.draw_image(texture(1), Rect::new(0., 0., -1., 2.), [255; 4]),
            Err(Error::InvalidGeometry)
        );
        assert_eq!(batch.revision, revision);
        assert_eq!(batch.vertices().len(), 6);
        assert_eq!(batch.chunks.len(), 1);
    }

    #[test]
    fn offscreen_rejects_unknown_textures_before_clear() -> DrawResult {
        // A handle no soft target issued is invalid there, and the
        // scalar target rejects the layer outright. Either way the
        // composition clear never lands.
        #[cfg(feature = "soft")]
        let want = Error::InvalidTexture;
        #[cfg(not(feature = "soft"))]
        let want = Error::UnsupportedLayer;
        let mut target = crate::Offscreen::new(2, 2)?;
        let mut batch = TexturedBatch::default();
        batch.draw_image(
            Texture::new(u64::MAX, 0, 0),
            Rect::new(0., 0., 2., 2.),
            [255; 4],
        )?;
        for layer in [
            crate::Layer::TexturedFlat(&batch),
            crate::Layer::TexturedWorld(&batch),
        ] {
            let scene = crate::Composition {
                clear: [255; 4],
                camera: crate::Camera::default(),
                layers: [layer],
            };
            assert_eq!(target.draw_composition(&scene), Err(want));
            assert_eq!(target.pixels(), &[0; 16]);
        }
        #[cfg(feature = "mesh3d")]
        {
            let view = crate::Transform3D::IDENTITY;
            let scene = crate::Composition {
                clear: [255; 4],
                camera: crate::Camera::default(),
                layers: [crate::Layer::TexturedWorldView(&batch, &view)],
            };
            assert_eq!(target.draw_composition(&scene), Err(want));
            assert_eq!(target.pixels(), &[0; 16]);
        }
        Ok(())
    }

    #[cfg(feature = "soft")]
    fn soft_quad_image() -> crate::Image {
        crate::Image::new(
            2,
            2,
            &[
                255, 0, 0, 255, //
                0, 255, 0, 255, //
                0, 0, 255, 255, //
                255, 255, 255, 255,
            ],
        )
        .unwrap()
    }

    #[cfg(feature = "soft")]
    fn assert_close1(got: crate::Color, want: crate::Color) {
        for channel in 0..4 {
            assert!(
                got[channel].abs_diff(want[channel]) <= 1,
                "got {got:?}, want within one step of {want:?}"
            );
        }
    }

    #[cfg(feature = "soft")]
    #[test]
    fn soft_draws_image_texels_exactly_at_texel_centers() -> DrawResult {
        let image = soft_quad_image();
        let mut target = crate::Offscreen::new(2, 2)?;
        let texture = target.create_texture(&image)?;
        let mut batch = TexturedBatch::default();
        batch.draw_image(texture, Rect::new(0., 0., 2., 2.), [255; 4])?;
        for _ in 0..3 {
            target.draw_composition(&crate::Composition {
                clear: [9, 16, 33, 255],
                camera: crate::Camera::default(),
                layers: [crate::Layer::TexturedFlat(&batch)],
            })?;
            // Opaque texels at pixel centers sample exactly, on
            // every repeat.
            assert_eq!(target.pixel(0, 0), Some([255, 0, 0, 255]));
            assert_eq!(target.pixel(1, 0), Some([0, 255, 0, 255]));
            assert_eq!(target.pixel(0, 1), Some([0, 0, 255, 255]));
            assert_eq!(target.pixel(1, 1), Some([255, 255, 255, 255]));
        }
        Ok(())
    }

    #[cfg(feature = "soft")]
    #[test]
    fn soft_bilinear_matches_clamp_to_edge_between_centers() -> DrawResult {
        // Black to white over four pixels. Vulkan linear filtering
        // with clamp to edge puts texel centers at u 0.25 and 0.75,
        // so the outer pixels clamp to the edge texels and the inner
        // pixels land a quarter and three quarters along.
        let image = crate::Image::new(2, 1, &[0, 0, 0, 255, 255, 255, 255, 255])?;
        let mut target = crate::Offscreen::new(4, 1)?;
        let texture = target.create_texture(&image)?;
        let mut batch = TexturedBatch::default();
        batch.draw_image(texture, Rect::new(0., 0., 4., 1.), [255; 4])?;
        target.draw_composition(&crate::Composition {
            clear: [9, 16, 33, 255],
            camera: crate::Camera::default(),
            layers: [crate::Layer::TexturedFlat(&batch)],
        })?;
        assert_eq!(target.pixel(0, 0), Some([0, 0, 0, 255]));
        assert_close1(target.pixel(1, 0).unwrap(), [64, 64, 64, 255]);
        assert_close1(target.pixel(2, 0).unwrap(), [191, 191, 191, 255]);
        assert_eq!(target.pixel(3, 0), Some([255, 255, 255, 255]));
        Ok(())
    }

    #[cfg(feature = "soft")]
    #[test]
    fn soft_atlas_subrect_samples_only_its_texels() -> DrawResult {
        let image = crate::Image::new(
            4,
            1,
            &[
                255, 0, 0, 255, //
                0, 255, 0, 255, //
                0, 0, 255, 255, //
                255, 255, 0, 255,
            ],
        )?;
        let mut target = crate::Offscreen::new(2, 1)?;
        let texture = target.create_texture(&image)?;
        let mut batch = TexturedBatch::default();
        batch.draw_image_region(
            texture,
            Rect::new(0., 0., 2., 1.),
            [0.5, 0., 1., 1.],
            [255; 4],
        )?;
        target.draw_composition(&crate::Composition {
            clear: [9, 16, 33, 255],
            camera: crate::Camera::default(),
            layers: [crate::Layer::TexturedFlat(&batch)],
        })?;
        assert_eq!(target.pixel(0, 0), Some([0, 0, 255, 255]));
        assert_eq!(target.pixel(1, 0), Some([255, 255, 0, 255]));
        Ok(())
    }

    #[cfg(feature = "soft")]
    #[test]
    fn soft_uv_outside_unit_range_clamps_to_the_edge() -> DrawResult {
        let image = crate::Image::new(2, 1, &[0, 0, 0, 255, 255, 255, 255, 255])?;
        let mut target = crate::Offscreen::new(4, 1)?;
        let texture = target.create_texture(&image)?;
        let mut batch = TexturedBatch::default();
        batch.draw_image_region(
            texture,
            Rect::new(0., 0., 4., 1.),
            [-0.5, 0., 1.5, 1.],
            [255; 4],
        )?;
        target.draw_composition(&crate::Composition {
            clear: [9, 16, 33, 255],
            camera: crate::Camera::default(),
            layers: [crate::Layer::TexturedFlat(&batch)],
        })?;
        // u centers are -0.25, 0.25, 0.75, 1.25. The outer two clamp
        // to the edge texels. The inner two sit on texel centers.
        assert_eq!(target.pixel(0, 0), Some([0, 0, 0, 255]));
        assert_eq!(target.pixel(1, 0), Some([0, 0, 0, 255]));
        assert_eq!(target.pixel(2, 0), Some([255, 255, 255, 255]));
        assert_eq!(target.pixel(3, 0), Some([255, 255, 255, 255]));
        Ok(())
    }

    #[cfg(feature = "soft")]
    #[test]
    fn soft_one_by_one_texture_and_translucent_tint_blend_once() -> DrawResult {
        let image = crate::Image::new(1, 1, &[200, 100, 50, 128])?;
        let mut target = crate::Offscreen::new(4, 4)?;
        let texture = target.create_texture(&image)?;
        let mut batch = TexturedBatch::default();
        batch.draw_image(texture, Rect::new(0., 0., 4., 4.), [255; 4])?;
        target.draw_composition(&crate::Composition {
            clear: [0, 0, 0, 255],
            camera: crate::Camera::default(),
            layers: [crate::Layer::TexturedFlat(&batch)],
        })?;
        // One source-over blend per pixel, diagonal included: the
        // quad's shared edge must not blend twice.
        for y in 0..4 {
            for x in 0..4 {
                assert_close1(target.pixel(x, y).unwrap(), [100, 50, 25, 255]);
            }
        }
        Ok(())
    }

    #[cfg(feature = "soft")]
    #[test]
    fn soft_nonfinite_uv_draws_nothing() -> DrawResult {
        let image = soft_quad_image();
        let mut target = crate::Offscreen::new(2, 2)?;
        let texture = target.create_texture(&image)?;
        let vertex = |position, uv| TexturedVertex::new(position, [255; 4], uv);
        let mut batch = TexturedBatch::default();
        batch.triangle(
            texture,
            [
                vertex([0., 0., 0.], [0., 0.]),
                vertex([2., 0., 0.], [f32::NAN, 0.]),
                vertex([0., 2., 0.], [0., 1.]),
            ],
        )?;
        target.draw_composition(&crate::Composition {
            clear: [9, 16, 33, 255],
            camera: crate::Camera::default(),
            layers: [crate::Layer::TexturedFlat(&batch)],
        })?;
        assert_eq!(target.pixel(0, 0), Some([9, 16, 33, 255]));
        Ok(())
    }

    #[cfg(feature = "soft")]
    fn world_quad(z: f32, half: f32, tint: crate::Color) -> [TexturedVertex; 4] {
        let vertex = |x: f32, y: f32, uv| TexturedVertex::new([x, y, z], tint, uv);
        [
            vertex(-half, -half, [0., 1.]),
            vertex(half, -half, [1., 1.]),
            vertex(half, half, [1., 0.]),
            vertex(-half, half, [0., 0.]),
        ]
    }

    #[cfg(feature = "soft")]
    #[test]
    fn soft_world_textures_depth_test_like_world() -> DrawResult {
        let red = crate::Image::new(1, 1, &[255, 0, 0, 255])?;
        let green = crate::Image::new(1, 1, &[0, 255, 0, 255])?;
        let mut target = crate::Offscreen::new(16, 16)?;
        let red_texture = target.create_texture(&red)?;
        let green_texture = target.create_texture(&green)?;
        // Nearer quad (z 2, eye distance 4) drawn first, farther
        // quad (z 0, eye distance 6) second. The far fragments fail
        // strict LESS at the center, so green stays.
        let mut near_first = TexturedBatch::default();
        near_first.quad(green_texture, world_quad(2., 1., [255; 4]))?;
        near_first.quad(red_texture, world_quad(0., 1., [255; 4]))?;
        target.draw_composition(&crate::Composition {
            clear: [9, 16, 33, 255],
            camera: crate::Camera::default(),
            layers: [crate::Layer::TexturedWorld(&near_first)],
        })?;
        assert_eq!(target.pixel(8, 8), Some([0, 255, 0, 255]));
        // Reverse order: the near quad draws over the far one.
        let mut far_first = TexturedBatch::default();
        far_first.quad(red_texture, world_quad(0., 1., [255; 4]))?;
        far_first.quad(green_texture, world_quad(2., 1., [255; 4]))?;
        target.draw_composition(&crate::Composition {
            clear: [9, 16, 33, 255],
            camera: crate::Camera::default(),
            layers: [crate::Layer::TexturedWorld(&far_first)],
        })?;
        assert_eq!(target.pixel(8, 8), Some([0, 255, 0, 255]));
        assert_eq!(target.pixel(0, 0), Some([9, 16, 33, 255]));
        Ok(())
    }

    #[cfg(all(feature = "soft", feature = "mesh3d"))]
    #[test]
    fn soft_textured_world_view_matches_the_camera_world_draw() -> DrawResult {
        // The explicit view of the default camera must land the
        // same pixels as the camera world layer over the same
        // textured quad.
        let image = crate::Image::new(1, 1, &[30, 200, 90, 255])?;
        let mut target = crate::Offscreen::new(16, 16)?;
        let texture = target.create_texture(&image)?;
        let mut batch = TexturedBatch::default();
        batch.quad(texture, world_quad(0., 1., [255; 4]))?;
        let camera = crate::Camera::default();
        target.draw_composition(&crate::Composition {
            clear: [9, 16, 33, 255],
            camera,
            layers: [crate::Layer::TexturedWorld(&batch)],
        })?;
        let camera_pixels = target.pixels().to_vec();
        let view = camera.view();
        target.draw_composition(&crate::Composition {
            clear: [9, 16, 33, 255],
            camera,
            layers: [crate::Layer::TexturedWorldView(&batch, &view)],
        })?;
        assert_eq!(target.pixels(), camera_pixels.as_slice());
        assert_eq!(target.pixel(8, 8), Some([30, 200, 90, 255]));
        Ok(())
    }

    #[cfg(feature = "soft")]
    #[test]
    fn soft_world_uv_is_perspective_correct_on_a_tilted_quad() -> DrawResult {
        // Eight gray rows, row r at byte r*36, one texel wide. The
        // quad tilts away at the top: bottom edge at world y -2,
        // z 2 (eye distance 4), top edge at y 2, z -2 (distance 8),
        // on a 33 by 33 target with the default camera (distance 6).
        // At row 12 the screen center ray meets the plane at world
        // y about 0.83, so perspective-correct v is about 0.29 and
        // the texel row mixes rows 1 and 2 near 66. Affine screen
        // interpolation gives v about 0.17, mixing rows 0 and 1
        // near 32. The two readings are one texel apart, so this
        // pixel separates them.
        let mut pixels = [0u8; 8 * 4];
        for row in 0..8usize {
            pixels[row * 4..row * 4 + 4].copy_from_slice(&[
                (row * 36) as u8,
                (row * 36) as u8,
                (row * 36) as u8,
                255,
            ]);
        }
        let image = crate::Image::new(1, 8, &pixels)?;
        let mut target = crate::Offscreen::new(33, 33)?;
        let texture = target.create_texture(&image)?;
        let vertex = |position: [f32; 3], uv| TexturedVertex::new(position, [255; 4], uv);
        let corners = [
            vertex([-2., -2., 2.], [0., 1.]),
            vertex([2., -2., 2.], [1., 1.]),
            vertex([2., 2., -2.], [1., 0.]),
            vertex([-2., 2., -2.], [0., 0.]),
        ];
        let mut batch = TexturedBatch::default();
        batch.quad(texture, corners)?;
        target.draw_composition(&crate::Composition {
            clear: [9, 16, 33, 255],
            camera: crate::Camera::default(),
            layers: [crate::Layer::TexturedWorld(&batch)],
        })?;
        let center = target.pixel(16, 12).unwrap();
        assert_close1(center, [66, 66, 66, 255]);
        Ok(())
    }

    #[cfg(feature = "soft")]
    #[test]
    fn soft_texture_lifecycle_update_destroy_and_reuse() -> DrawResult {
        let mut image = crate::Image::new(1, 1, &[255, 0, 0, 255])?;
        let mut target = crate::Offscreen::new(1, 1)?;
        let texture = target.create_texture(&image)?;
        let mut batch = TexturedBatch::default();
        batch.draw_image(texture, Rect::new(0., 0., 1., 1.), [255; 4])?;
        fn scene<'a>(batch: &'a TexturedBatch) -> crate::Composition<'a, 1> {
            crate::Composition {
                clear: [0, 0, 0, 255],
                camera: crate::Camera::default(),
                layers: [crate::Layer::TexturedFlat(batch)],
            }
        }
        target.draw_composition(&scene(&batch))?;
        assert_eq!(target.pixel(0, 0), Some([255, 0, 0, 255]));
        // An image edit alone does not reach the soft copy. The
        // update call moves it, mirroring the GPU upload contract.
        image.pixels_mut()[0] = 0;
        target.draw_composition(&scene(&batch))?;
        assert_eq!(target.pixel(0, 0), Some([255, 0, 0, 255]));
        target.update_texture(texture, &image)?;
        target.draw_composition(&scene(&batch))?;
        assert_eq!(target.pixel(0, 0), Some([0, 0, 0, 255]));
        // Updating from a different image is rejected.
        let other = crate::Image::new(1, 1, &[0; 4])?;
        assert_eq!(
            target.update_texture(texture, &other),
            Err(Error::InvalidImage)
        );
        // Destroy invalidates the handle before the next clear.
        target.destroy_texture(texture)?;
        assert_eq!(
            target.draw_composition(&scene(&batch)),
            Err(Error::InvalidTexture)
        );
        assert_eq!(target.pixel(0, 0), Some([0, 0, 0, 255]));
        assert_eq!(target.destroy_texture(texture), Err(Error::InvalidTexture));
        // A replacement may reuse the slot. The old handle stays
        // invalid through its generation.
        let renewed = target.create_texture(&other)?;
        assert_ne!(renewed, texture);
        assert_eq!(
            target.update_texture(texture, &other),
            Err(Error::InvalidTexture)
        );
        let mut renewed_batch = TexturedBatch::default();
        renewed_batch.draw_image(renewed, Rect::new(0., 0., 1., 1.), [255; 4])?;
        target.draw_composition(&scene(&renewed_batch))?;
        assert_eq!(target.pixel(0, 0), Some([0, 0, 0, 255]));
        Ok(())
    }

    #[cfg(feature = "soft")]
    #[test]
    fn soft_textured_pixels_do_not_depend_on_thread_count() -> DrawResult {
        let image = soft_quad_image();
        let mut batch = TexturedBatch::default();
        let mut first = crate::Offscreen::new(32, 32)?;
        let texture = first.create_texture(&image)?;
        batch.draw_image(texture, Rect::new(2., 2., 28., 28.), [200, 180, 160, 200])?;
        let scene = crate::Composition {
            clear: [9, 16, 33, 255],
            camera: crate::Camera::default(),
            layers: [crate::Layer::TexturedFlat(&batch)],
        };
        first.draw_composition(&scene)?;
        #[cfg(feature = "std")]
        let want = first.pixels().to_vec();
        #[cfg(feature = "std")]
        {
            let mut threaded = crate::Offscreen::with_threads(32, 32, 4)?;
            let threaded_texture = threaded.create_texture(&image)?;
            // Same draw through this target's own handle.
            let mut threaded_batch = TexturedBatch::default();
            threaded_batch.draw_image(
                threaded_texture,
                Rect::new(2., 2., 28., 28.),
                [200, 180, 160, 200],
            )?;
            threaded.draw_composition(&crate::Composition {
                clear: [9, 16, 33, 255],
                camera: crate::Camera::default(),
                layers: [crate::Layer::TexturedFlat(&threaded_batch)],
            })?;
            assert_eq!(threaded.pixels(), want.as_slice());
        }
        Ok(())
    }

    #[cfg(feature = "soft")]
    #[test]
    fn soft_textured_draw_on_a_strided_surface_keeps_padding() -> DrawResult {
        let image = crate::Image::new(1, 1, &[10, 20, 30, 255])?;
        let mut state = crate::SoftState::new();
        let texture = state.create_texture(&image)?;
        let mut batch = TexturedBatch::default();
        batch.draw_image(texture, Rect::new(0., 0., 2., 2.), [255; 4])?;
        // Two visible pixels per row, stride 13 leaves five padding
        // bytes per row. The slice starts mid-buffer.
        let mut buffer = [0xAAu8; 64];
        {
            let mut surface =
                crate::SurfaceMut::new_with_state(&mut state, &mut buffer[3..], 2, 2, 13)?;
            surface.draw_composition(&crate::Composition {
                clear: [0, 0, 0, 255],
                camera: crate::Camera::default(),
                layers: [crate::Layer::TexturedFlat(&batch)],
            })?;
        }
        assert_eq!(&buffer[..3], &[0xAA; 3]);
        assert_eq!(&buffer[3..11], &[10, 20, 30, 255, 10, 20, 30, 255]);
        assert_eq!(&buffer[11..16], &[0xAA; 5]);
        assert_eq!(&buffer[16..24], &[10, 20, 30, 255, 10, 20, 30, 255]);
        Ok(())
    }

    #[cfg(feature = "soft")]
    #[test]
    fn soft_textured_draws_convert_to_every_storage_format() -> DrawResult {
        // One translucent texel over a transparent clear. The
        // blend result is the same color in every format, stored
        // premultiplied or straight and in RGBA or BGRA byte
        // order. Straight storage keeps the source color exact,
        // premultiplied storage scales it by alpha 128.
        let image = crate::Image::new(1, 1, &[200, 100, 50, 128])?;
        let cases: [(crate::PixelFormat, crate::Color); 4] = [
            (crate::PixelFormat::Rgba8Premultiplied, [100, 50, 25, 128]),
            (crate::PixelFormat::Bgra8Premultiplied, [25, 50, 100, 128]),
            (crate::PixelFormat::Rgba8Straight, [200, 100, 50, 128]),
            (crate::PixelFormat::Bgra8Straight, [50, 100, 200, 128]),
        ];
        for (format, want) in cases {
            let mut target = crate::Offscreen::new_with_format(2, 2, format)?;
            let texture = target.create_texture(&image)?;
            let mut batch = TexturedBatch::default();
            batch.draw_image(texture, Rect::new(0., 0., 2., 2.), [255; 4])?;
            target.draw_composition(&crate::Composition {
                clear: [0, 0, 0, 0],
                camera: crate::Camera::default(),
                layers: [crate::Layer::TexturedFlat(&batch)],
            })?;
            for y in 0..2 {
                for x in 0..2 {
                    let at = ((y * 2 + x) * 4) as usize;
                    assert_close1(target.pixels()[at..at + 4].try_into().unwrap(), want);
                }
            }
        }
        Ok(())
    }

    #[cfg(feature = "soft")]
    #[test]
    fn soft_textured_world_and_surface_draw_in_bgra_straight() -> DrawResult {
        // Opaque texels land byte-swapped in BGRA straight
        // storage through both the world layer and a borrowed
        // surface whose state issued the handle.
        let image = crate::Image::new(1, 1, &[200, 100, 50, 255])?;
        let mut state = crate::SoftState::new();
        let texture = state.create_texture(&image)?;
        let mut batch = TexturedBatch::default();
        batch.quad(texture, world_quad(0., 1., [255; 4]))?;
        let mut buffer = [0u8; 16 * 16 * 4];
        {
            let mut surface = crate::SurfaceMut::new_with_state_and_format(
                &mut state,
                &mut buffer,
                16,
                16,
                16 * 4,
                crate::PixelFormat::Bgra8Straight,
            )?;
            surface.draw_composition(&crate::Composition {
                clear: [0, 0, 0, 0],
                camera: crate::Camera::default(),
                layers: [crate::Layer::TexturedWorld(&batch)],
            })?;
        }
        let at = ((8 * 16 + 8) * 4) as usize;
        assert_eq!(&buffer[at..at + 4], &[50, 100, 200, 255]);
        Ok(())
    }

    #[cfg(feature = "soft")]
    #[test]
    fn soft_empty_textured_layers_still_draw_nothing() -> DrawResult {
        let mut target = crate::Offscreen::new(2, 2)?;
        let batch = TexturedBatch::default();
        target.draw_composition(&crate::Composition {
            clear: [1, 2, 3, 255],
            camera: crate::Camera::default(),
            layers: [
                crate::Layer::TexturedFlat(&batch),
                crate::Layer::TexturedWorld(&batch),
            ],
        })?;
        assert_eq!(target.pixel(0, 0), Some([1, 2, 3, 255]));
        Ok(())
    }

    #[test]
    fn draw_image_maps_corners_to_uv_without_flipping_rows() {
        let mut batch = TexturedBatch::default();
        batch
            .draw_image(texture(0), Rect::new(10., 20., 30., 40.), [9; 4])
            .unwrap();
        let v = batch.vertices();
        assert_eq!(v.len(), 6);
        // Triangle order ABC, ACD. A is the top left (smallest x and y).
        assert_eq!(v[0].position, [10., 20., 0.]);
        assert_eq!(v[0].uv, [0., 0.]);
        assert_eq!(v[1].position, [40., 20., 0.]);
        assert_eq!(v[1].uv, [1., 0.]);
        assert_eq!(v[2].position, [40., 60., 0.]);
        assert_eq!(v[2].uv, [1., 1.]);
        assert_eq!(v[5].position, [10., 60., 0.]);
        assert_eq!(v[5].uv, [0., 1.]);
        assert!(v.iter().all(|v| v.color == [9; 4]));
        assert_eq!(
            batch.chunks,
            &[Chunk {
                texture: texture(0),
                first: 0,
                count: 6
            }]
        );
    }

    #[test]
    fn same_texture_merges_and_other_texture_splits_chunks() {
        let mut batch = TexturedBatch::default();
        let dst = Rect::new(0., 0., 8., 8.);
        batch.draw_image(texture(0), dst, [255; 4]).unwrap();
        batch.draw_image(texture(0), dst, [255; 4]).unwrap();
        batch
            .triangle(texture(1), [TexturedVertex::default(); 3])
            .unwrap();
        batch
            .triangle(texture(0), [TexturedVertex::default(); 3])
            .unwrap();
        assert_eq!(
            batch.chunks,
            &[
                Chunk {
                    texture: texture(0),
                    first: 0,
                    count: 12
                },
                Chunk {
                    texture: texture(1),
                    first: 12,
                    count: 3
                },
                Chunk {
                    texture: texture(0),
                    first: 15,
                    count: 3
                },
            ]
        );
        batch.truncate_triangles(4);
        assert_eq!(batch.chunks.len(), 1);
        assert_eq!(batch.chunks[0].count, 12);
        batch.truncate_triangles(2);
        assert_eq!(batch.chunks[0].count, 6);
        batch.truncate_triangles(1);
        assert_eq!(batch.chunks[0].count, 3);
        batch.clear();
        assert!(batch.vertices().is_empty() && batch.chunks.is_empty());
    }

    #[test]
    fn failed_reservation_leaves_the_batch_intact() {
        let mut batch = TexturedBatch::default();
        batch
            .draw_image(texture(0), Rect::new(0., 0., 1., 1.), [255; 4])
            .unwrap();
        let before = batch.vertices().to_vec();
        let revision = batch.revision;
        for n in [usize::MAX, usize::MAX / 3, usize::MAX / 32] {
            assert!(batch.reserve_triangles(n).is_err());
        }
        assert_eq!(batch.vertices(), before.as_slice());
        assert_eq!(batch.chunks.len(), 1);
        assert_eq!(batch.revision, revision);
    }

    #[test]
    fn reserving_chunks_keeps_later_draws_allocation_free() {
        let mut batch = TexturedBatch::default();
        batch
            .draw_image(texture(0), Rect::new(0., 0., 1., 1.), [255; 4])
            .unwrap();
        batch.reserve_triangles(64).unwrap();
        assert!(batch.chunks.capacity() >= batch.chunks.len() + 64);
        let chunks = batch.chunks.as_ptr();
        let vertices = batch.vertices().as_ptr();
        for slot in 1..=8 {
            batch
                .triangle(texture(slot), [TexturedVertex::default(); 3])
                .unwrap();
        }
        assert_eq!(batch.chunks.len(), 9);
        assert_eq!(batch.chunks.as_ptr(), chunks);
        assert_eq!(batch.vertices().as_ptr(), vertices);
    }

    #[test]
    fn random_append_and_truncate_sequences_keep_chunks_tiled() {
        let mut rng = TestRng::new(0x7e22);
        for _ in 0..150 {
            let mut batch = TexturedBatch::default();
            let mut model: Vec<Chunk> = Vec::new();
            let mut vertices = 0usize;
            let mut revision = 0u64;
            for _ in 0..40 {
                let before = batch.vertices().to_vec();
                let before_chunks = batch.chunks.to_vec();
                match rng.below(8) {
                    0 | 1 => {
                        let tex = texture(rng.below(3) as u32);
                        batch.triangle(tex, [TexturedVertex::default(); 3]).unwrap();
                        revision += 1;
                        if let Some(last) = model
                            .last_mut()
                            .filter(|c| c.texture == tex && c.first + c.count == vertices as u32)
                        {
                            last.count += 3;
                        } else {
                            model.push(Chunk {
                                texture: tex,
                                first: vertices as u32,
                                count: 3,
                            });
                        }
                        vertices += 3;
                    }
                    2 => {
                        let tex = texture(rng.below(3) as u32);
                        batch
                            .draw_image(tex, Rect::new(0., 0., 2., 2.), [255; 4])
                            .unwrap();
                        revision += 1;
                        if let Some(last) = model
                            .last_mut()
                            .filter(|c| c.texture == tex && c.first + c.count == vertices as u32)
                        {
                            last.count += 6;
                        } else {
                            model.push(Chunk {
                                texture: tex,
                                first: vertices as u32,
                                count: 6,
                            });
                        }
                        vertices += 6;
                    }
                    3 => {
                        let n = rng.below(vertices / 3 + 2);
                        batch.truncate_triangles(n);
                        let len = n * 3;
                        if len < vertices {
                            revision += 1;
                            vertices = len;
                            model.retain(|c| (c.first as usize) < len);
                            if let Some(last) = model.last_mut()
                                && (last.first + last.count) as usize > len
                            {
                                last.count = (len - last.first as usize) as u32;
                            }
                        }
                    }
                    4 => {
                        batch.clear();
                        if vertices > 0 {
                            revision += 1;
                        }
                        vertices = 0;
                        model.clear();
                    }
                    5 => {
                        let start = rng.below(vertices + 2);
                        let end = start + rng.below(3);
                        let result = batch.edit(start..end).is_some();
                        assert_eq!(result, end <= vertices);
                        if result && end > start {
                            revision += 1;
                        }
                    }
                    6 => {
                        assert!(batch.reserve_triangles(usize::MAX).is_err());
                        assert_eq!(batch.vertices(), before.as_slice());
                        assert_eq!(batch.chunks, before_chunks.as_slice());
                        assert_eq!(batch.revision, revision);
                    }
                    _ => {
                        let uv = [0., 0., f32::NAN, 1.];
                        assert_eq!(
                            batch.draw_image_region(
                                texture(0),
                                Rect::new(0., 0., 1., 1.),
                                uv,
                                [255; 4]
                            ),
                            Err(Error::InvalidGeometry)
                        );
                        assert_eq!(batch.vertices(), before.as_slice());
                        assert_eq!(batch.chunks, before_chunks.as_slice());
                        assert_eq!(batch.revision, revision);
                    }
                }
                assert_eq!(batch.vertices().len(), vertices);
                assert_eq!(batch.chunks, model.as_slice());
                assert_eq!(batch.revision, revision);
                let mut first = 0u32;
                for chunk in &batch.chunks {
                    assert_eq!(chunk.first, first);
                    assert_eq!(chunk.count % 3, 0);
                    first += chunk.count;
                }
                assert_eq!(first as usize, vertices);
            }
        }
    }

    #[test]
    fn gpu_revision_follows_mutation_rules() {
        let mut batch = TexturedBatch::default();
        batch
            .draw_image(texture(0), Rect::new(0., 0., 4., 4.), [255; 4])
            .unwrap();
        let revision = batch.revision;
        assert!(batch.edit(6..7).is_none());
        assert_eq!(batch.revision, revision);
        batch.edit(0..3).unwrap()[0].uv = [0.5, 0.5];
        assert_eq!(batch.revision, revision + 1);
        batch
            .triangle(texture(0), [TexturedVertex::default(); 3])
            .unwrap();
        assert_eq!(batch.revision, revision + 2);
        batch.truncate_triangles(2);
        assert_eq!(batch.revision, revision + 3);
        assert_eq!(batch.chunks[0].count, 6);
    }
}
