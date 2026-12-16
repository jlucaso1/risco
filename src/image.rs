use crate::{DrawResult, Error};
#[cfg(feature = "textures")]
use std::sync::atomic::{AtomicU64, Ordering};

// Identity and edit tracking exist only for GPU uploads. With the
// `image` feature alone an `Image` is plain pixel ownership: no id, no
// revision, no dirty history, and edits record nothing. Enabling
// `textures` (which enables `image`) adds the tracking back without
// changing the public API, so feature unification cannot change what
// CPU-only code observes.
#[cfg(feature = "textures")]
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

#[cfg(feature = "textures")]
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

    #[cfg(feature = "textures")]
    const fn right(self) -> u32 {
        self.x.saturating_add(self.width)
    }

    #[cfg(feature = "textures")]
    const fn bottom(self) -> u32 {
        self.y.saturating_add(self.height)
    }

    #[cfg(feature = "textures")]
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
#[cfg(feature = "textures")]
#[derive(Clone, Copy)]
struct DirtyEntry {
    /// Revision produced by this edit, or zero for an empty slot.
    revision: u64,
    /// Rectangle the edit touched. Zero-sized in an empty slot.
    rect: ImageRect,
}

#[cfg(feature = "textures")]
impl DirtyEntry {
    const EMPTY: Self = Self {
        revision: 0,
        rect: ImageRect::new(0, 0, 0, 0),
    };
}

/// What a renderer should upload to bring one texture to an image's
/// current revision.
#[cfg(feature = "textures")]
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

/// Owned straight RGBA pixels, row-major with the first row at the top.
/// The size is fixed at creation. Straight means the color channels are
/// not multiplied by alpha, unlike the premultiplied bytes stored by
/// [`Offscreen`](crate::Offscreen); convert with
/// [`Offscreen::write_straight`](crate::Offscreen::write_straight)
/// before handing premultiplied bytes to an image.
///
/// The `image` feature alone is CPU-only pixel ownership: import packed
/// RGBA bytes, edit a rectangle, and hand [`Image::pixels`] to another
/// module, with no window, GPU or native library involved. The
/// `textures` feature additionally tracks edits, so a renderer holding
/// a texture of this image uploads the new pixels once per edit batch
/// and several textures of one image catch up independently.
pub struct Image {
    #[cfg(feature = "textures")]
    id: u64,
    #[cfg(feature = "textures")]
    revision: u64,
    // Oldest texture revision the retained history can still prove current.
    // A texture below this revision takes a full upload.
    #[cfg(feature = "textures")]
    floor: u64,
    // Two most recent distinct rectangles. Unused entries precede live ones.
    #[cfg(feature = "textures")]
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

    /// Adopt packed straight RGBA bytes with the first row at the top.
    /// The length must be exactly `width * height * 4` and both
    /// dimensions must be nonzero. On a bad length the vector is
    /// dropped and `Error::InvalidImage` is returned.
    ///
    /// Adoption is copy-free only when the vector's capacity equals
    /// its length, as with `vec![...]` or a buffer reserved exactly.
    /// Excess capacity is released when the vector becomes the
    /// image's boxed slice, and that shrink may reallocate and copy
    /// the pixels once. Callers that need the no-copy path should
    /// hand over an exact-capacity vector; callers that only need
    /// correct pixels may pass any capacity.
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
            #[cfg(feature = "textures")]
            id: next_id()?,
            #[cfg(feature = "textures")]
            revision: 0,
            #[cfg(feature = "textures")]
            floor: 0,
            #[cfg(feature = "textures")]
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

    /// Straight RGBA bytes in row order, top row first. The length is
    /// exactly `width * height * 4`.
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

    #[cfg(not(feature = "textures"))]
    fn mark(&mut self, _rect: ImageRect) {}

    #[cfg(feature = "textures")]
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
    /// leaves the pixels unchanged. With `textures`, a successful call
    /// also records the edited rectangle once, so the next texture
    /// update uploads only that rectangle when the texture's history
    /// still proves it current.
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
    /// image. With `textures`, the rectangle is recorded before the
    /// closure runs, so even a closure that panics leaves it marked
    /// dirty for the next texture update.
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

    /// Borrow the straight RGBA pixels for writing. With `textures`,
    /// each call records the whole image as edited once, no matter how
    /// many bytes change, so a renderer uploads at most once per edit
    /// batch.
    pub fn pixels_mut(&mut self) -> &mut [u8] {
        let rect = ImageRect::new(0, 0, self.width, self.height);
        self.mark(rect);
        &mut self.pixels
    }

    // The smallest rectangle covering every retained edit after `revision`,
    // or None when the history cannot prove a stale texture current and the
    // caller must upload the whole image. Equal revisions are the caller's
    // unchanged case, not this query.
    #[cfg(feature = "textures")]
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
    #[cfg(feature = "textures")]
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

    #[cfg(feature = "textures")]
    pub(crate) fn id(&self) -> u64 {
        self.id
    }

    #[cfg(feature = "textures")]
    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn image_from_vec_adopts_exact_capacity_without_copying() {
        let bytes = vec![1, 2, 3, 4, 5, 6, 7, 8];
        let adopted = bytes.as_ptr();
        let image = Image::from_vec(2, 1, bytes).unwrap();
        assert_eq!(image.pixels().as_ptr(), adopted);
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
    fn image_from_vec_accepts_excess_capacity() {
        // Excess capacity is released on adoption and the shrink may
        // reallocate, so only the pixels and dimensions are pinned,
        // never the pointer.
        let mut bytes = Vec::with_capacity(64);
        bytes.extend_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
        assert!(bytes.capacity() > bytes.len());
        let image = Image::from_vec(2, 1, bytes).unwrap();
        assert_eq!((image.width(), image.height()), (2, 1));
        assert_eq!(image.pixels(), &[1, 2, 3, 4, 5, 6, 7, 8]);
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

    #[cfg(feature = "textures")]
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
    fn write_rect_copies_tight_rows_and_validates_before_mutating() {
        let mut image = Image::new(4, 3, &[0; 48]).unwrap();
        let rect = ImageRect::new(1, 1, 2, 2);
        let source: Vec<u8> = (1..=16).collect();
        image.write_rect(rect, &source).unwrap();
        #[cfg(feature = "textures")]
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
        #[cfg(feature = "textures")]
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
        #[cfg(feature = "textures")]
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
        #[cfg(feature = "textures")]
        assert_eq!(image.revision(), 1);
    }

    #[cfg(feature = "textures")]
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

    #[cfg(feature = "textures")]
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

    #[cfg(feature = "textures")]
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
    fn image_size_pays_for_tracking_only_with_textures() {
        assert_eq!(size_of::<ImageRect>(), 16);
        // Width, height and the boxed pixels: the whole CPU-only cost.
        #[cfg(not(feature = "textures"))]
        assert_eq!(size_of::<Image>(), 24);
        // Id, revision, floor and two 24-byte history entries add 72.
        #[cfg(feature = "textures")]
        {
            assert_eq!(size_of::<DirtyEntry>(), 24);
            assert_eq!(size_of::<Image>(), 96);
        }
    }

    // Two textures of one image catch up independently: each plan is a
    // function of that texture's uploaded revision alone, a failed edit
    // changes no plan, and an edit after one texture caught up does not
    // reopen the other texture's upload.
    #[cfg(feature = "textures")]
    #[test]
    fn textures_of_one_image_upload_independently() {
        let mut image = Image::new(16, 16, &[0; 1024]).unwrap();
        let (mut first, mut second) = (0u64, 0u64); // uploaded revisions
        let near = ImageRect::new(0, 0, 1, 1);
        let far = ImageRect::new(15, 15, 1, 1);
        image.write_rect(near, &[1; 4]).unwrap();
        assert_eq!(image.upload_plan(first), UploadPlan::Partial(near));
        assert_eq!(image.upload_plan(second), UploadPlan::Partial(near));
        first = image.revision(); // first texture uploads, second waits
        assert_eq!(image.upload_plan(first), UploadPlan::Unchanged);
        assert_eq!(image.upload_plan(second), UploadPlan::Partial(near));
        // A failed edit is not an edit for either texture.
        assert_eq!(
            image.write_rect(ImageRect::new(16, 0, 1, 1), &[2; 4]),
            Err(Error::InvalidImage)
        );
        assert_eq!(image.upload_plan(first), UploadPlan::Unchanged);
        assert_eq!(image.upload_plan(second), UploadPlan::Partial(near));
        image.write_rect(far, &[3; 4]).unwrap();
        assert_eq!(image.upload_plan(first), UploadPlan::Partial(far));
        // The waiting texture missed both distant edits: one bounding
        // rectangle, here the whole image, so the plan is full.
        assert_eq!(image.upload_plan(second), UploadPlan::Full);
        second = image.revision();
        assert_eq!(image.upload_plan(second), UploadPlan::Unchanged);
        assert_eq!(image.upload_plan(first), UploadPlan::Partial(far));
    }

    #[cfg(feature = "textures")]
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
}
