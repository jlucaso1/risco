use crate::{Color, DrawResult, Error, Rect};

// Keep the platform paths crate::texture::{next_id, UploadPlan} valid:
// identity and upload planning live with the pixels in `image`, while
// this module owns the renderer session/slot/generation handle and the
// textured batch.
pub(crate) use crate::image::{UploadPlan, next_id};

/// Handle to one GPU texture slot owned by the renderer that created it.
/// Handles follow an image across moves and become invalid when the owning
/// renderer is gone or the texture is destroyed. A destroyed slot can be
/// reused by a later texture on the same renderer. The generation counter
/// keeps an old handle from silently pointing at the replacement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Texture {
    session: u64,
    slot: u32,
    generation: u32,
}

impl Texture {
    pub(crate) const fn new(session: u64, slot: u32, generation: u32) -> Self {
        Self {
            session,
            slot,
            generation,
        }
    }

    pub(crate) const fn session(&self) -> u64 {
        self.session
    }

    pub(crate) const fn slot(&self) -> u32 {
        self.slot
    }

    pub(crate) const fn generation(&self) -> u32 {
        self.generation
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
    assert!(std::mem::offset_of!(TexturedVertex, color) == 12);
    assert!(std::mem::offset_of!(TexturedVertex, uv) == 16);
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
        Ok(std::array::from_fn(|i| {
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
    chunks: Vec<Chunk>,
    revision: u64,
    chunk_epoch: u64,
    id: u64,
    // Upload journal: the two most recent dirty ranges with the
    // revision each was recorded at, plus the oldest revision whose
    // later changes are still fully covered by those ranges. A
    // consumer older than `covered_from` cannot be planned and
    // receives a full copy instead.
    dirty: [(u64, std::ops::Range<u32>); 2],
    covered_from: u64,
}

impl TexturedBatch {
    /// Ensures room for more triangles and for one new chunk per triangle.
    pub fn reserve_triangles(&mut self, additional: usize) -> DrawResult {
        let free = self.vertices.capacity() - self.vertices.len();
        if additional > free / 3 {
            crate::grow_vertices(&mut self.vertices, additional.saturating_mul(3))?;
        }
        let free_chunks = self.chunks.capacity() - self.chunks.len();
        if additional > free_chunks {
            // try_reserve counts past the current length, not past the
            // current capacity.
            self.chunks
                .try_reserve(additional)
                .map_err(|_| Error::OutOfMemory)?;
        }
        Ok(())
    }

    #[cfg(all(
        any(target_os = "linux", target_os = "windows"),
        feature = "vector-font"
    ))]
    pub(crate) fn reserve_glyphs(&mut self, count: usize) -> DrawResult {
        if count == 0 {
            return Ok(());
        }
        let vertices = count.checked_mul(6).ok_or(Error::CapacityOverflow)?;
        if vertices > self.vertices.capacity() - self.vertices.len() {
            crate::grow_vertices(&mut self.vertices, vertices)?;
        }
        // All glyphs in one draw share a texture.
        if self.chunks.len() == self.chunks.capacity() {
            self.grow_chunks()?;
        }
        Ok(())
    }

    #[cold]
    fn grow_chunks(&mut self) -> DrawResult {
        self.chunks.try_reserve(1).map_err(|_| Error::OutOfMemory)
    }

    fn touch(&mut self, range: std::ops::Range<u32>) {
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
        let previous = std::mem::replace(&mut self.dirty[0], (revision, range));
        let dropped = std::mem::replace(&mut self.dirty[1], previous).0;
        // The dropped range's changes are no longer covered, so only
        // consumers at or past its revision can still be planned.
        self.covered_from = self.covered_from.max(dropped);
    }

    /// Dirty vertex ranges recorded after `since`, for partial upload
    /// into a consumer that already holds the batch at that revision.
    /// Returns None when the journal no longer covers every change
    /// after `since` and the consumer must copy the whole batch.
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
        if start + vertices.len() > self.vertices.capacity() {
            crate::grow_vertices(&mut self.vertices, vertices.len())?;
        }
        if !merged && self.chunks.len() == self.chunks.capacity() {
            self.grow_chunks()?;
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

    pub(crate) fn chunks(&self) -> &[Chunk] {
        &self.chunks
    }

    #[cfg(feature = "window")]
    pub(crate) fn chunk_epoch(&self) -> u64 {
        self.chunk_epoch
    }

    // Only the Vulkan backend compares these.
    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }

    pub(crate) fn id(&self) -> u64 {
        self.id
    }

    /// Mutably borrow a vertex range. Any successful borrow counts as one
    /// edit for upload purposes.
    pub fn edit(&mut self, range: std::ops::Range<usize>) -> Option<&mut [TexturedVertex]> {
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
        let first = batch.revision();
        batch.append(tex, &tri).unwrap();
        let second = batch.revision();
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
        let edited = batch.revision();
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
        let revision = batch.revision();
        assert_eq!(
            batch.draw_image_region(texture(1), rect, [0., 0., f32::NAN, 1.], [255; 4]),
            Err(Error::InvalidGeometry)
        );
        assert_eq!(
            batch.draw_image(texture(1), Rect::new(0., 0., -1., 2.), [255; 4]),
            Err(Error::InvalidGeometry)
        );
        assert_eq!(batch.revision(), revision);
        assert_eq!(batch.vertices().len(), 6);
        assert_eq!(batch.chunks().len(), 1);
    }

    #[test]
    fn offscreen_rejects_gpu_textures_before_clear() -> DrawResult {
        let mut target = crate::Offscreen::new(2, 2)?;
        let mut batch = TexturedBatch::default();
        batch.draw_image(texture(0), Rect::new(0., 0., 2., 2.), [255; 4])?;
        for layer in [
            crate::Layer::TexturedFlat(&batch),
            crate::Layer::TexturedWorld(&batch),
        ] {
            let scene = crate::Composition {
                clear: [255; 4],
                camera: crate::Camera::default(),
                layers: [layer],
            };
            assert_eq!(
                target.draw_composition(&scene),
                Err(Error::UnsupportedLayer)
            );
            assert_eq!(target.pixels(), &[0; 16]);
        }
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
            batch.chunks(),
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
            batch.chunks(),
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
        assert_eq!(batch.chunks().len(), 1);
        assert_eq!(batch.chunks()[0].count, 12);
        batch.truncate_triangles(2);
        assert_eq!(batch.chunks()[0].count, 6);
        batch.truncate_triangles(1);
        assert_eq!(batch.chunks()[0].count, 3);
        batch.clear();
        assert!(batch.vertices().is_empty() && batch.chunks().is_empty());
    }

    #[test]
    fn failed_reservation_leaves_the_batch_intact() {
        let mut batch = TexturedBatch::default();
        batch
            .draw_image(texture(0), Rect::new(0., 0., 1., 1.), [255; 4])
            .unwrap();
        let before = batch.vertices().to_vec();
        let revision = batch.revision();
        for n in [usize::MAX, usize::MAX / 3, usize::MAX / 32] {
            assert!(batch.reserve_triangles(n).is_err());
        }
        assert_eq!(batch.vertices(), before.as_slice());
        assert_eq!(batch.chunks().len(), 1);
        assert_eq!(batch.revision(), revision);
    }

    #[test]
    fn reserving_chunks_keeps_later_draws_allocation_free() {
        let mut batch = TexturedBatch::default();
        batch
            .draw_image(texture(0), Rect::new(0., 0., 1., 1.), [255; 4])
            .unwrap();
        batch.reserve_triangles(64).unwrap();
        assert!(batch.chunks.capacity() >= batch.chunks.len() + 64);
        let chunks = batch.chunks().as_ptr();
        let vertices = batch.vertices().as_ptr();
        for slot in 1..=8 {
            batch
                .triangle(texture(slot), [TexturedVertex::default(); 3])
                .unwrap();
        }
        assert_eq!(batch.chunks().len(), 9);
        assert_eq!(batch.chunks().as_ptr(), chunks);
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
                let before_chunks = batch.chunks().to_vec();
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
                        assert_eq!(batch.chunks(), before_chunks.as_slice());
                        assert_eq!(batch.revision(), revision);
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
                        assert_eq!(batch.chunks(), before_chunks.as_slice());
                        assert_eq!(batch.revision(), revision);
                    }
                }
                assert_eq!(batch.vertices().len(), vertices);
                assert_eq!(batch.chunks(), model.as_slice());
                assert_eq!(batch.revision(), revision);
                let mut first = 0u32;
                for chunk in batch.chunks() {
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
        let revision = batch.revision();
        assert!(batch.edit(6..7).is_none());
        assert_eq!(batch.revision(), revision);
        batch.edit(0..3).unwrap()[0].uv = [0.5, 0.5];
        assert_eq!(batch.revision(), revision + 1);
        batch
            .triangle(texture(0), [TexturedVertex::default(); 3])
            .unwrap();
        assert_eq!(batch.revision(), revision + 2);
        batch.truncate_triangles(2);
        assert_eq!(batch.revision(), revision + 3);
        assert_eq!(batch.chunks()[0].count, 6);
    }
}
