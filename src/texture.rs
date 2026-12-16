use crate::{Color, DrawResult, Error, Rect};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

pub(crate) fn next_id() -> DrawResult<u64> {
    NEXT_ID
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
        .ok()
        .filter(|&n| n != 0)
        .ok_or(Error::CapacityOverflow)
}

/// A rectangle in texels inside an [`Image`]. The first row is the top row.
/// `ImageRect::new` only stores the values. The edit methods validate a
/// rect against the image size and return `Error::InvalidImage` without
/// changing any pixels on bad input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageRect {
    /// Left column.
    pub x: u32,
    /// Top row.
    pub y: u32,
    /// Number of texels per row.
    pub width: u32,
    /// Number of rows.
    pub height: u32,
}

impl ImageRect {
    /// Store a texel rectangle with its top-left corner at (`x`, `y`) and
    /// the given size in texels. No validation happens here. The `Image`
    /// edit methods reject zero sizes and rectangles that extend past the
    /// image.
    pub const fn new(x: u32, y: u32, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    const fn right(self) -> u32 {
        self.x.saturating_add(self.width)
    }

    const fn bottom(self) -> u32 {
        self.y.saturating_add(self.height)
    }

    fn union(self, other: Self) -> Self {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        Self {
            x,
            y,
            width: self.right().max(other.right()) - x,
            height: self.bottom().max(other.bottom()) - y,
        }
    }
}

/// One retained edit in an [`Image`] history: the rectangle that changed
/// and the image revision that the change produced. Revision zero marks an
/// empty slot, because real edits start at revision one. The sentinel keeps
/// the entry at 24 bytes with no `Option` discriminant padding.
#[derive(Clone, Copy)]
struct DirtyEntry {
    /// Revision produced by this edit, or zero for an empty slot.
    revision: u64,
    /// Rectangle the edit touched. Zero-sized in an empty slot.
    rect: ImageRect,
}

impl DirtyEntry {
    const EMPTY: Self = Self {
        revision: 0,
        rect: ImageRect::new(0, 0, 0, 0),
    };
}

/// What a renderer should upload to bring one texture to an image's
/// current revision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UploadPlan {
    /// The texture already holds the current revision. Upload nothing.
    Unchanged,
    /// Upload only this rectangle.
    Partial(ImageRect),
    /// Upload the whole image. The retained history cannot prove this
    /// texture current with a smaller rectangle.
    Full,
}

/// Owned straight RGBA pixels, row-major with the first row at the top. The size is
/// fixed at creation. Mutating the pixels advances the revision, which tells
/// a renderer holding a [`Texture`] of this image to upload the new pixels
/// once. Nothing is uploaded while the revision stays the same. Each texture
/// remembers the revision it last received, so several textures of one image
/// can catch up independently.
pub struct Image {
    id: u64,
    revision: u64,
    // Oldest texture revision the retained history can still prove current.
    // A texture below this revision takes a full upload.
    floor: u64,
    // Two most recent distinct rectangles. Unused entries precede live ones.
    history: [DirtyEntry; 2],
    width: u32,
    height: u32,
    pixels: Box<[u8]>,
}

impl Image {
    /// Copy packed straight RGBA bytes into an owned image. The length
    /// must be exactly `width * height * 4` and both dimensions must
    /// be nonzero. Premultiplied offscreen bytes convert with
    /// [`Offscreen::write_straight`](crate::Offscreen::write_straight)
    /// into a caller supplied buffer first.
    pub fn new(width: u32, height: u32, pixels: &[u8]) -> DrawResult<Self> {
        Self::validate_len(width, height, pixels.len())?;
        let mut owned = Vec::new();
        owned
            .try_reserve_exact(pixels.len())
            .map_err(|_| Error::OutOfMemory)?;
        owned.extend_from_slice(pixels);
        Self::from_validated(width, height, owned)
    }

    /// Adopt packed RGBA bytes with the first row at the top.
    pub fn from_vec(width: u32, height: u32, pixels: Vec<u8>) -> DrawResult<Self> {
        Self::validate_len(width, height, pixels.len())?;
        Self::from_validated(width, height, pixels)
    }

    fn validate_len(width: u32, height: u32, len: usize) -> DrawResult {
        let bytes = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4));
        if len == 0 || bytes != Some(len) {
            return Err(Error::InvalidImage);
        }
        Ok(())
    }

    fn from_validated(width: u32, height: u32, pixels: Vec<u8>) -> DrawResult<Self> {
        Ok(Self {
            id: next_id()?,
            revision: 0,
            floor: 0,
            history: [DirtyEntry::EMPTY; 2],
            width,
            height,
            pixels: pixels.into_boxed_slice(),
        })
    }

    /// Image width in pixels.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Image height in pixels.
    pub fn height(&self) -> u32 {
        self.height
    }

    /// RGBA bytes in row order, top row first.
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    fn validate_rect(&self, rect: ImageRect) -> DrawResult<usize> {
        let right = u64::from(rect.x) + u64::from(rect.width);
        let bottom = u64::from(rect.y) + u64::from(rect.height);
        let bytes = u64::from(rect.width)
            .checked_mul(u64::from(rect.height))
            .and_then(|texels| texels.checked_mul(4));
        match bytes {
            Some(bytes)
                if rect.width > 0
                    && rect.height > 0
                    && right <= u64::from(self.width)
                    && bottom <= u64::from(self.height)
                    && bytes <= usize::MAX as u64 =>
            {
                Ok(bytes as usize)
            }
            _ => Err(Error::InvalidImage),
        }
    }

    fn mark(&mut self, rect: ImageRect) {
        self.revision = self.revision.saturating_add(1);
        let revision = self.revision;
        if revision == u64::MAX {
            self.floor = revision;
            self.history = [DirtyEntry::EMPTY; 2];
            return;
        }
        let [older, newer] = self.history;
        if newer.rect != rect {
            // A repeated edit covers the older rectangle in full, so
            // losing its previous revision does not raise the floor.
            if older.rect != rect {
                self.floor = self.floor.max(older.revision);
            }
            self.history[0] = newer;
        }
        self.history[1] = DirtyEntry { revision, rect };
    }

    /// Copy packed RGBA bytes into a rectangle of the image. `pixels` holds
    /// tight rows of `rect.width` texels each, so its length must be exactly
    /// `rect.width * rect.height * 4`. The rows land at the matching image
    /// rows. A bad rectangle or length returns `Error::InvalidImage` and
    /// leaves the pixels and revision unchanged. A successful call advances
    /// the revision once, and the next texture update uploads only the
    /// edited rectangle when the texture's history still proves it current.
    pub fn write_rect(&mut self, rect: ImageRect, pixels: &[u8]) -> DrawResult {
        let bytes = self.validate_rect(rect)?;
        if bytes != pixels.len() {
            return Err(Error::InvalidImage);
        }
        let row_bytes = rect.width as usize * 4;
        let stride = self.width as usize * 4;
        for row in 0..rect.height as usize {
            let dst = (rect.y as usize + row) * stride + rect.x as usize * 4;
            let src = row * row_bytes;
            self.pixels[dst..dst + row_bytes].copy_from_slice(&pixels[src..src + row_bytes]);
        }
        self.mark(rect);
        Ok(())
    }

    /// Edit a rectangle in place. The closure runs once per row with that
    /// row's tight slice of `rect.width * 4` bytes. A bad rectangle returns
    /// `Error::InvalidImage` without running the closure or changing the
    /// image. The revision advances before the closure runs, so even a
    /// closure that panics leaves the edited rectangle marked dirty.
    pub fn edit_rect(&mut self, rect: ImageRect, mut edit: impl FnMut(&mut [u8])) -> DrawResult {
        self.validate_rect(rect)?;
        self.mark(rect);
        let row_bytes = rect.width as usize * 4;
        let stride = self.width as usize * 4;
        for row in 0..rect.height as usize {
            let start = (rect.y as usize + row) * stride + rect.x as usize * 4;
            edit(&mut self.pixels[start..start + row_bytes]);
        }
        Ok(())
    }

    /// Borrow the pixels for writing. Each call advances the revision once,
    /// no matter how many bytes change, so a renderer uploads at most once
    /// per edit batch. The whole image counts as the edited rectangle.
    pub fn pixels_mut(&mut self) -> &mut [u8] {
        let rect = ImageRect::new(0, 0, self.width, self.height);
        self.mark(rect);
        &mut self.pixels
    }

    // The smallest rectangle covering every retained edit after `revision`,
    // or None when the history cannot prove a stale texture current and the
    // caller must upload the whole image. Equal revisions are the caller's
    // unchanged case, not this query.
    pub(crate) fn dirty_rect_since(&self, revision: u64) -> Option<ImageRect> {
        if revision >= self.revision || revision < self.floor {
            return None;
        }
        let mut rect: Option<ImageRect> = None;
        for entry in &self.history {
            if entry.revision > revision {
                rect = Some(match rect {
                    None => entry.rect,
                    Some(current) => current.union(entry.rect),
                });
            }
        }
        rect
    }

    // The one upload decision. An unchanged texture
    // uploads nothing, a provably stale texture uploads only the smallest
    // rectangle covering its missed edits, and anything else uploads the
    // whole image.
    pub(crate) fn upload_plan(&self, uploaded_revision: u64) -> UploadPlan {
        if uploaded_revision == self.revision && self.revision != u64::MAX {
            return UploadPlan::Unchanged;
        }
        let full = ImageRect::new(0, 0, self.width, self.height);
        match self.dirty_rect_since(uploaded_revision) {
            Some(rect) if rect != full => UploadPlan::Partial(rect),
            _ => UploadPlan::Full,
        }
    }

    pub(crate) fn id(&self) -> u64 {
        self.id
    }

    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }
}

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

    fn touch(&mut self) {
        self.revision = self.revision.saturating_add(1);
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
        self.touch();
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
        let slice = self.vertices.get_mut(range)?;
        if !empty {
            self.revision = self.revision.saturating_add(1);
        }
        Some(slice)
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
        self.touch();
    }

    /// Remove every vertex and chunk. The storage stays allocated.
    pub fn clear(&mut self) {
        if !self.vertices.is_empty() {
            self.chunks.clear();
            self.vertices.clear();
            self.chunk_epoch = self.chunk_epoch.wrapping_add(1);
            self.touch();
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
    fn image_rejects_bad_sizes_before_allocating() {
        assert_eq!(Image::new(0, 2, &[0; 8]).err(), Some(Error::InvalidImage));
        assert_eq!(Image::new(2, 0, &[0; 8]).err(), Some(Error::InvalidImage));
        assert_eq!(Image::new(2, 2, &[0; 15]).err(), Some(Error::InvalidImage));
        assert_eq!(Image::new(2, 2, &[0; 17]).err(), Some(Error::InvalidImage));
        assert_eq!(
            Image::new(u32::MAX, u32::MAX, &[0; 4]).err(),
            Some(Error::InvalidImage)
        );
        assert_eq!(
            Image::new(u32::MAX, 2, &[0; 8]).err(),
            Some(Error::InvalidImage)
        );
        let image = Image::new(2, 1, &[1, 2, 3, 4, 5, 6, 7, 8]).unwrap();
        assert_eq!((image.width(), image.height()), (2, 1));
        assert_eq!(image.pixels(), &[1, 2, 3, 4, 5, 6, 7, 8]);
    }

    #[test]
    fn image_from_vec_validates_without_copying() {
        let image = Image::from_vec(2, 1, vec![1, 2, 3, 4, 5, 6, 7, 8]).unwrap();
        assert_eq!((image.width(), image.height()), (2, 1));
        assert_eq!(image.pixels(), &[1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(
            Image::from_vec(0, 1, vec![]).err(),
            Some(Error::InvalidImage)
        );
        assert_eq!(
            Image::from_vec(2, 1, vec![0; 7]).err(),
            Some(Error::InvalidImage)
        );
        assert_eq!(
            Image::from_vec(u32::MAX, u32::MAX, vec![0; 4]).err(),
            Some(Error::InvalidImage)
        );
    }

    #[test]
    fn offscreen_straight_bytes_feed_an_image() {
        use crate::{Batch, Offscreen};
        let mut batch = Batch::default();
        batch.rect(0., 0., 1., 1., [200, 100, 50, 0]).unwrap();
        batch.rect(1., 0., 1., 1., [255, 0, 0, 128]).unwrap();
        batch.rect(2., 0., 1., 1., [10, 20, 30, 255]).unwrap();
        let mut offscreen = Offscreen::new(3, 1).unwrap();
        offscreen.draw_batch(&batch);
        let mut straight = [0u8; 12];
        offscreen.write_straight(&mut straight).unwrap();
        let image = Image::new(3, 1, &straight).unwrap();
        assert_eq!(
            image.pixels(),
            &[0, 0, 0, 0, 255, 0, 0, 128, 10, 20, 30, 255]
        );
    }

    #[test]
    fn image_ids_are_unique_and_revision_tracks_edits() {
        let mut a = Image::new(1, 1, &[0; 4]).unwrap();
        let b = Image::new(1, 1, &[0; 4]).unwrap();
        assert_ne!(a.id(), b.id());
        assert_eq!(a.revision(), 0);
        a.pixels_mut()[0] = 9;
        assert_eq!(a.revision(), 1);
        let _ = a.pixels();
        assert_eq!(a.revision(), 1);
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
    fn write_rect_copies_tight_rows_and_validates_before_mutating() {
        let mut image = Image::new(4, 3, &[0; 48]).unwrap();
        let rect = ImageRect::new(1, 1, 2, 2);
        let source: Vec<u8> = (1..=16).collect();
        image.write_rect(rect, &source).unwrap();
        assert_eq!(image.revision(), 1);
        let row = |y: usize| &image.pixels()[y * 16..(y + 1) * 16];
        assert_eq!(row(0), &[0; 16]);
        assert_eq!(row(1), &[0, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8, 0, 0, 0, 0]);
        assert_eq!(
            row(2),
            &[0, 0, 0, 0, 9, 10, 11, 12, 13, 14, 15, 16, 0, 0, 0, 0]
        );
        assert_eq!(row(2)[4..], [9, 10, 11, 12, 13, 14, 15, 16, 0, 0, 0, 0]);
        let before = image.pixels().to_vec();
        for bad in [
            ImageRect::new(3, 0, 2, 1),
            ImageRect::new(0, 2, 1, 2),
            ImageRect::new(0, 0, 0, 1),
            ImageRect::new(0, 0, 1, 0),
            ImageRect::new(u32::MAX, 0, 2, 1),
            ImageRect::new(0, 0, u32::MAX, u32::MAX),
        ] {
            assert_eq!(
                image.write_rect(bad, &[0; 4]),
                Err(Error::InvalidImage),
                "{bad:?}"
            );
        }
        assert_eq!(image.write_rect(rect, &[0; 15]), Err(Error::InvalidImage));
        assert_eq!(image.write_rect(rect, &[0; 17]), Err(Error::InvalidImage));
        assert_eq!(image.pixels(), before.as_slice());
        assert_eq!(image.revision(), 1);
    }

    #[test]
    fn edit_rect_gives_tight_rows_and_invalid_rect_leaves_image_intact() {
        let mut image = Image::new(3, 2, &[0; 24]).unwrap();
        let mut seen = Vec::new();
        image
            .edit_rect(ImageRect::new(1, 0, 2, 2), |row| {
                seen.push(row.len());
                row.fill(7);
            })
            .unwrap();
        assert_eq!(seen, [8, 8]);
        assert_eq!(image.revision(), 1);
        assert_eq!(image.pixels()[0..4], [0; 4]);
        assert_eq!(image.pixels()[4..12], [7; 8]);
        assert_eq!(image.pixels()[12..16], [0; 4]);
        assert_eq!(image.pixels()[16..24], [7; 8]);
        let before = image.pixels().to_vec();
        assert_eq!(
            image.edit_rect(ImageRect::new(2, 0, 2, 1), |row| row.fill(9)),
            Err(Error::InvalidImage)
        );
        assert_eq!(image.pixels(), before.as_slice());
        assert_eq!(image.revision(), 1);
    }

    #[test]
    fn dirty_history_covers_stale_slots_and_falls_back_when_dropped() {
        let mut image = Image::new(8, 8, &[0; 256]).unwrap();
        let a = ImageRect::new(0, 0, 2, 2);
        let b = ImageRect::new(4, 4, 2, 2);
        let c = ImageRect::new(1, 6, 1, 1);
        image.write_rect(a, &[1; 16]).unwrap();
        assert_eq!(image.dirty_rect_since(0), Some(a));
        assert_eq!(image.dirty_rect_since(1), None);
        image.write_rect(b, &[2; 16]).unwrap();
        assert_eq!(image.dirty_rect_since(0), Some(ImageRect::new(0, 0, 6, 6)));
        assert_eq!(image.dirty_rect_since(1), Some(b));
        // Third edit drops the first from the two-entry history. A slot at
        // revision 0 missed a dropped edit, so it must take a full upload.
        // A slot at revision 1 already has the first edit and unions the rest.
        image.write_rect(c, &[3; 4]).unwrap();
        assert_eq!(image.dirty_rect_since(0), None);
        assert_eq!(image.dirty_rect_since(1), Some(ImageRect::new(1, 4, 5, 3)));
        assert_eq!(image.dirty_rect_since(2), Some(c));
        // Re-editing the same rectangle replaces its history entry.
        image.write_rect(c, &[4; 4]).unwrap();
        assert_eq!(image.dirty_rect_since(2), Some(c));
        assert_eq!(image.dirty_rect_since(1), Some(ImageRect::new(1, 4, 5, 3)));
    }

    #[test]
    fn alternating_rectangles_stay_retained_for_stale_textures() {
        let mut image = Image::new(8, 8, &[0; 256]).unwrap();
        let a = ImageRect::new(0, 0, 2, 2);
        let b = ImageRect::new(4, 4, 2, 2);
        let union = ImageRect::new(0, 0, 6, 6);
        for _ in 0..2 {
            image.write_rect(a, &[1; 16]).unwrap();
            image.write_rect(b, &[2; 16]).unwrap();
        }
        assert_eq!(image.revision(), 4);
        // Every texture older than the last edit holds at most the first
        // edits to these same two rectangles, and the current pixels in
        // both rectangles include every later edit. The union suffices at
        // any of those revisions, with no entry dropped along the way.
        for stale in 0..=2 {
            assert_eq!(image.dirty_rect_since(stale), Some(union), "rev {stale}");
        }
        assert_eq!(image.dirty_rect_since(3), Some(b));
        assert_eq!(image.upload_plan(0), UploadPlan::Partial(union));
        assert_eq!(image.upload_plan(4), UploadPlan::Unchanged);
        // A third distinct rectangle still drops the oldest entry and
        // forces older textures onto the full path.
        image
            .write_rect(ImageRect::new(7, 7, 1, 1), &[3; 4])
            .unwrap();
        assert_eq!(image.dirty_rect_since(0), None);
        assert_eq!(image.dirty_rect_since(3), Some(ImageRect::new(4, 4, 4, 4)));
    }

    #[test]
    fn edit_landing_on_max_revision_forces_full_upload() {
        let mut image = Image::new(2, 2, &[0; 16]).unwrap();
        let rect = ImageRect::new(0, 0, 1, 1);
        image.write_rect(rect, &[1; 4]).unwrap();
        image.revision = u64::MAX - 1;
        // Coalescing the same rectangle lands exactly on the ceiling.
        image.write_rect(rect, &[2; 4]).unwrap();
        assert_eq!(image.revision(), u64::MAX);
        assert_eq!(image.dirty_rect_since(1), None);
        assert_eq!(image.dirty_rect_since(u64::MAX - 1), None);
        assert_eq!(image.upload_plan(1), UploadPlan::Full);
        assert_eq!(image.upload_plan(u64::MAX), UploadPlan::Full);
        image.write_rect(rect, &[3; 4]).unwrap();
        assert_eq!(image.dirty_rect_since(1), None);
        assert_eq!(image.upload_plan(u64::MAX), UploadPlan::Full);
    }

    #[test]
    fn image_size_stays_within_56_bytes_of_the_pre_history_layout() {
        // The layout before the dirty history existed, field for field.
        #[repr(C)]
        struct Base {
            id: u64,
            revision: u64,
            width: u32,
            height: u32,
            pixels: Box<[u8]>,
        }
        assert_eq!(size_of::<DirtyEntry>(), 24);
        assert_eq!(size_of::<Image>() - size_of::<Base>(), 56);
    }

    #[test]
    fn whole_pixels_mutation_is_a_full_dirty_rect_and_saturation_forces_full() {
        let mut image = Image::new(2, 2, &[0; 16]).unwrap();
        image.pixels_mut()[0] = 9;
        assert_eq!(image.dirty_rect_since(0), Some(ImageRect::new(0, 0, 2, 2)));
        image.revision = u64::MAX - 1;
        image.pixels_mut()[0] = 8;
        image.pixels_mut()[0] = 7;
        assert_eq!(image.revision(), u64::MAX);
        assert_eq!(image.dirty_rect_since(0), None);
        assert_eq!(image.dirty_rect_since(u64::MAX), None);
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
