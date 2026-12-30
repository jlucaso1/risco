//! A font that rasterizes glyphs on demand into a bounded atlas page.
//!
//! [`DynamicFont`] is the dynamic counterpart of
//! [`VectorFont`](super::VectorFont). The fixed font packs a declared
//! charset once and never changes. This font starts empty and inserts
//! each glyph the first time shaped text needs it, evicting glyphs
//! older than the budget retention window when the page or the glyph
//! budget fills. A glyph stays pinned while geometry emitted from
//! earlier calls may still sample its cell, so one line whose
//! working set exceeds the page fails with [`Error::InvalidFont`]
//! instead of corrupting placements already emitted. Callers retire
//! geometry (clear or rebuild the batch) or refresh the text within
//! the window. Shaping and drawing leave the caller's batch
//! untouched on every error.
//!
//! Shaping is a deliberate subset, sized to what a coverage atlas can
//! show honestly without a shaping library:
//!
//! - Combining marks attach to their base glyph at the base pen
//!   position with zero advance, instead of advancing like letters.
//!   Marks with no glyph in any face are dropped, never drawn through
//!   the fallback character.
//! - Kerning uses the legacy FreeType pair table between logically
//!   adjacent glyphs of one face, as the fixed font does.
//! - The Latin ligatures `ff`, `fi`, `fl`, `ffi` and `ffl` (plus
//!   `st`) collapse to their single presentation glyph when a face
//!   holds it.
//! - Arabic letters take their isolated, initial, medial or final
//!   presentation form from the joining rules between neighbours,
//!   with the mandatory lam-alef ligature. A face without the
//!   presentation form glyph falls back to the base letter glyph.
//! - Emoji sequences (ZWJ chains, skin tones, keycaps, flags) form
//!   one grapheme cluster and draw the glyph of their first
//!   pictographic character, through the fallback chain when that
//!   character has no monochrome glyph. Colour emoji fonts cannot
//!   rasterize into one coverage channel, so their glyphs fail over
//!   to the next face or the fallback character the same way.
//! - Bidirectional ordering follows the subset in
//!   [`layout`](crate::layout): pure and mixed RTL text places glyphs
//!   in visual order, numbers keep their internal order, and every
//!   glyph carries the byte range of its grapheme cluster for cursor
//!   and selection mapping.
//!
//! Indic conjuncts, GPOS mark anchors and script-specific GSUB
//! features beyond the cases above are out of scope. They render as
//! their component glyphs in logical order inside the base direction
//! run, which keeps the text legible without claiming full shaping.
//!
//! Uploading: create the texture once with
//! `Renderer::create_dynamic_font_texture`, then call
//! `Renderer::update_dynamic_font_texture` after shaping or drawing
//! new text. It uploads only the atlas rectangle dirtied since that
//! texture last synced, or the whole page when the journal no longer
//! covers the gap (for example after many evictions).

use super::GLYPH_MARGIN;
use super::arabic_pf::ARABIC_PF;
use super::ft::{Face, Library};
use crate::layout::{bidi_visual_into, graphemes, in_ranges, is_extend, is_pictographic};
use crate::{Color, DrawResult, Error, Point, Rect, Size, Texture, TexturedBatch};
use std::{collections::HashMap, marker::PhantomData, ops::Range, path::Path, rc::Rc};

/// Byte budget of one [`DynamicFont`] atlas page and cache.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FontBudget {
    /// Atlas page width in texels, from 1 to 4096.
    pub atlas_width: u32,
    /// Atlas page height in texels, from 1 to 4096. The texel product
    /// is capped at 4096 by 4096, one coverage byte per texel.
    pub atlas_height: u32,
    /// Most glyphs held at once, from 1 to 65536.
    pub max_glyphs: usize,
    /// Retention window in shape, measure and draw calls (one tick
    /// per call). A glyph stays pinned against eviction while its
    /// idle age is at most this many ticks, because geometry already
    /// emitted still samples its atlas cell. Older glyphs are
    /// eviction candidates, least recently used first. When room is
    /// needed and every candidate is pinned, the call fails with
    /// [`Error::InvalidFont`] instead of substituting another glyph,
    /// so raise the budget or retire the geometry within the window.
    /// Zero pins only the call in flight and asserts that no live
    /// geometry references older glyphs.
    pub max_idle: u64,
}

impl Default for FontBudget {
    fn default() -> Self {
        Self {
            atlas_width: 1024,
            atlas_height: 1024,
            max_glyphs: 4096,
            max_idle: 64,
        }
    }
}

impl FontBudget {
    fn validate(&self) -> DrawResult {
        let texels = (self.atlas_width as u64)
            .checked_mul(self.atlas_height as u64)
            .ok_or(Error::InvalidFont)?;
        if !(1..=4096).contains(&self.atlas_width)
            || !(1..=4096).contains(&self.atlas_height)
            || texels > 4096 * 4096
            || !(1..=65536).contains(&self.max_glyphs)
        {
            return Err(Error::InvalidFont);
        }
        Ok(())
    }
}

/// Cache counters for one [`DynamicFont`]. A hit is a glyph reuse, a
/// miss is a rasterization attempt (successful or not), and an
/// eviction frees one cached glyph for room.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheStats {
    /// Glyph lookups served from the cache.
    pub hits: u64,
    /// Glyph rasterization attempts.
    pub misses: u64,
    /// Glyphs evicted to make room.
    pub evictions: u64,
    /// Glyphs cached right now.
    pub glyphs: usize,
    /// Glyph ceiling from the budget.
    pub max_glyphs: usize,
    /// Atlas page bytes (one coverage byte per texel).
    pub atlas_bytes: usize,
}

/// One shaped glyph, in visual order. `advance` is the pen advance
/// this glyph contributes (zero for combining marks). `dst` is in the
/// coordinates passed to the shaping call. `cluster` is the byte
/// range of the grapheme cluster the glyph belongs to, for cursor
/// and selection mapping. A glyph with no bitmap (a space) carries a
/// zero size and all zero UVs.
#[derive(Clone, Debug, PartialEq)]
pub struct ShapedGlyph {
    /// First source character this glyph draws.
    pub ch: char,
    /// Character whose raster is drawn. This is the presentation
    /// form or ligature character for shaped glyphs, and the
    /// fallback character when the source character has no glyph.
    pub glyph: char,
    /// Index of the face that supplied the glyph, in load order.
    pub face: u32,
    /// Byte range of the grapheme cluster in the source text.
    pub cluster: Range<usize>,
    /// Pen advance in atlas pixels. Zero for combining marks.
    pub advance: f32,
    /// Destination rectangle in shaping coordinates.
    pub dst: Rect,
    /// `[u0, v0, u1, v1]` selecting this glyph in the atlas page.
    pub uv: [f32; 4],
}

/// Metrics of one rasterized glyph. Mirrors
/// [`VectorGlyphInfo`](super::VectorGlyphInfo) for the dynamic cache.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DynGlyphInfo {
    /// Face index that supplied the glyph.
    pub face: u32,
    /// Character that was rasterized.
    pub glyph: char,
    /// Pen advance in atlas pixels.
    pub advance: f32,
    /// Distance from the pen to the left bitmap edge, in atlas pixels.
    pub bearing_x: f32,
    /// Distance from the baseline up to the top bitmap edge, in pixels.
    pub bearing_top: f32,
    /// Bitmap width and height in atlas pixels. Zero for a space.
    pub bitmap_size: Size,
    /// `[u0, v0, u1, v1]` in the atlas page. All zero with no bitmap.
    pub uv: [f32; 4],
}

/// What one dynamic atlas upload must copy for one texture. Only
/// the Vulkan renderer plans partial uploads; the CPU provider
/// path copies the whole page when the revision moves.
#[cfg(any(
    test,
    any(
        feature = "vulkan-host",
        feature = "metal-host",
        all(
            any(target_os = "linux", target_os = "windows", target_os = "macos"),
            feature = "window"
        )
    )
))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AtlasUpload {
    Unchanged,
    Rect(u32, u32, u32, u32),
    Full,
}

/// Why one rasterization attempt failed. Only `Unavailable` (the
/// face cannot rasterize this glyph into the page) may fail over to
/// the next candidate or the fallback character.
enum EnsureFail {
    Unavailable,
    Exhausted,
    Fatal(Error),
}

#[derive(Clone, Copy)]
struct Slot {
    face: u32,
    index: u32,
    glyph: char,
    advance: f32,
    bearing_x: i32,
    bearing_top: i32,
    width: u32,
    height: u32,
    x: u32,
    y: u32,
    last_used: u64,
}

impl Slot {
    // The cell is the bitmap plus its margin, so its size follows
    // from the bitmap size instead of being stored beside it.
    fn cell_size(&self) -> (u32, u32) {
        if self.width == 0 {
            (0, 0)
        } else {
            (
                self.width + 2 * GLYPH_MARGIN,
                self.height + 2 * GLYPH_MARGIN,
            )
        }
    }
}

#[derive(Clone, Copy)]
struct Item {
    slot: usize,
    face: u32,
    index: u32,
    glyph: char,
    src: char,
    advance: f32,
    bearing_x: i32,
    bearing_top: i32,
    cell_w: u32,
    cell_h: u32,
    mark: bool,
    seq: u32,
    first: usize,
    last: usize,
}

/// A scalable font with on-demand rasterization into one bounded
/// atlas page. See the module notes for the shaping subset and the
/// upload protocol. The font is neither `Send` nor `Sync`: load,
/// shape, measure and draw run on the creating thread, and the
/// FreeType faces close with the font.
pub struct DynamicFont {
    faces: Vec<Face>,
    _library: Library,
    thread: PhantomData<Rc<()>>,
    budget: FontBudget,
    coverage: Vec<u8>,
    free_rects: Vec<(u32, u32, u32, u32)>,
    slots: Vec<Option<Slot>>,
    free_slots: Vec<usize>,
    bitmap_glyphs: usize,
    cache: HashMap<(u32, u32), usize>,
    kern_cache: HashMap<(u32, u32, u32), f32>,
    fallback: Option<char>,
    #[cfg(any(
        feature = "vulkan-host",
        feature = "metal-host",
        all(
            any(target_os = "linux", target_os = "windows", target_os = "macos"),
            feature = "window"
        )
    ))]
    font_id: u64,
    pixel_size: u32,
    ascent: f32,
    descent: f32,
    line_height: f32,
    tick: u64,
    hits: u64,
    misses: u64,
    evictions: u64,
    revision: u64,
    dirty: [(u64, (u32, u32, u32, u32)); 2],
    covered_from: u64,
    dirty_pending: Option<(u32, u32, u32, u32)>,
    scratch: Vec<ShapedGlyph>,
    // Shaped glyphs staged for the FontProvider boundary, kept so
    // steady provider shaping reuses the storage. Only the
    // provider path reads it.
    #[cfg(feature = "font-provider")]
    provider_scratch: Vec<ShapedGlyph>,
    items: Vec<Item>,
    chars: Vec<char>,
    byte_starts: Vec<usize>,
    clusters: Vec<(usize, usize)>,
    cluster_of: Vec<usize>,
    forms: Vec<ArabicForm>,
    bidi_levels: Vec<u8>,
    bidi_class: Vec<crate::layout::Bidi>,
    bidi_visual: Vec<usize>,
    visual_clusters: Vec<usize>,
    seen: Vec<bool>,
    placed: Vec<bool>,
    item_offsets: Vec<usize>,
    item_ids: Vec<usize>,
    item_cursor: Vec<usize>,
    line_ranges: Vec<(usize, usize)>,
}

const MAX_FACES: usize = 16;
const MAX_KERN_ENTRIES: usize = 8192;

/// Process-wide font identity. Texture slots record the identity of
/// the font their revision counter belongs to, so updating a slot
/// from a different font never reads one font's journal against
/// another's revision. Only Vulkan texture slots record it, so
/// headless fonts mint no identity.
#[cfg(any(
    feature = "vulkan-host",
    feature = "metal-host",
    all(
        any(target_os = "linux", target_os = "windows", target_os = "macos"),
        feature = "window"
    )
))]
static NEXT_FONT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

type AtlasRect = (u32, u32, u32, u32);

fn rect_union(a: AtlasRect, b: AtlasRect) -> AtlasRect {
    let x0 = a.0.min(b.0);
    let y0 = a.1.min(b.1);
    let x1 = (a.0 + a.2).max(b.0 + b.2);
    let y1 = (a.1 + a.3).max(b.1 + b.3);
    (x0, y0, x1 - x0, y1 - y0)
}

#[cfg(any(
    feature = "vulkan-host",
    feature = "metal-host",
    all(
        any(target_os = "linux", target_os = "windows", target_os = "macos"),
        feature = "window"
    )
))]
fn mint_font_id() -> DrawResult<u64> {
    use std::sync::atomic::Ordering;
    // fetch_add always lands, unlike a single-attempt compare
    // exchange, which reports spurious failure under contention
    // when many fonts load at once (parallel tests do exactly that).
    let previous = NEXT_FONT_ID.fetch_add(1, Ordering::Relaxed);
    previous
        .checked_add(1)
        .filter(|&n| n != 0)
        .ok_or(Error::CapacityOverflow)
}

impl DynamicFont {
    /// Open the primary face at `pixel_size` with the default budget
    /// (a 1024 by 1024 page, 4096 glyphs) and `fallback` as the
    /// character drawn for source characters no face holds. `None`
    /// makes such characters fail with [`Error::InvalidFont`], like
    /// the fixed font without a fallback. The fallback character
    /// itself is resolved through the face chain on first use, so it
    /// need not exist in the primary face.
    pub fn load(path: &Path, pixel_size: u32, fallback: Option<char>) -> DrawResult<Self> {
        Self::with_budget(path, pixel_size, fallback, FontBudget::default())
    }

    /// Open the primary face with an explicit [`FontBudget`]. Fails
    /// with [`Error::InvalidFont`] for a pixel size outside 1 to 256,
    /// a budget outside its documented ranges, or a face FreeType
    /// cannot open or rasterize.
    pub fn with_budget(
        path: &Path,
        pixel_size: u32,
        fallback: Option<char>,
        budget: FontBudget,
    ) -> DrawResult<Self> {
        if !(1..=256).contains(&pixel_size) {
            return Err(Error::InvalidFont);
        }
        budget.validate()?;
        #[cfg(any(
            feature = "vulkan-host",
            feature = "metal-host",
            all(
                any(target_os = "linux", target_os = "windows", target_os = "macos"),
                feature = "window"
            )
        ))]
        let font_id = mint_font_id()?;
        let library = Library::init()?;
        let face = Face::new(&library, path)?;
        if !face.set_pixel_sizes(pixel_size) {
            return Err(Error::InvalidFont);
        }
        let Some((ascender, descender, height)) = face.raw_metrics() else {
            return Err(Error::InvalidFont);
        };
        let ascent = ascender as f32 / 64.;
        let descent = descender.checked_neg().ok_or(Error::InvalidFont)? as f32 / 64.;
        let mut line_height = height as f32 / 64.;
        if line_height <= 0. {
            line_height = ascent + descent.max(0.);
        }
        if !ascent.is_finite() || !line_height.is_finite() || line_height <= 0. {
            return Err(Error::InvalidFont);
        }
        let texels = (budget.atlas_width as usize)
            .checked_mul(budget.atlas_height as usize)
            .ok_or(Error::InvalidFont)?;
        let mut coverage = Vec::new();
        coverage
            .try_reserve_exact(texels)
            .map_err(|_| Error::OutOfMemory)?;
        coverage.resize(texels, 0);
        Ok(Self {
            faces: vec![face],
            _library: library,
            thread: PhantomData,
            budget,
            coverage,
            free_rects: vec![(0, 0, budget.atlas_width, budget.atlas_height)],
            slots: Vec::new(),
            free_slots: Vec::new(),
            bitmap_glyphs: 0,
            cache: HashMap::new(),
            kern_cache: HashMap::new(),
            fallback,
            #[cfg(any(
                feature = "vulkan-host",
                feature = "metal-host",
                all(
                    any(target_os = "linux", target_os = "windows", target_os = "macos"),
                    feature = "window"
                )
            ))]
            font_id,
            pixel_size,
            ascent,
            descent: descent.max(0.),
            line_height,
            tick: 0,
            hits: 0,
            misses: 0,
            evictions: 0,
            revision: 0,
            dirty: [(0, (0, 0, 0, 0)), (0, (0, 0, 0, 0))],
            covered_from: 0,
            dirty_pending: None,
            scratch: Vec::new(),
            #[cfg(feature = "font-provider")]
            provider_scratch: Vec::new(),
            items: Vec::new(),
            chars: Vec::new(),
            byte_starts: Vec::new(),
            clusters: Vec::new(),
            cluster_of: Vec::new(),
            forms: Vec::new(),
            bidi_levels: Vec::new(),
            bidi_class: Vec::new(),
            bidi_visual: Vec::new(),
            visual_clusters: Vec::new(),
            seen: Vec::new(),
            placed: Vec::new(),
            item_offsets: Vec::new(),
            item_ids: Vec::new(),
            item_cursor: Vec::new(),
            line_ranges: Vec::new(),
        })
    }

    /// Append one more face to the fallback chain at the same pixel
    /// size and return its face index. Characters resolve through
    /// faces in load order. Glyphs already cached keep their face.
    /// At most 16 faces. Fails with [`Error::InvalidFont`] and
    /// changes nothing when the face cannot open.
    pub fn add_fallback(&mut self, path: &Path) -> DrawResult<u32> {
        if self.faces.len() >= MAX_FACES {
            return Err(Error::InvalidFont);
        }
        let face = Face::new(&self._library, path)?;
        if !face.set_pixel_sizes(self.pixel_size) {
            return Err(Error::InvalidFont);
        }
        self.faces.push(face);
        Ok((self.faces.len() - 1) as u32)
    }

    /// Atlas pixel size passed at load.
    pub const fn pixel_size(&self) -> u32 {
        self.pixel_size
    }

    /// Distance from a line top to its baseline, in atlas pixels,
    /// from the primary face. Every face shares this baseline.
    pub const fn ascent(&self) -> f32 {
        self.ascent
    }

    /// Distance from the baseline to the descender line of the
    /// primary face. Positive.
    pub const fn descent(&self) -> f32 {
        self.descent
    }

    /// Baseline to baseline distance. One line measures this high.
    pub const fn line_height(&self) -> f32 {
        self.line_height
    }

    /// Atlas page width in texels.
    pub const fn atlas_width(&self) -> u32 {
        self.budget.atlas_width
    }

    /// Atlas page height in texels.
    pub const fn atlas_height(&self) -> u32 {
        self.budget.atlas_height
    }

    /// Cache counters and occupancy.
    pub fn stats(&self) -> CacheStats {
        CacheStats {
            hits: self.hits,
            misses: self.misses,
            evictions: self.evictions,
            glyphs: self.cache.len(),
            max_glyphs: self.budget.max_glyphs,
            atlas_bytes: self.coverage.len(),
        }
    }

    #[cfg(any(
        feature = "font-provider",
        any(
            feature = "vulkan-host",
            feature = "metal-host",
            all(
                any(target_os = "linux", target_os = "windows", target_os = "macos"),
                feature = "window"
            )
        )
    ))]
    pub(crate) fn atlas_pixels(&self) -> &[u8] {
        &self.coverage
    }

    #[cfg(any(
        test,
        feature = "font-provider",
        any(
            feature = "vulkan-host",
            feature = "metal-host",
            all(
                any(target_os = "linux", target_os = "windows", target_os = "macos"),
                feature = "window"
            )
        )
    ))]
    pub(crate) fn atlas_revision(&self) -> u64 {
        self.revision
    }

    #[cfg(any(
        feature = "vulkan-host",
        feature = "metal-host",
        all(
            any(target_os = "linux", target_os = "windows", target_os = "macos"),
            feature = "window"
        )
    ))]
    pub(crate) const fn font_id(&self) -> u64 {
        self.font_id
    }

    #[cfg(any(
        test,
        any(
            feature = "vulkan-host",
            feature = "metal-host",
            all(
                any(target_os = "linux", target_os = "windows", target_os = "macos"),
                feature = "window"
            )
        )
    ))]
    pub(crate) fn atlas_upload_since(&self, since: u64) -> AtlasUpload {
        if since == self.revision {
            return AtlasUpload::Unchanged;
        }
        if since < self.covered_from {
            return AtlasUpload::Full;
        }
        let mut union: Option<(u32, u32, u32, u32)> = None;
        for &(rev, rect) in &self.dirty {
            if rev > since && rect.2 > 0 && rect.3 > 0 {
                union = Some(match union {
                    None => rect,
                    Some(known) => rect_union(known, rect),
                });
            }
        }
        match union {
            Some((x, y, w, h)) => AtlasUpload::Rect(x, y, w, h),
            None => AtlasUpload::Full,
        }
    }

    /// Metrics of one already rasterized character, resolved through
    /// the face chain without rasterizing. Returns `None` until a
    /// shape, measure or draw call has needed the glyph.
    pub fn glyph_info(&self, ch: char) -> Option<DynGlyphInfo> {
        let (candidates, count) = self.candidates(ch, None);
        candidates[..count]
            .iter()
            .find_map(|&(face, index)| self.cached_info(face, index))
    }

    /// Metrics of one exact face's cached glyph, with no fallback
    /// resolution. The provider id lookup needs this: the same
    /// character can be cached in several faces, and resolving
    /// through the chain would answer with the first face's glyph
    /// instead of the one the id names.
    fn cached_info(&self, face: u32, index: u32) -> Option<DynGlyphInfo> {
        let &slot_id = self.cache.get(&(face, index))?;
        let slot = self.slots[slot_id].as_ref()?;
        Some(DynGlyphInfo {
            face,
            glyph: slot.glyph,
            advance: slot.advance,
            bearing_x: slot.bearing_x as f32,
            bearing_top: slot.bearing_top as f32,
            bitmap_size: Size {
                width: slot.width as f32,
                height: slot.height as f32,
            },
            uv: self.slot_uv(slot),
        })
    }

    fn slot_uv(&self, slot: &Slot) -> [f32; 4] {
        let (cell_w, cell_h) = slot.cell_size();
        if cell_w == 0 {
            return [0.; 4];
        }
        [
            slot.x as f32 / self.budget.atlas_width as f32,
            slot.y as f32 / self.budget.atlas_height as f32,
            (slot.x + cell_w) as f32 / self.budget.atlas_width as f32,
            (slot.y + cell_h) as f32 / self.budget.atlas_height as f32,
        ]
    }

    /// Evict every glyph idle longer than the budget TTL and return
    /// how many were freed. Automatic eviction applies the same
    /// preference when room runs out, so this is for callers that
    /// want to release the page between scenes. Texture uploads see
    /// the freed rectangles as dirty.
    pub fn trim_idle(&mut self) -> usize {
        let tick = self.tick;
        let max_idle = self.budget.max_idle;
        let victims: Vec<usize> = self
            .slots
            .iter()
            .enumerate()
            .filter_map(|(id, slot)| {
                slot.as_ref()
                    .filter(|s| tick.saturating_sub(s.last_used) > max_idle)
                    .map(|_| id)
            })
            .collect();
        let freed = victims.len();
        for id in victims {
            self.evict(id);
        }
        self.flush_dirty();
        freed
    }

    /// Size of `text` at the atlas pixel size, without drawing.
    /// Rasterizes the glyphs the text needs, like shaping does.
    /// Lines split on `'\n'`, `"\r\n"` counts as one ending, and the
    /// height is one [`line_height`](Self::line_height) per line.
    pub fn measure(&mut self, text: &str) -> DrawResult<Size> {
        self.shape_impl(text, Point { x: 0., y: 0. })
    }

    /// Shape `text` with its first line top at `origin`, in visual
    /// order, replacing the contents of `out`. The returned size is
    /// the measured size in shaping coordinates. On error `out` is
    /// empty and the cache keeps the glyphs rasterized so far.
    /// Callers that shape the same text every frame can reuse one
    /// `out` buffer and stay allocation free after warmup.
    pub fn shape_into(
        &mut self,
        out: &mut Vec<ShapedGlyph>,
        text: &str,
        origin: Point,
    ) -> DrawResult<Size> {
        out.clear();
        let size = self.shape_impl(text, origin)?;
        out.append(&mut self.scratch);
        Ok(size)
    }

    /// Draw `text` with its first line top at (`x`, `y`) and return
    /// its measured size. Reserves every quad before writing any, so
    /// a failure leaves the batch intact.
    pub fn draw(
        &mut self,
        batch: &mut TexturedBatch,
        texture: Texture,
        text: &str,
        x: f32,
        y: f32,
        tint: Color,
    ) -> DrawResult<Size> {
        batch
            .canvas()
            .draw_dynamic_text(self, texture, text, Point { x, y }, tint)
    }

    /// Accumulate one dirtied cell without journaling yet. Inserts
    /// journal once per shape call (see `flush_dirty`), because one
    /// wave of new glyphs would otherwise push its own sync point
    /// out of the two-entry journal and force a full upload.
    fn note_dirty(&mut self, rect: AtlasRect) {
        self.dirty_pending = Some(match self.dirty_pending {
            Some(cur) => rect_union(cur, rect),
            None => rect,
        });
    }

    fn flush_dirty(&mut self) {
        let Some(rect) = self.dirty_pending.take() else {
            return;
        };
        self.revision = self.revision.saturating_add(1);
        let revision = self.revision;
        if self.dirty[0].0 == revision {
            self.dirty[0].1 = rect_union(self.dirty[0].1, rect);
            return;
        }
        let previous = core::mem::replace(&mut self.dirty[0], (revision, rect));
        let dropped = core::mem::replace(&mut self.dirty[1], previous).0;
        self.covered_from = self.covered_from.max(dropped);
    }

    fn zero_rect(&mut self, x: u32, y: u32, w: u32, h: u32) {
        let stride = self.budget.atlas_width as usize;
        for row in 0..h as usize {
            let start = (y as usize + row) * stride + x as usize;
            if let Some(slice) = self.coverage.get_mut(start..start + w as usize) {
                slice.fill(0);
            }
        }
    }

    fn alloc_cell(&mut self, cell_w: u32, cell_h: u32) -> Option<(u32, u32)> {
        let mut best: Option<(usize, u64, u32, u32)> = None;
        for (i, &(x, y, w, h)) in self.free_rects.iter().enumerate() {
            if w >= cell_w && h >= cell_h {
                let score = (w as u64 * h as u64, y, x);
                if best.is_none_or(|(_, a, b, c)| score < (a, b, c)) {
                    best = Some((i, score.0, score.1, score.2));
                }
            }
        }
        let (i, ..) = best?;
        let (x, y, w, h) = self.free_rects.swap_remove(i);
        if w > cell_w {
            self.free_rects.push((x + cell_w, y, w - cell_w, cell_h));
        }
        if h > cell_h {
            self.free_rects.push((x, y + cell_h, w, h - cell_h));
        }
        Some((x, y))
    }

    fn free_cell(&mut self, rect: (u32, u32, u32, u32)) {
        self.free_rects.push(rect);
        // Coalesce touching neighbours so a freed shelf can host a
        // wider glyph again. Free lists stay small (at most two
        // entries per cached glyph), so the quadratic pass is fine.
        let mut merged = true;
        while merged {
            merged = false;
            'outer: for i in 0..self.free_rects.len() {
                for j in (i + 1)..self.free_rects.len() {
                    let a = self.free_rects[i];
                    let b = self.free_rects[j];
                    let joined = if a.1 == b.1 && a.3 == b.3 && a.0 + a.2 == b.0 {
                        Some((a.0, a.1, a.2 + b.2, a.3))
                    } else if b.1 == a.1 && b.3 == a.3 && b.0 + b.2 == a.0 {
                        Some((b.0, b.1, b.2 + a.2, a.3))
                    } else if a.0 == b.0 && a.2 == b.2 && a.1 + a.3 == b.1 {
                        Some((a.0, a.1, a.2, a.3 + b.3))
                    } else if b.0 == a.0 && b.2 == a.2 && b.1 + b.3 == a.1 {
                        Some((b.0, b.1, b.2, b.3 + a.3))
                    } else {
                        None
                    };
                    if let Some(rect) = joined {
                        self.free_rects.swap_remove(j);
                        self.free_rects[i] = rect;
                        merged = true;
                        break 'outer;
                    }
                }
            }
        }
    }

    /// Pick one eviction victim: the least recently used glyph past
    /// the retention window. Glyphs inside the window stay pinned,
    /// because batches drawn earlier still sample their cells, and
    /// glyphs touched by the call in flight are never candidates.
    fn victim(&self) -> Option<usize> {
        let mut best: Option<(u64, usize)> = None;
        for (id, slot) in self.slots.iter().enumerate() {
            let Some(slot) = slot else { continue };
            if slot.last_used >= self.tick {
                continue;
            }
            let idle = self.tick.saturating_sub(slot.last_used);
            if idle <= self.budget.max_idle {
                continue;
            }
            if best.is_none_or(|(seen, _)| slot.last_used < seen) {
                best = Some((slot.last_used, id));
            }
        }
        best.map(|(_, id)| id)
    }

    fn evict(&mut self, id: usize) {
        let Some(slot) = self.slots[id].take() else {
            return;
        };
        self.cache.remove(&(slot.face, slot.index));
        self.evictions += 1;
        let (cell_w, cell_h) = slot.cell_size();
        if cell_w > 0 {
            self.bitmap_glyphs = self.bitmap_glyphs.saturating_sub(1);
            self.zero_rect(slot.x, slot.y, cell_w, cell_h);
            self.note_dirty((slot.x, slot.y, cell_w, cell_h));
            self.free_cell((slot.x, slot.y, cell_w, cell_h));
        }
        self.free_slots.push(id);
        // With no bitmap glyphs left, edge coalescing alone may
        // leave the empty page fragmented into slivers no glyph
        // fits (bitmapless survivors like spaces hold no cells).
        // The whole page is free by construction, so say so.
        if self.bitmap_glyphs == 0 {
            self.free_rects.clear();
            self.free_rects
                .push((0, 0, self.budget.atlas_width, self.budget.atlas_height));
        }
    }

    fn ensure(&mut self, face: u32, index: u32, glyph: char) -> Result<usize, EnsureFail> {
        if let Some(&id) = self.cache.get(&(face, index)) {
            self.hits += 1;
            if let Some(slot) = &mut self.slots[id] {
                slot.last_used = self.tick;
            }
            return Ok(id);
        }
        self.misses += 1;
        let mut area_left = self.coverage.len();
        let staged = self.faces[face as usize]
            .load_glyph_index(
                index,
                glyph,
                &mut area_left,
                (self.budget.atlas_width, self.budget.atlas_height),
            )
            .map_err(|error| match error {
                Error::OutOfMemory => EnsureFail::Fatal(Error::OutOfMemory),
                _ => EnsureFail::Unavailable,
            })?;
        let (cell_w, cell_h) = if staged.width == 0 {
            (0, 0)
        } else {
            (
                staged.width + 2 * GLYPH_MARGIN,
                staged.height + 2 * GLYPH_MARGIN,
            )
        };
        while self.cache.len() >= self.budget.max_glyphs {
            let Some(id) = self.victim() else {
                return Err(EnsureFail::Exhausted);
            };
            self.evict(id);
        }
        let cell = if cell_w == 0 {
            (0, 0)
        } else {
            loop {
                if let Some(cell) = self.alloc_cell(cell_w, cell_h) {
                    break cell;
                }
                let Some(id) = self.victim() else {
                    return Err(EnsureFail::Exhausted);
                };
                self.evict(id);
            }
        };
        if cell_w > 0 {
            self.zero_rect(cell.0, cell.1, cell_w, cell_h);
            let stride = self.budget.atlas_width as usize;
            let width = staged.width as usize;
            for row in 0..staged.height as usize {
                let dst = (cell.1 as usize + GLYPH_MARGIN as usize + row) * stride
                    + cell.0 as usize
                    + GLYPH_MARGIN as usize;
                if let (Some(src), Some(out)) = (
                    staged.gray.get(row * width..row * width + width),
                    self.coverage.get_mut(dst..dst + width),
                ) {
                    out.copy_from_slice(src);
                }
            }
            self.note_dirty((cell.0, cell.1, cell_w, cell_h));
        }
        let slot = Slot {
            face,
            index,
            glyph,
            advance: staged.advance,
            bearing_x: staged.bearing_x,
            bearing_top: staged.bearing_top,
            width: staged.width,
            height: staged.height,
            x: cell.0,
            y: cell.1,
            last_used: self.tick,
        };
        let id = match self.free_slots.pop() {
            Some(id) => {
                self.slots[id] = Some(slot);
                id
            }
            None => {
                self.slots.push(Some(slot));
                self.slots.len() - 1
            }
        };
        if cell_w > 0 {
            self.bitmap_glyphs += 1;
        }
        self.cache.insert((face, index), id);
        Ok(id)
    }

    /// Faces holding `ch`, preferred face first, then load order,
    /// in a stack array sized by the face ceiling. No allocation.
    fn candidates(&self, ch: char, preferred: Option<u32>) -> ([(u32, u32); MAX_FACES], usize) {
        let mut out = [(0, 0); MAX_FACES];
        let mut count = 0usize;
        if let Some(face) = preferred
            && (face as usize) < self.faces.len()
        {
            let index = self.faces[face as usize].char_index(ch);
            if index != 0 {
                out[count] = (face, index);
                count += 1;
            }
        }
        for face in 0..self.faces.len() as u32 {
            if Some(face) == preferred || count >= MAX_FACES {
                continue;
            }
            let index = self.faces[face as usize].char_index(ch);
            if index != 0 {
                out[count] = (face, index);
                count += 1;
            }
        }
        (out, count)
    }

    fn first_face(&self, ch: char) -> Option<u32> {
        self.faces
            .iter()
            .position(|face| face.char_index(ch) != 0)
            .map(|i| i as u32)
    }

    /// First candidate whose rasterization succeeds, with its slot.
    /// A face that cannot rasterize the glyph fails over to the next
    /// candidate, but cache exhaustion and allocation failure
    /// propagate: substituting the fallback character for a glyph
    /// another face holds would silently corrupt the text.
    fn resolve_and_ensure(
        &mut self,
        ch: char,
        preferred: Option<u32>,
    ) -> DrawResult<Option<(usize, u32, u32)>> {
        let (candidates, count) = self.candidates(ch, preferred);
        for &(face, index) in &candidates[..count] {
            match self.ensure(face, index, ch) {
                Ok(slot) => return Ok(Some((slot, face, index))),
                Err(EnsureFail::Unavailable) => continue,
                Err(EnsureFail::Exhausted) => return Err(Error::InvalidFont),
                Err(EnsureFail::Fatal(error)) => return Err(error),
            }
        }
        Ok(None)
    }

    fn kern(&mut self, face: u32, left: u32, right: u32) -> DrawResult<f32> {
        let key = (face, left, right);
        if let Some(&value) = self.kern_cache.get(&key) {
            return Ok(value);
        }
        let value = self.faces[face as usize]
            .kern(left, right)
            .ok_or(Error::InvalidFont)?;
        if self.kern_cache.len() >= MAX_KERN_ENTRIES {
            self.kern_cache.clear();
        }
        self.kern_cache.insert(key, value);
        Ok(value)
    }

    fn shape_impl(&mut self, text: &str, origin: Point) -> DrawResult<Size> {
        self.tick = self.tick.saturating_add(1);
        self.scratch.clear();
        if !text.is_empty() && !(origin.x.is_finite() && origin.y.is_finite()) {
            return Err(Error::InvalidGeometry);
        }
        // Split lines on '\n', folding a preceding '\r' into the
        // ending. A lone '\r' stays an ordinary character.
        self.line_ranges.clear();
        let mut start = 0usize;
        for (i, ch) in text.char_indices() {
            if ch == '\n' {
                let end = if i > start && text.as_bytes()[i - 1] == b'\r' {
                    i - 1
                } else {
                    i
                };
                self.line_ranges.push((start, end));
                start = i + 1;
            }
        }
        self.line_ranges.push((start, text.len()));
        let mut widest = 0f32;
        let mut line_result = Ok(());
        for line_no in 0..self.line_ranges.len() {
            let (lo, hi) = self.line_ranges[line_no];
            match self.shape_line(&text[lo..hi], lo, origin, line_no as f32) {
                Ok(width) => widest = widest.max(width),
                Err(error) => {
                    line_result = Err(error);
                    break;
                }
            }
        }
        // Glyphs rasterized before the failure are real atlas
        // contents. Journal them on both paths so a texture update
        // right after the error still uploads the partial wave
        // instead of reporting the font unchanged.
        self.flush_dirty();
        line_result?;
        let height = self.line_height * self.line_ranges.len() as f32;
        let size = Size {
            width: widest,
            height,
        };
        if size.width.is_finite() && size.height.is_finite() {
            Ok(size)
        } else {
            Err(Error::CapacityOverflow)
        }
    }

    fn shape_line(
        &mut self,
        line: &str,
        base_byte: usize,
        origin: Point,
        line_no: f32,
    ) -> DrawResult<f32> {
        self.chars.clear();
        self.byte_starts.clear();
        for (byte, ch) in line.char_indices() {
            self.chars.push(ch);
            self.byte_starts.push(base_byte + byte);
        }
        let n = self.chars.len();
        self.clusters.clear();
        self.cluster_of.clear();
        self.cluster_of.resize(n, 0);
        // Cluster byte ranges ascend with the char byte starts, so
        // one pointer walk maps both ends.
        let mut cursor = 0usize;
        for range in graphemes(line) {
            while cursor < n && self.byte_starts[cursor] < base_byte + range.start {
                cursor += 1;
            }
            let lo = cursor;
            while cursor < n && self.byte_starts[cursor] < base_byte + range.end {
                cursor += 1;
            }
            let id = self.clusters.len();
            self.clusters.push((lo, cursor));
            for slot in &mut self.cluster_of[lo..cursor] {
                *slot = id;
            }
        }
        self.forms.clear();
        self.forms.resize(n, ArabicForm::Isolated);
        compute_arabic_forms(&self.chars, &mut self.forms);
        self.items.clear();
        // Levels come first: glyph selection at odd levels mirrors
        // punctuation (Rule L4), so items need their levels ready.
        bidi_visual_into(
            &self.chars,
            &mut self.bidi_levels,
            &mut self.bidi_visual,
            &mut self.bidi_class,
        );
        self.generate_items()?;
        self.seen.clear();
        self.seen.resize(self.clusters.len(), false);
        self.visual_clusters.clear();
        for idx in 0..self.bidi_visual.len() {
            let ci = self.bidi_visual[idx];
            let cid = self.cluster_of[ci];
            if !self.seen[cid] {
                self.seen[cid] = true;
                self.visual_clusters.push(cid);
            }
        }
        self.placed.clear();
        self.placed.resize(self.items.len(), false);
        self.build_item_index();
        let mut pen = 0f32;
        let mut prev_nonmark: Option<(u32, u32, u32)> = None;
        let mut anchor = 0f32;
        let mut last_base_rect: Option<Rect> = None;
        for idx in 0..self.visual_clusters.len() {
            let cid = self.visual_clusters[idx];
            let start = self.item_offsets[cid];
            let end = self.item_offsets[cid + 1];
            for pos in start..end {
                let item_idx = self.item_ids[pos];
                if self.placed[item_idx] {
                    continue;
                }
                let item = self.items[item_idx];
                self.placed[item_idx] = true;
                if !item.mark {
                    if let Some((pseq, pface, pindex)) = prev_nonmark
                        && pface == item.face
                    {
                        let pair = if item.seq == pseq + 1 {
                            Some((pindex, item.index))
                        } else if pseq == item.seq + 1 {
                            Some((item.index, pindex))
                        } else {
                            None
                        };
                        if let Some((l, r)) = pair {
                            pen += self.kern(item.face, l, r)?;
                        }
                    }
                    anchor = pen;
                    pen += item.advance;
                    prev_nonmark = Some((item.seq, item.face, item.index));
                }
                let Some(slot) = self.slots[item.slot].as_ref() else {
                    return Err(Error::InvalidFont);
                };
                let uv = self.slot_uv(slot);
                // Without GPOS anchors, mark glyphs from different
                // scripts are authored against different origins:
                // Latin accents bear negatively from the pen after
                // the base advance, while Arabic and Hebrew vowel
                // marks in DejaVu bear positively from the base
                // origin. Choose whichever origin puts the mark
                // centre closer to the base centre; the pen here is
                // still exactly the base end state, before any
                // kerning for the next base glyph.
                let glyph_origin = if item.mark {
                    match last_base_rect {
                        Some(base_rect) => {
                            let centre = base_rect.origin.x + base_rect.size.width * 0.5;
                            let half = item.cell_w as f32 * 0.5;
                            let at_anchor = origin.x + anchor + item.bearing_x as f32
                                - GLYPH_MARGIN as f32
                                + half;
                            let at_pen =
                                origin.x + pen + item.bearing_x as f32 - GLYPH_MARGIN as f32 + half;
                            if (at_pen - centre).abs() <= (at_anchor - centre).abs() {
                                pen
                            } else {
                                anchor
                            }
                        }
                        None => pen,
                    }
                } else {
                    anchor
                };
                let dst = Rect::new(
                    origin.x + glyph_origin + item.bearing_x as f32 - GLYPH_MARGIN as f32,
                    origin.y + line_no * self.line_height + self.ascent
                        - item.bearing_top as f32
                        - GLYPH_MARGIN as f32,
                    item.cell_w as f32,
                    item.cell_h as f32,
                );
                if !dst.origin.x.is_finite() || !dst.origin.y.is_finite() {
                    return Err(Error::CapacityOverflow);
                }
                if !item.mark {
                    last_base_rect = Some(dst);
                }
                self.scratch.push(ShapedGlyph {
                    ch: item.src,
                    glyph: item.glyph,
                    face: item.face,
                    cluster: self.item_cluster(item_idx),
                    advance: if item.mark { 0. } else { item.advance },
                    dst,
                    uv,
                });
            }
        }
        if !pen.is_finite() {
            return Err(Error::CapacityOverflow);
        }
        Ok(pen.max(0.))
    }

    /// Index items by the clusters they touch, in logical item
    /// order within each cluster. Placement then visits each item
    /// once instead of rescanning the whole line per cluster.
    /// Items spanning merged clusters (ligatures, lam-alef) appear
    /// under every touched cluster and place at the first visit.
    fn build_item_index(&mut self) {
        let clusters = self.clusters.len();
        self.item_offsets.clear();
        self.item_offsets.resize(clusters + 1, 0);
        for item in &self.items {
            let first = self.cluster_of[item.first];
            let last = self.cluster_of[item.last];
            for cid in first..=last {
                self.item_offsets[cid + 1] += 1;
            }
        }
        for i in 1..self.item_offsets.len() {
            let prev = self.item_offsets[i - 1];
            self.item_offsets[i] += prev;
        }
        let total = self.item_offsets.last().copied().unwrap_or(0);
        self.item_ids.clear();
        self.item_ids.resize(total, 0);
        self.item_cursor.clear();
        self.item_cursor
            .extend_from_slice(&self.item_offsets[..clusters]);
        for (idx, item) in self.items.iter().enumerate() {
            let first = self.cluster_of[item.first];
            let last = self.cluster_of[item.last];
            for cid in first..=last {
                let slot = self.item_cursor[cid];
                self.item_ids[slot] = idx;
                self.item_cursor[cid] += 1;
            }
        }
    }

    fn item_cluster(&self, item_idx: usize) -> Range<usize> {
        // Every glyph claims the union of the grapheme clusters its
        // consumed chars touch, so a base and its marks share one
        // range and a ligature spans the merged clusters.
        let item = &self.items[item_idx];
        let first_cid = self.cluster_of[item.first];
        let last_cid = self.cluster_of[item.last];
        let (lo, _) = self.clusters[first_cid];
        let (_, hi) = self.clusters[last_cid];
        if lo >= hi {
            let at = self.byte_starts[item.first];
            return at..at;
        }
        self.byte_starts[lo]..self.char_byte_end(hi - 1)
    }

    fn char_byte_end(&self, char_idx: usize) -> usize {
        self.byte_starts[char_idx] + self.chars[char_idx].len_utf8()
    }

    fn generate_items(&mut self) -> DrawResult {
        let n = self.chars.len();
        let mut seq = 0u32;
        let mut i = 0usize;
        while i < n {
            let ch = self.chars[i];
            if is_zero_width(ch) {
                i += 1;
                continue;
            }
            let cid = self.cluster_of[i];
            let (clo, chi) = self.clusters[cid];
            // Emoji and flag sequences draw their first character
            // and claim the whole cluster.
            if i == clo && is_sequence_cluster(&self.chars[clo..chi]) {
                self.push_resolved(ch, i, i, &mut seq)?;
                i = chi;
                continue;
            }
            if is_extend(ch) {
                // Combining mark, with or without a base in its
                // cluster: attach at the base pen, or drop when
                // no face holds it. Marks are never drawn through
                // the fallback character, and a cluster-leading
                // mark fails no harder than a trailing one.
                if let Some((slot_id, _, _)) = self.resolve_and_ensure(ch, None)? {
                    self.push_item(slot_id, ch, i, i, true, seq);
                }
                i += 1;
                continue;
            }
            if let Some(end) = self.latin_ligature(i, &mut seq)? {
                i = end;
                continue;
            }
            if let Some(end) = self.arabic_item(i, &mut seq)? {
                i = end;
                continue;
            }
            if ch == '\t' {
                self.push_resolved(' ', i, i, &mut seq)?;
                if let Some(item) = self.items.last_mut() {
                    item.src = '\t';
                }
                i += 1;
                continue;
            }
            if ch.is_control() {
                i += 1;
                continue;
            }
            self.push_resolved(ch, i, i, &mut seq)?;
            i += 1;
        }
        Ok(())
    }

    fn push_item(
        &mut self,
        slot_id: usize,
        src: char,
        first: usize,
        last: usize,
        mark: bool,
        seq: u32,
    ) {
        let slot = self.slots[slot_id].as_ref().expect("resolved slot");
        let (cell_w, cell_h) = slot.cell_size();
        self.items.push(Item {
            slot: slot_id,
            face: slot.face,
            index: slot.index,
            glyph: slot.glyph,
            src,
            advance: slot.advance,
            bearing_x: slot.bearing_x,
            bearing_top: slot.bearing_top,
            cell_w,
            cell_h,
            mark,
            seq,
            first,
            last,
        });
    }

    /// Resolve `ch` through the chain (then the fallback character)
    /// and push one base item covering chars `first..=last`.
    fn push_resolved(&mut self, ch: char, first: usize, last: usize, seq: &mut u32) -> DrawResult {
        // Rule L4 selects the mirrored glyph before anything is
        // rasterized: caching the unmirrored glyph first would
        // spend a slot the pair then cannot claim, and silently
        // keeping the wrong glyph under exhaustion would corrupt
        // the text. Exhaustion therefore propagates from the
        // mirrored resolution just like any other glyph.
        let mirror = if self
            .bidi_levels
            .get(first)
            .is_some_and(|level| level % 2 == 1)
        {
            crate::layout::mirrored_pair(ch)
        } else {
            None
        };
        let mut resolved = match mirror {
            Some(mirror) => match self.resolve_and_ensure(mirror, self.first_face(ch))? {
                found @ Some(_) => found,
                None => self.resolve_and_ensure(ch, None)?,
            },
            None => self.resolve_and_ensure(ch, None)?,
        };
        if resolved.is_none()
            && let Some(fb) = self.fallback
            && fb != ch
        {
            resolved = self.resolve_and_ensure(fb, None)?;
        }
        let Some((slot_id, _, _)) = resolved else {
            return Err(Error::InvalidFont);
        };
        self.push_item(slot_id, ch, first, last, false, *seq);
        *seq += 1;
        if let Some(item) = self.items.last_mut() {
            item.src = ch;
        }
        Ok(())
    }

    fn latin_ligature(&mut self, i: usize, seq: &mut u32) -> DrawResult<Option<usize>> {
        const LIGATURES: &[(&[char], char)] = &[
            (&['f', 'f', 'i'], '\u{FB03}'),
            (&['f', 'f', 'l'], '\u{FB04}'),
            (&['f', 'f'], '\u{FB00}'),
            (&['f', 'i'], '\u{FB01}'),
            (&['f', 'l'], '\u{FB02}'),
            (&['s', 't'], '\u{FB06}'),
        ];
        let first = self.chars[i];
        if first != 'f' && first != 's' {
            return Ok(None);
        }
        for &(text, lig) in LIGATURES {
            if self.chars.get(i..i + text.len()) != Some(text) {
                continue;
            }
            let preferred = self.first_face(first);
            let Some((slot_id, _, _)) = self.resolve_and_ensure(lig, preferred)? else {
                continue;
            };
            self.push_item(slot_id, first, i, i + text.len() - 1, false, *seq);
            *seq += 1;
            return Ok(Some(i + text.len()));
        }
        Ok(None)
    }

    fn arabic_item(&mut self, i: usize, seq: &mut u32) -> DrawResult<Option<usize>> {
        let ch = self.chars[i];
        let Ok(idx) = ARABIC_PF.binary_search_by_key(&ch, |&(base, _)| base) else {
            return Ok(None);
        };
        let forms = ARABIC_PF[idx].1;
        // Lam-alef: mandatory ligature over the next letter.
        if ch == '\u{0644}'
            && let Some((alef_idx, lig)) = lam_alef(&self.chars, i)
        {
            let preferred = self.first_face(ch);
            if let Some((slot_id, _, _)) = self.resolve_and_ensure(lig, preferred)? {
                self.push_item(slot_id, ch, i, alef_idx, false, *seq);
                *seq += 1;
                // Marks between lam and alef attach to the
                // ligature like marks after it would.
                for m in (i + 1)..alef_idx {
                    let mc = self.chars[m];
                    if is_extend(mc)
                        && !is_zero_width(mc)
                        && let Some((mid, _, _)) = self.resolve_and_ensure(mc, None)?
                    {
                        self.push_item(mid, mc, m, m, true, *seq);
                    }
                }
                return Ok(Some(alef_idx + 1));
            }
        }
        let pf = forms[self.forms[i] as usize];
        let preferred = self.first_face(ch);
        let mut resolved = if pf != '\0' {
            self.resolve_and_ensure(pf, preferred)?
        } else {
            None
        };
        if resolved.is_none() {
            resolved = self.resolve_and_ensure(ch, preferred)?;
        }
        match resolved {
            Some((slot_id, _, _)) => {
                self.push_item(slot_id, ch, i, i, false, *seq);
                *seq += 1;
                Ok(Some(i + 1))
            }
            None => {
                self.push_resolved(ch, i, i, seq)?;
                Ok(Some(i + 1))
            }
        }
    }
}

/// The built-in dynamic font as the default provider. Shaping,
/// atlas revision and errors are exactly the direct
/// [`DynamicFont::shape_into`] ones; the boundary only renames the
/// glyph identity to an opaque id packing the face index and the
/// rasterized character.
#[cfg(feature = "font-provider")]
impl crate::FontProvider for DynamicFont {
    fn metrics(&self) -> crate::FontMetrics {
        crate::FontMetrics {
            ascent: self.ascent,
            descent: self.descent,
            line_height: self.line_height,
        }
    }

    fn glyph_metrics(&mut self, id: crate::GlyphId) -> Option<crate::GlyphMetrics> {
        let face = u32::try_from(id.0 >> 32).ok()?;
        let ch = char::from_u32(u32::try_from(id.0 & 0xffff_ffff).ok()?)?;
        let index = self.faces.get(face as usize)?.char_index(ch);
        if index == 0 {
            return None;
        }
        let info = self.cached_info(face, index)?;
        Some(crate::GlyphMetrics {
            advance: info.advance,
            bearing_x: info.bearing_x,
            bearing_top: info.bearing_top,
            bitmap_size: info.bitmap_size,
            uv: info.uv,
        })
    }

    fn shape_run(
        &mut self,
        text: &str,
        origin: Point,
        out: &mut Vec<crate::ProviderGlyph>,
    ) -> DrawResult<Size> {
        out.clear();
        // Take the staging buffer out so shaping can borrow the
        // font mutably; it goes back on every path, keeping its
        // capacity for the next run.
        let mut shaped = core::mem::take(&mut self.provider_scratch);
        let size = match self.shape_into(&mut shaped, text, origin) {
            Ok(size) => size,
            Err(error) => {
                self.provider_scratch = shaped;
                return Err(error);
            }
        };
        if out.try_reserve_exact(shaped.len()).is_err() {
            self.provider_scratch = shaped;
            return Err(Error::OutOfMemory);
        }
        out.extend(shaped.iter().map(|glyph| crate::ProviderGlyph {
            id: crate::GlyphId((u64::from(glyph.face) << 32) | u64::from(glyph.glyph as u32)),
            cluster: glyph.cluster.clone(),
            dst: glyph.dst,
            uv: glyph.uv,
        }));
        self.provider_scratch = shaped;
        Ok(size)
    }

    fn atlas(&self) -> Option<crate::FontAtlas<'_>> {
        Some(crate::FontAtlas {
            width: self.atlas_width(),
            height: self.atlas_height(),
            pixels: self.atlas_pixels(),
            revision: self.atlas_revision(),
        })
    }
}

impl crate::TextureCanvas<'_> {
    /// Draw shaped glyphs from a [`DynamicFont`] with the current
    /// transform and clip. The returned size is in local pixels. A
    /// failed draw preserves prior geometry. Glyphs rasterize on
    /// demand; call `Renderer::update_dynamic_font_texture`
    /// afterwards when the atlas page changed.
    pub fn draw_dynamic_text(
        &mut self,
        font: &mut DynamicFont,
        texture: Texture,
        text: &str,
        origin: Point,
        tint: Color,
    ) -> DrawResult<Size> {
        let size = font.shape_impl(text, origin)?;
        if !(origin.x + size.width).is_finite() || !(origin.y + size.height).is_finite() {
            return Err(Error::CapacityOverflow);
        }
        let visible = font.scratch.iter().filter(|g| g.uv != [0.; 4]).count();
        self.batch.reserve_glyphs(visible)?;
        let start = self.batch.vertices().len() / 3;
        let mut drawn = Ok(());
        for glyph in font.scratch.iter() {
            if glyph.uv == [0.; 4] {
                continue;
            }
            drawn = self.draw_image_region(texture, glyph.dst, glyph.uv, tint);
            if drawn.is_err() {
                break;
            }
        }
        if drawn.is_err() {
            self.batch.truncate_triangles(start);
        }
        drawn.map(|()| size)
    }
}

fn is_zero_width(ch: char) -> bool {
    // Soft hyphen (00AD) is suppressed rather than drawn: this
    // shaper never takes a discretionary hyphenation break, and
    // 200B / 061C are invisible format characters with no glyph to
    // show. Explicit embedding and isolate controls (202A-202E,
    // 2066-206F) are likewise invisible here: the bidi subset does
    // not honor them, so they must never consume a glyph slot or
    // trigger the fallback character. Line and paragraph
    // separators (2028/2029) are suppressed the same way: lines
    // split only on LF here, and treating them as line breaks
    // would change measured heights for text that never asked.
    let cp = ch as u32;
    matches!(
        ch as u32,
        0x00AD | 0x061C | 0x200B | 0x200C | 0x200D | 0x200E | 0x200F | 0xFEFF
    ) || (0x2028..=0x202E).contains(&(ch as u32))
        || (0x2060..=0x2064).contains(&(ch as u32))
        || (0x2066..=0x206F).contains(&(ch as u32))
        // Variation selectors only choose a presentation the
        // coverage atlas cannot show. Suppress them before mark
        // resolution so they never consume a glyph slot, while
        // grapheme clustering keeps them attached to their base.
        || (0xFE00..=0xFE0F).contains(&(ch as u32))
        || (0xE0100..=0xE01EF).contains(&(ch as u32))
        || (0xE0020..=0xE007F).contains(&(ch as u32))
        // Combining grapheme joiner and the remaining invisible
        // format controls: they shape segmentation, never glyphs.
        || cp == 0x034F
        || cp == 0x180E
        || (0xFFF9..=0xFFFB).contains(&cp)
        || (0x13430..=0x1343F).contains(&cp)
        || (0x1BCA0..=0x1BCA3).contains(&cp)
        || (0x1D173..=0x1D17A).contains(&cp)
        || cp == 0xE0001
}

fn is_sequence_cluster(chars: &[char]) -> bool {
    if chars.len() < 2 {
        return false;
    }
    let regional = (0x1F1E6..=0x1F1FF).contains(&(chars[0] as u32));
    if regional {
        return true;
    }
    let zwj = chars.contains(&'\u{200D}');
    let keycap = chars.contains(&'\u{20E3}');
    let modifier = chars
        .iter()
        .any(|&c| (0x1F3FB..=0x1F3FF).contains(&(c as u32)));
    (zwj || keycap || modifier) && is_pictographic(chars[0])
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Joining {
    Dual,
    Right,
    Non,
    Causing,
    Transparent,
    None,
}

/// Joining classes from the FriBidi joining table (Unicode
/// ArabicShaping), independent of presentation-form availability:
/// a letter can be dual-joining even when no initial/medial
/// presentation codepoints exist for it.
const JOIN_DUAL_RANGES: &[(u32, u32)] = &[
    (0x620, 0x620),
    (0x626, 0x626),
    (0x628, 0x628),
    (0x62A, 0x62E),
    (0x633, 0x647),
    (0x649, 0x64A),
    (0x66E, 0x66F),
    (0x678, 0x687),
    (0x69A, 0x6BF),
    (0x6C1, 0x6C2),
    (0x6CC, 0x6CC),
    (0x6CE, 0x6CE),
    (0x6D0, 0x6D1),
    (0x6FA, 0x6FC),
    (0x6FF, 0x6FF),
    (0x750, 0x758),
    (0x75C, 0x76A),
    (0x76D, 0x770),
    (0x772, 0x772),
    (0x775, 0x777),
    (0x77A, 0x77F),
    (0x8A0, 0x8A9),
    (0x8AF, 0x8B0),
    (0x8B3, 0x8B8),
    (0x8BA, 0x8C8),
    (0x10D01, 0x10D21),
    (0x10D23, 0x10D23),
];

const JOIN_RIGHT_RANGES: &[(u32, u32)] = &[
    (0x622, 0x625),
    (0x627, 0x627),
    (0x629, 0x629),
    (0x62F, 0x632),
    (0x648, 0x648),
    (0x671, 0x673),
    (0x675, 0x677),
    (0x688, 0x699),
    (0x6C0, 0x6C0),
    (0x6C3, 0x6CB),
    (0x6CD, 0x6CD),
    (0x6CF, 0x6CF),
    (0x6D2, 0x6D3),
    (0x6D5, 0x6D5),
    (0x6EE, 0x6EF),
    (0x759, 0x75B),
    (0x76B, 0x76C),
    (0x771, 0x771),
    (0x773, 0x774),
    (0x778, 0x779),
    (0x8AA, 0x8AC),
    (0x8AE, 0x8AE),
    (0x8B1, 0x8B2),
    (0x8B9, 0x8B9),
    (0x10D22, 0x10D22),
];

const JOIN_TRANSPARENT_FORMAT_RANGES: &[(u32, u32)] = &[
    (0xAD, 0xAD),
    (0x61C, 0x61C),
    (0x70F, 0x70F),
    (0x200B, 0x200B),
    (0x200E, 0x200F),
    (0x202A, 0x202E),
    (0x2060, 0x2064),
    (0x206A, 0x206F),
    (0xFEFF, 0xFEFF),
    (0xFFF9, 0xFFFB),
    (0x13430, 0x1343F),
    (0x1BCA0, 0x1BCA3),
    (0x1D173, 0x1D17A),
    (0xE0001, 0xE0001),
    (0xE0020, 0xE007F),
];

fn arabic_joining(ch: char) -> Joining {
    let cp = ch as u32;
    if matches!(cp, 0x0640 | 0x200D) {
        return Joining::Causing;
    }
    // Every combining mark is transparent for joining, whether or
    // not a face can render it: ArabicShaping assigns Joining_Type
    // Transparent to the mark ranges, and hand-listed ranges kept
    // missing blocks (0859 marks, Latin accents between Arabic
    // letters). Invisible format controls the FriBidi table marks
    // transparent (soft hyphen, word joiner, directional marks,
    // interlinear annotation) are transparent too, even though
    // they are not grapheme Extend. ZWNJ and U+180E are the
    // exceptions: both break joining.
    if (cp != 0x200C && cp != 0x180E && is_extend(ch))
        || in_ranges(cp, JOIN_TRANSPARENT_FORMAT_RANGES)
    {
        return Joining::Transparent;
    }
    if in_ranges(cp, JOIN_DUAL_RANGES) {
        return Joining::Dual;
    }
    if in_ranges(cp, JOIN_RIGHT_RANGES) {
        return Joining::Right;
    }
    if let Ok(idx) = ARABIC_PF.binary_search_by_key(&ch, |&(base, _)| base) {
        let forms = ARABIC_PF[idx].1;
        return if forms[1] != '\0' {
            Joining::Dual
        } else if forms[3] != '\0' {
            Joining::Right
        } else {
            Joining::Non
        };
    }
    if (0x0620..=0x064A).contains(&cp)
        || (0x066E..=0x06FF).contains(&cp)
        || (0x0750..=0x077F).contains(&cp)
        || (0x08A0..=0x08FF).contains(&cp)
    {
        Joining::Non
    } else {
        Joining::None
    }
}

fn joins_backward(from: Joining, to: Joining) -> bool {
    matches!(from, Joining::Dual | Joining::Causing)
        && matches!(to, Joining::Dual | Joining::Right | Joining::Causing)
}

fn scan_joining(chars: &[char], start: usize, step: isize) -> Option<Joining> {
    let mut i = start as isize;
    while i >= 0 && (i as usize) < chars.len() {
        let joining = arabic_joining(chars[i as usize]);
        if joining != Joining::Transparent {
            return Some(joining);
        }
        i += step;
    }
    None
}

// Variant order matches the ARABIC_PF columns, so a form indexes
// its entry directly and no out-of-range form is representable.
#[derive(Clone, Copy, Default)]
#[repr(u8)]
enum ArabicForm {
    #[default]
    Isolated,
    Initial,
    Medial,
    Final,
}

/// Presentation form per char. Non-Arabic chars keep the isolated
/// form and never read the entry.
fn compute_arabic_forms(chars: &[char], out: &mut [ArabicForm]) {
    for i in 0..chars.len() {
        let own = arabic_joining(chars[i]);
        if !matches!(own, Joining::Dual | Joining::Right | Joining::Non) {
            continue;
        }
        let prev = if i > 0 {
            scan_joining(chars, i - 1, -1)
        } else {
            None
        };
        let next = if i + 1 < chars.len() {
            scan_joining(chars, i + 1, 1)
        } else {
            None
        };
        let to_prev = prev.is_some_and(|p| joins_backward(p, own));
        let to_next = next.is_some_and(|nx| joins_backward(own, nx));
        out[i] = match (to_prev, to_next) {
            (true, true) => ArabicForm::Medial,
            (false, true) => ArabicForm::Initial,
            (true, false) => ArabicForm::Final,
            (false, false) => ArabicForm::Isolated,
        };
    }
}

/// The ligature presentation character for lam plus the next
/// non-transparent letter when that letter is an alef variant, and
/// the alef char index. Final forms apply when the lam joins to a
/// previous letter.
fn lam_alef(chars: &[char], i: usize) -> Option<(usize, char)> {
    let mut j = i + 1;
    while j < chars.len() && arabic_joining(chars[j]) == Joining::Transparent {
        j += 1;
    }
    if j >= chars.len() {
        return None;
    }
    let (isolated, final_form) = match chars[j] {
        '\u{0622}' => ('\u{FEF5}', '\u{FEF6}'),
        '\u{0623}' => ('\u{FEF7}', '\u{FEF8}'),
        '\u{0625}' => ('\u{FEF9}', '\u{FEFA}'),
        '\u{0627}' => ('\u{FEFB}', '\u{FEFC}'),
        _ => return None,
    };
    let prev = if i > 0 {
        scan_joining(chars, i - 1, -1)
    } else {
        None
    };
    let joins_prev = prev.is_some_and(|p| joins_backward(p, Joining::Dual));
    Some((j, if joins_prev { final_form } else { isolated }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TexturedBatch;
    use std::path::PathBuf;

    const ARABIC_FACE: &str = "/usr/share/fonts/noto/NotoSansArabic-Regular.ttf";
    const HEBREW_FACE: &str = "/usr/share/fonts/noto/NotoSansHebrew-Regular.ttf";
    const COLOR_FACE: &str = "/usr/share/fonts/noto/NotoColorEmoji.ttf";

    fn dejavu() -> Option<PathBuf> {
        super::super::system_font()
    }

    fn default_font() -> Option<DynamicFont> {
        let path = dejavu()?;
        DynamicFont::load(&path, 20, Some('?')).ok()
    }

    fn shaped(font: &mut DynamicFont, text: &str) -> Vec<ShapedGlyph> {
        let mut out = Vec::new();
        font.shape_into(&mut out, text, Point { x: 0., y: 0. })
            .expect("shape should succeed");
        out
    }

    fn glyphs(shaped: &[ShapedGlyph]) -> Vec<char> {
        shaped.iter().map(|g| g.glyph).collect()
    }

    #[test]
    fn portuguese_ligatures_and_combining_marks_shape() {
        let Some(mut font) = default_font() else {
            return;
        };
        // The fi ligature is one glyph claiming both letters.
        let text = "Olá fi";
        let out = shaped(&mut font, text);
        let lig = out
            .iter()
            .find(|g| g.glyph == '\u{FB01}')
            .expect("fi ligature glyph");
        assert_eq!(lig.ch, 'f');
        let fi_byte = text.rfind("fi").unwrap();
        assert_eq!(lig.cluster, fi_byte..fi_byte + 2);
        // A combining acute attaches to its base with zero advance
        // instead of advancing like a letter.
        let out = shaped(&mut font, "e\u{301}x");
        assert_eq!(out.len(), 3);
        let (base, mark, after) = (&out[0], &out[1], &out[2]);
        assert_eq!((base.glyph, mark.glyph, after.glyph), ('e', '\u{301}', 'x'));
        assert_eq!(mark.advance, 0.);
        assert_eq!(mark.cluster, 0..3);
        assert_eq!(base.cluster, 0..3);
        assert!(
            mark.dst.origin.x < base.dst.origin.x + base.advance,
            "mark anchored past its base: {mark:?}"
        );
        // The accent lands over its base, not before it: rasterized
        // combining glyphs bear negatively against the pen after
        // the base advance, so placement must start there.
        assert!(
            mark.dst.origin.x >= base.dst.origin.x - 1.,
            "mark starts before its base: {mark:?} base {base:?}"
        );
        assert!(
            mark.dst.origin.x < base.dst.origin.x + base.dst.size.width
                && base.dst.origin.x < mark.dst.origin.x + mark.dst.size.width,
            "mark does not overlap its base: {mark:?} base {base:?}"
        );
        // After another letter, the accent belongs to the e.
        let out = shaped(&mut font, "xe\u{301}");
        let (x_glyph, e_glyph, accent) = (&out[0], &out[1], &out[2]);
        assert_eq!(
            (x_glyph.glyph, e_glyph.glyph, accent.glyph),
            ('x', 'e', '\u{301}')
        );
        assert!(
            accent.dst.origin.x >= e_glyph.dst.origin.x - 1.,
            "accent over the wrong base: {accent:?} e {e_glyph:?}"
        );
        // The mark contributes no pen advance: widths with and
        // without it are identical, kerning included.
        assert_eq!(mark.advance, 0.);
        assert_eq!(
            font.measure("e\u{301}x").unwrap(),
            font.measure("ex").unwrap()
        );
        let _ = after;
        // Invisible format characters never take a discretionary
        // break here and never draw or fall back: the soft hyphen,
        // zero-width space, Arabic letter mark and every explicit
        // embedding or isolate control shape as nothing.
        for text in [
            "a\u{00AD}b",
            "a\u{034F}b",
            "a\u{200B}b",
            "a\u{61C}b",
            "a\u{202A}b",
            "a\u{202B}b",
            "a\u{202C}b",
            "a\u{202D}b",
            "a\u{202E}b",
            "a\u{2066}b",
            "a\u{2069}b",
        ] {
            assert_eq!(
                font.measure(text).unwrap(),
                font.measure("ab").unwrap(),
                "{text:?}"
            );
            assert_eq!(shaped(&mut font, text).len(), 2, "{text:?}");
        }
        // Kerning narrows at least one classic pair below the sum
        // of advances, as with the fixed font.
        shaped(&mut font, "AV To");
        let pairs = ["AV", "VA", "To", "Ta", "Te", "Yo", "Ay", "WA", "L.", "f."];
        let kerned = pairs.iter().any(|pair| {
            let mut chars = pair.chars();
            let sum = font.glyph_info(chars.next().unwrap()).unwrap().advance
                + font.glyph_info(chars.next().unwrap()).unwrap().advance;
            font.measure(pair)
                .map(|s| s.width < sum - 0.01)
                .unwrap_or(false)
        });
        assert!(kerned, "no kerning found in candidate pairs");
    }

    #[test]
    fn arabic_letters_take_joining_forms() {
        let Some(mut font) = default_font() else {
            return;
        };
        // السلام: alef isolated, lam initial, seen medial, then
        // the lam-alef ligature in final form, meem isolated. The
        // paragraph is RTL, so shaped output reverses that order,
        // matching the fribidi visual string for the same input.
        let out = shaped(&mut font, "\u{627}\u{644}\u{633}\u{644}\u{627}\u{645}");
        assert_eq!(
            glyphs(&out),
            vec!['\u{FEE1}', '\u{FEFC}', '\u{FEB4}', '\u{FEDF}', '\u{FE8D}']
        );
        // Lam-alef is one mandatory ligature glyph.
        let out = shaped(&mut font, "\u{0644}\u{0627}");
        assert_eq!(glyphs(&out), vec!['\u{FEFB}']);
        assert_eq!(out[0].cluster, 0..4);
        // After a joining letter the ligature takes its final form
        // and the beh its initial form.
        let out = shaped(&mut font, "\u{628}\u{644}\u{0627}");
        assert_eq!(glyphs(&out), vec!['\u{FEFC}', '\u{FE91}']);
        // Alef maksura is dual-joining: initial and medial forms
        // connect on both sides (U+FBE8/FBE9 decompose to U+0649).
        let out = shaped(&mut font, "\u{649}\u{628}");
        assert_eq!(glyphs(&out), vec!['\u{FE90}', '\u{FBE8}']);
        let out = shaped(&mut font, "\u{628}\u{649}\u{628}");
        assert_eq!(glyphs(&out), vec!['\u{FE90}', '\u{FBE9}', '\u{FE91}']);
        // Fatha is a combining mark with zero advance.
        let out = shaped(&mut font, "\u{628}\u{64B}");
        assert_eq!(out.len(), 2);
        assert_eq!(out[1].glyph, '\u{64B}');
        assert_eq!(out[1].advance, 0.);
        assert_eq!(out[0].cluster, out[1].cluster);
        // Arabic vowel marks bear positively from the base origin
        // in DejaVu, so the fatha must land over the beh, not
        // beside it at the advanced pen.
        let (beh, fatha) = (&out[0], &out[1]);
        assert!(
            fatha.dst.origin.x < beh.dst.origin.x + beh.dst.size.width
                && beh.dst.origin.x < fatha.dst.origin.x + fatha.dst.size.width,
            "fatha beside its base: {fatha:?} beh {beh:?}"
        );
        // Noon ghunna is dual-joining even though it has no
        // initial/medial presentation forms: the first beh takes
        // its initial form toward it.
        let out = shaped(&mut font, "\u{628}\u{6BA}\u{628}");
        assert!(
            out.iter().any(|g| g.glyph == '\u{FE91}'),
            "initial beh missing before noon ghunna: {out:?}"
        );
        // Transparent marks never interrupt Arabic joining, even
        // marks no face can render or Latin accents between
        // Arabic letters: the behs keep initial/final forms.
        for text in [
            "\u{628}\u{8F0}\u{628}",
            "\u{628}\u{301}\u{628}",
            "\u{628}\u{00AD}\u{628}",
            "\u{628}\u{2060}\u{628}",
        ] {
            let out = shaped(&mut font, text);
            assert!(
                out.iter().any(|g| g.glyph == '\u{FE91}'),
                "initial beh missing in {text:?}: {out:?}"
            );
            assert!(
                out.iter().any(|g| g.glyph == '\u{FE90}'),
                "final beh missing in {text:?}: {out:?}"
            );
        }
    }

    #[test]
    fn hebrew_and_mixed_text_uses_visual_order() {
        let Some(mut font) = default_font() else {
            return;
        };
        let out = shaped(&mut font, "abc אבג def");
        assert_eq!(
            out.iter().map(|g| g.glyph).collect::<String>(),
            "abc גבא def"
        );
        let out = shaped(&mut font, "\u{5E9}\u{5DC}\u{5D5}\u{5DD}");
        assert_eq!(
            glyphs(&out),
            vec!['\u{5DD}', '\u{5D5}', '\u{5DC}', '\u{5E9}']
        );
        // Sheva bears positively in DejaVu: it lands over its bet
        // from the base origin, not after the advanced pen.
        let out = shaped(&mut font, "\u{5D1}\u{5B0}");
        assert_eq!(glyphs(&out), vec!['\u{5D1}', '\u{5B0}']);
        let (bet, sheva) = (&out[0], &out[1]);
        assert!(
            sheva.dst.origin.x < bet.dst.origin.x + bet.dst.size.width
                && bet.dst.origin.x < sheva.dst.origin.x + sheva.dst.size.width,
            "sheva beside its base: {sheva:?} bet {bet:?}"
        );
        // Mirrored punctuation flips glyph at odd levels while
        // the source characters stay put in clusters.
        let out = shaped(&mut font, "(\u{5D0}\u{5D1}\u{5D2})");
        assert_eq!(
            out.iter().map(|g| g.glyph).collect::<String>(),
            "(\u{5D2}\u{5D1}\u{5D0})"
        );
        assert_eq!(out[0].ch, ')');
        assert_eq!(out[0].glyph, '(');
        // Numbers keep their internal order inside RTL runs.
        let text = "אבג 123 דה";
        let out = shaped(&mut font, text);
        assert_eq!(
            out.iter().map(|g| g.glyph).collect::<String>(),
            "הד 123 גבא"
        );
    }

    #[test]
    fn emoji_sequences_consume_one_cluster() {
        let Some(mut font) = default_font() else {
            return;
        };
        // A check mark after a joiner is not pictographic: it
        // keeps its own glyph instead of being absorbed into the
        // sun cluster.
        let out = shaped(&mut font, "\u{2600}\u{200D}\u{2713}x");
        assert_eq!(glyphs(&out), vec!['\u{2600}', '\u{2713}', 'x']);
        // Sun plus variation selector: one advancing glyph whose
        // cluster covers both scalars.
        let out = shaped(&mut font, "\u{2600}\u{FE0F}x");
        assert_eq!(out.iter().filter(|g| g.advance > 0.).count(), 2);
        let sun = out
            .iter()
            .find(|g| g.glyph == '\u{2600}')
            .expect("sun glyph");
        assert_eq!(sun.cluster, 0..6);
        // A ZWJ family sequence is one advancing glyph between the
        // surrounding letters, whatever face supplies it.
        let family = "👨\u{200D}👩\u{200D}👧";
        let text = format!("a{family}b");
        let out = shaped(&mut font, &text);
        assert_eq!(out.iter().filter(|g| g.advance > 0.).count(), 3);
        let middle = out
            .iter()
            .find(|g| g.advance > 0. && g.glyph != 'a' && g.glyph != 'b')
            .expect("family glyph");
        assert_eq!(middle.cluster, 1..1 + family.len());
        for text in ["👍🏽x", "\u{1F1E7}\u{1F1F7}x", "1\u{20E3}x"] {
            let out = shaped(&mut font, text);
            assert_eq!(
                out.iter().filter(|g| g.advance > 0.).count(),
                2,
                "{text:?}: {out:?}"
            );
        }
    }

    #[test]
    fn cache_counts_hits_and_misses_and_repeats_bit_exact() {
        let Some(mut font) = default_font() else {
            return;
        };
        shaped(&mut font, "banana");
        let stats = font.stats();
        assert_eq!(stats.misses, 3, "b, a and n rasterize once: {stats:?}");
        assert_eq!(stats.hits, 3);
        assert_eq!(stats.glyphs, 3);
        // One wave of inserts journals as one partial rectangle,
        // not one revision per glyph, so a texture created before
        // the wave can sync without a full page upload.
        match font.atlas_upload_since(0) {
            AtlasUpload::Rect(_, _, w, h) => {
                assert!(w * h < 1024 * 1024, "whole page journaled: {w}x{h}");
            }
            other => panic!("expected a partial rect, got {other:?}"),
        }
        assert_eq!(
            font.atlas_upload_since(font.atlas_revision()),
            AtlasUpload::Unchanged
        );
        let first = shaped(&mut font, "banana");
        let stats = font.stats();
        assert_eq!(stats.misses, 3);
        assert_eq!(stats.hits, 9);
        for _ in 0..32 {
            assert_eq!(shaped(&mut font, "banana"), first);
        }
        // A fresh font with the same inputs packs the same page:
        // insertion order is first-use order, so UVs match bit for
        // bit across loads.
        let Some(mut other) = default_font() else {
            return;
        };
        assert_eq!(shaped(&mut other, "banana"), first);
        let mixed = "Olá fi لا אבג ☀";
        let a = shaped(&mut font, mixed);
        let b = shaped(&mut other, mixed);
        assert_eq!(a.len(), b.len());
        for (x, y) in a.iter().zip(&b) {
            assert_eq!(x.dst.origin.x.to_bits(), y.dst.origin.x.to_bits());
            assert_eq!(x.dst.origin.y.to_bits(), y.dst.origin.y.to_bits());
            assert_eq!(x.uv.map(f32::to_bits), y.uv.map(f32::to_bits));
            assert_eq!((x.ch, x.glyph, x.face), (y.ch, y.glyph, y.face));
            assert_eq!(x.cluster, y.cluster);
        }
    }

    #[test]
    fn eviction_honors_budget_ttl_and_refresh() {
        let Some(path) = dejavu() else { return };
        let budget = FontBudget {
            atlas_width: 256,
            atlas_height: 256,
            max_glyphs: 2,
            max_idle: 1,
        };
        let mut font = DynamicFont::with_budget(&path, 16, Some('?'), budget).unwrap();
        shaped(&mut font, "ab");
        shaped(&mut font, "a");
        shaped(&mut font, "c");
        assert!(font.glyph_info('a').is_some(), "refreshed glyph survives");
        assert!(font.glyph_info('b').is_none(), "idle glyph evicted first");
        assert!(font.glyph_info('c').is_some());
        let stats = font.stats();
        assert_eq!(stats.glyphs, 2);
        assert!(stats.evictions >= 1);
        // Inside the retention window the fresher glyph stays
        // pinned: reshaping the evicted pair fails with exhaustion
        // instead of silently substituting the fallback glyph, and
        // the caller's buffer comes back empty.
        let mut out = Vec::new();
        assert_eq!(
            font.shape_into(&mut out, "ab", Point { x: 0., y: 0. }),
            Err(Error::InvalidFont)
        );
        assert!(out.is_empty());
        // Once the window passes, the pinned glyph expires and the
        // evicted glyph rasterizes again on demand.
        font.measure("").unwrap();
        font.measure("").unwrap();
        shaped(&mut font, "ab");
        assert!(font.glyph_info('b').is_some());
        assert!(font.stats().glyphs <= 2);
    }

    #[test]
    fn pinned_glyphs_block_eviction_until_the_window_passes() {
        let Some(path) = dejavu() else { return };
        let budget = FontBudget {
            atlas_width: 256,
            atlas_height: 256,
            max_glyphs: 1,
            max_idle: 2,
        };
        let mut font = DynamicFont::with_budget(&path, 16, Some('?'), budget).unwrap();
        shaped(&mut font, "A");
        // A is pinned inside the window: V cannot replace its cell
        // while earlier geometry may still sample it, and the
        // failure is exhaustion, never a fallback glyph.
        let mut out = Vec::new();
        assert_eq!(
            font.shape_into(&mut out, "V", Point { x: 0., y: 0. }),
            Err(Error::InvalidFont)
        );
        assert!(out.is_empty());
        assert!(font.glyph_info('A').is_some());
        assert!(font.glyph_info('V').is_none());
        let mut out = Vec::new();
        assert_eq!(
            font.shape_into(&mut out, "?A", Point { x: 0., y: 0. }),
            Err(Error::InvalidFont),
            "exhaustion must not degrade into ??"
        );
        assert!(out.is_empty());
        // Expire the window with empty measures, then V evicts A.
        for _ in 0..3 {
            font.measure("").unwrap();
        }
        shaped(&mut font, "V");
        assert!(font.glyph_info('V').is_some());
        assert!(font.glyph_info('A').is_none());
        assert!(font.stats().evictions >= 1);
    }

    #[test]
    fn shape_into_clears_reused_output_on_error() {
        let Some(path) = dejavu() else { return };
        let mut font = DynamicFont::load(&path, 20, None).unwrap();
        let mut out = Vec::new();
        font.shape_into(&mut out, "A", Point { x: 0., y: 0. })
            .unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(
            font.shape_into(&mut out, "\u{10FFFF}", Point { x: 0., y: 0. }),
            Err(Error::InvalidFont)
        );
        assert!(out.is_empty(), "stale glyphs survive a failed shape");
        // Glyphs rasterized before the failure journal their wave,
        // so an upload right after the error is not a no-op.
        let before = font.atlas_revision();
        assert_eq!(
            font.shape_into(&mut out, "B\u{10FFFF}", Point { x: 0., y: 0. }),
            Err(Error::InvalidFont)
        );
        assert!(font.atlas_revision() > before);
        assert!(matches!(
            font.atlas_upload_since(before),
            AtlasUpload::Rect(..)
        ));
    }

    #[test]
    fn steady_shaping_allocates_nothing_after_warmup() {
        let Some(mut font) = default_font() else {
            return;
        };
        let mut out = Vec::new();
        for _ in 0..3 {
            font.shape_into(&mut out, "banana", Point { x: 0., y: 0. })
                .unwrap();
        }
        let capacities = [
            out.capacity(),
            font.scratch.capacity(),
            font.items.capacity(),
            font.chars.capacity(),
            font.clusters.capacity(),
            font.cluster_of.capacity(),
            font.forms.capacity(),
            font.bidi_levels.capacity(),
            font.bidi_visual.capacity(),
            font.bidi_class.capacity(),
            font.visual_clusters.capacity(),
            font.cache.capacity(),
            font.kern_cache.capacity(),
            font.item_offsets.capacity(),
            font.item_ids.capacity(),
            font.item_cursor.capacity(),
        ];
        for _ in 0..16 {
            font.shape_into(&mut out, "banana", Point { x: 0., y: 0. })
                .unwrap();
        }
        assert_eq!(
            capacities,
            [
                out.capacity(),
                font.scratch.capacity(),
                font.items.capacity(),
                font.chars.capacity(),
                font.clusters.capacity(),
                font.cluster_of.capacity(),
                font.forms.capacity(),
                font.bidi_levels.capacity(),
                font.bidi_visual.capacity(),
                font.bidi_class.capacity(),
                font.visual_clusters.capacity(),
                font.cache.capacity(),
                font.kern_cache.capacity(),
                font.item_offsets.capacity(),
                font.item_ids.capacity(),
                font.item_cursor.capacity(),
            ],
            "steady shaping grew a buffer"
        );
    }

    #[test]
    fn trim_idle_frees_only_expired_glyphs() {
        let Some(path) = dejavu() else { return };
        let budget = FontBudget {
            atlas_width: 256,
            atlas_height: 256,
            max_glyphs: 8,
            max_idle: 1,
        };
        let mut font = DynamicFont::with_budget(&path, 16, Some('?'), budget).unwrap();
        shaped(&mut font, "ab");
        shaped(&mut font, "c");
        shaped(&mut font, "c");
        assert_eq!(font.trim_idle(), 2);
        assert!(font.glyph_info('c').is_some());
        assert!(font.glyph_info('a').is_none());
        assert_eq!(font.trim_idle(), 0);
    }

    #[test]
    fn cluster_leading_marks_follow_the_missing_mark_policy() {
        let Some(path) = dejavu() else { return };
        // Unavailable mark with no base: dropped, never the
        // fallback glyph and never a failure, strict or not.
        let mut font = DynamicFont::load(&path, 20, Some('?')).unwrap();
        let out = shaped(&mut font, "\u{08F0}");
        assert!(out.is_empty(), "orphan unavailable mark drew: {out:?}");
        assert_eq!(font.measure("\u{08F0}").unwrap().width, 0.);
        let mut strict = DynamicFont::load(&path, 20, None).unwrap();
        let out = shaped(&mut strict, "\u{08F0}a");
        assert_eq!(glyphs(&out), vec!['a']);
        // An available orphan mark still draws, at zero advance.
        let out = shaped(&mut font, "\u{301}a");
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].glyph, '\u{301}');
        assert_eq!(out[0].advance, 0.);
    }

    #[test]
    fn variation_selectors_do_not_consume_glyph_slots() {
        let Some(path) = dejavu() else { return };
        // One slot total: the sun fits, and its emoji presentation
        // selector must not need a second slot or fail the line.
        let budget = FontBudget {
            atlas_width: 256,
            atlas_height: 256,
            max_glyphs: 1,
            max_idle: 0,
        };
        let mut font = DynamicFont::with_budget(&path, 20, Some('?'), budget).unwrap();
        let out = shaped(&mut font, "\u{2600}");
        assert_eq!(glyphs(&out), vec!['\u{2600}']);
        let out = shaped(&mut font, "\u{2600}\u{FE0F}");
        assert_eq!(glyphs(&out), vec!['\u{2600}']);
        assert_eq!(out[0].cluster, 0..6);
        assert_eq!(font.stats().glyphs, 1);
    }

    #[test]
    fn bidi_controls_do_not_consume_glyph_slots() {
        let Some(path) = dejavu() else { return };
        // Two slots and no fallback: an embedding control that
        // reached resolution would take the second slot and fail
        // the line. Suppressed controls leave room for both letters.
        let budget = FontBudget {
            atlas_width: 256,
            atlas_height: 256,
            max_glyphs: 2,
            max_idle: 0,
        };
        let mut font = DynamicFont::with_budget(&path, 20, None, budget).unwrap();
        let out = shaped(&mut font, "a\u{202A}b");
        assert_eq!(glyphs(&out), vec!['a', 'b']);
        assert_eq!(font.stats().glyphs, 2);
        // Line and paragraph separators are suppressed the same
        // way, each in a fresh two-slot strict font.
        for sep in ["\u{2028}", "\u{2029}"] {
            let mut font = DynamicFont::with_budget(&path, 20, None, budget).unwrap();
            let text = format!("a{sep}b");
            let out = shaped(&mut font, &text);
            assert_eq!(glyphs(&out), vec!['a', 'b'], "{text:?}");
            assert_eq!(font.stats().glyphs, 2, "{text:?}");
            assert_eq!(font.measure(&text).unwrap(), font.measure("ab").unwrap());
        }
    }

    #[test]
    fn mirrored_glyphs_select_before_spending_capacity() {
        let Some(path) = dejavu() else { return };
        // Exactly two slots for the two visible glyphs: the
        // mirrored paren must be selected first, not after caching
        // the unmirrored one.
        let budget = FontBudget {
            max_glyphs: 2,
            ..FontBudget::default()
        };
        let mut font = DynamicFont::with_budget(&path, 20, Some('?'), budget).unwrap();
        let out = shaped(&mut font, "\u{5D0}(");
        assert_eq!(glyphs(&out), vec![')', '\u{5D0}']);
        // With a single slot the mirror cannot fit beside the
        // letter: exhaustion propagates instead of silently
        // emitting the unmirrored glyph.
        let budget = FontBudget {
            max_glyphs: 1,
            ..FontBudget::default()
        };
        let mut font = DynamicFont::with_budget(&path, 20, Some('?'), budget).unwrap();
        let mut out = Vec::new();
        assert_eq!(
            font.shape_into(&mut out, "\u{5D0}(", Point { x: 0., y: 0. }),
            Err(Error::InvalidFont)
        );
        assert!(out.is_empty());
    }

    #[test]
    fn empty_atlas_restores_with_only_bitmapless_glyphs_left() {
        let Some(path) = dejavu() else { return };
        let budget = FontBudget {
            atlas_width: 64,
            atlas_height: 64,
            max_glyphs: 64,
            max_idle: 0,
        };
        let mut font = DynamicFont::with_budget(&path, 32, Some('?'), budget).unwrap();
        for ch in "NQ\\EB1".chars() {
            font.measure(&ch.to_string()).unwrap();
        }
        font.measure(" ").unwrap();
        font.trim_idle();
        assert_eq!(font.stats().glyphs, 1, "only the space survives");
        // No bitmap allocations remain: the page is whole again
        // even though the bitmapless space is still cached.
        font.measure(" @").unwrap();
        assert!(font.glyph_info('@').is_some());
    }

    #[test]
    fn emptying_the_cache_restores_the_whole_page() {
        let Some(path) = dejavu() else { return };
        let budget = FontBudget {
            atlas_width: 64,
            atlas_height: 64,
            max_glyphs: 64,
            max_idle: 0,
        };
        let mut font = DynamicFont::with_budget(&path, 32, Some('?'), budget).unwrap();
        for ch in "NQ\\EB1".chars() {
            font.measure(&ch.to_string()).unwrap();
        }
        font.measure("").unwrap();
        let cached = font.stats().glyphs;
        assert!(cached > 0);
        assert_eq!(font.trim_idle(), cached);
        assert_eq!(font.stats().glyphs, 0);
        // The freed page must accept a glyph that fits a fresh
        // page of the same size, not a pile of edge slivers.
        font.measure("@").unwrap();
        let mut fresh = DynamicFont::with_budget(&path, 32, Some('?'), budget).unwrap();
        fresh.measure("@").unwrap();
    }

    #[test]
    fn undersized_page_fails_the_glyph_not_the_font() {
        let Some(path) = dejavu() else { return };
        let budget = FontBudget {
            atlas_width: 8,
            atlas_height: 8,
            max_glyphs: 4,
            max_idle: 0,
        };
        let mut font = DynamicFont::with_budget(&path, 32, Some('?'), budget).unwrap();
        let mut out = Vec::new();
        assert_eq!(
            font.shape_into(&mut out, "W", Point { x: 0., y: 0. }),
            Err(Error::InvalidFont)
        );
        assert!(out.is_empty());
        // A space needs no texels and still shapes.
        let size = font.measure(" ").unwrap();
        assert!(size.width > 0.);
    }

    #[test]
    fn fallback_chain_supplies_missing_scripts() {
        let Some(path) = dejavu() else { return };
        let hebrew = PathBuf::from(HEBREW_FACE);
        if hebrew.is_file() {
            let mut font = DynamicFont::load(&hebrew, 20, Some('?')).unwrap();
            assert_eq!(font.add_fallback(&path).unwrap(), 1);
            // Paragraph direction comes from the Hebrew letter, so
            // the Latin letter lands at the visual left edge.
            let out = shaped(&mut font, "\u{5D0}a");
            assert_eq!(out.len(), 2);
            assert_eq!(out[0].glyph, 'a');
            assert_eq!(out[0].face, 1);
            assert_eq!(out[1].glyph, '\u{5D0}');
            assert_eq!(out[1].face, 0);
        }
        // A character no face holds draws the fallback character.
        let Some(mut font) = default_font() else {
            return;
        };
        let out = shaped(&mut font, "\u{10FFFF}");
        assert_eq!(glyphs(&out), vec!['?']);
        // Without a fallback the same text fails and shapes nothing.
        let strict = DynamicFont::load(&path, 20, None).unwrap();
        let mut strict = strict;
        let mut out = Vec::new();
        assert_eq!(
            strict.shape_into(&mut out, "a\u{10FFFF}", Point { x: 0., y: 0. }),
            Err(Error::InvalidFont)
        );
        assert!(out.is_empty());
    }

    #[test]
    fn color_font_glyphs_fail_over_to_the_next_face() {
        let color = PathBuf::from(COLOR_FACE);
        let Some(path) = dejavu() else { return };
        if !color.is_file() {
            return;
        }
        let Ok(mut font) = DynamicFont::load(&color, 20, Some('?')) else {
            return;
        };
        if font.add_fallback(&path).is_err() {
            return;
        }
        let out = shaped(&mut font, "\u{2600}");
        assert_eq!(glyphs(&out), vec!['\u{2600}']);
        assert_eq!(out[0].face, 1, "monochrome face supplies the sun: {out:?}");
    }

    #[test]
    fn allocator_keeps_cells_disjoint_under_churn() {
        let Some(path) = dejavu() else { return };
        // A zero retention window pins only the call in flight,
        // which is what an allocator churn exercise wants. Live
        // geometry contracts are pinned in the eviction tests above.
        let budget = FontBudget {
            atlas_width: 128,
            atlas_height: 128,
            max_glyphs: 6,
            max_idle: 0,
        };
        let mut font = DynamicFont::with_budget(&path, 16, Some('?'), budget).unwrap();
        let texts = [
            "abcdef", "ghij", "klmnop", "qrstuv", "wxyzAB", "CDEFGH", "ijklmn",
        ];
        for round in 0..24 {
            shaped(&mut font, texts[round % texts.len()]);
            let mut rects: Vec<(u32, u32, u32, u32)> = Vec::new();
            for slot in font.slots.iter().flatten() {
                let (cell_w, cell_h) = slot.cell_size();
                if cell_w == 0 {
                    continue;
                }
                assert!(slot.x + cell_w <= 128 && slot.y + cell_h <= 128);
                rects.push((slot.x, slot.y, cell_w, cell_h));
            }
            let disjoint = |a: &(u32, u32, u32, u32), b: &(u32, u32, u32, u32)| {
                a.0 + a.2 <= b.0 || b.0 + b.2 <= a.0 || a.1 + a.3 <= b.1 || b.1 + b.3 <= a.1
            };
            for pair in rects.windows(2) {
                assert!(disjoint(&pair[0], &pair[1]), "cells overlap: {pair:?}");
            }
            for pair in rects.iter().enumerate() {
                for other in &rects[pair.0 + 1..] {
                    assert!(disjoint(pair.1, other), "cells overlap: {pair:?} {other:?}");
                }
            }
            for free in &font.free_rects {
                assert!(free.2 > 0 && free.3 > 0);
                assert!(free.0 + free.2 <= 128 && free.1 + free.3 <= 128);
                for cell in &rects {
                    assert!(disjoint(free, cell), "free rect overlaps a live cell");
                }
            }
            assert!(font.stats().evictions > 0 || round < 2);
        }
    }

    #[test]
    fn draw_matches_measure_and_failures_keep_the_batch() -> DrawResult {
        let Some(mut font) = default_font() else {
            return Ok(());
        };
        let texture = crate::Texture::new(1, 0, 0);
        let text = "Olá fi لا";
        let mut probe = Vec::new();
        font.shape_into(&mut probe, text, Point { x: 3., y: 4. })?;
        let visible = probe.iter().filter(|g| g.uv != [0.; 4]).count();
        let mut batch = TexturedBatch::default();
        let size = font.draw(&mut batch, texture, text, 3., 4., [255; 4])?;
        assert_eq!(size, font.measure(text)?);
        assert_eq!(batch.vertices().len(), visible * 6);
        // Drawing through a clipped, translated canvas keeps the
        // local size and respects the clip in destination pixels.
        let mut clipped_batch = TexturedBatch::default();
        let clip = crate::Rect::new(3., 0., 30., 100.);
        let clipped_size = clipped_batch.canvas().clipped(clip).draw_dynamic_text(
            &mut font,
            texture,
            text,
            Point { x: 3., y: 4. },
            [255; 4],
        )?;
        assert_eq!(clipped_size, size);
        assert!(!clipped_batch.vertices().is_empty());
        assert!(clipped_batch.vertices().iter().all(|v| v.position[0] >= 3.));
        // A strict font failing mid-text leaves prior geometry.
        let Some(path) = dejavu() else { return Ok(()) };
        let mut strict = DynamicFont::load(&path, 20, None)?;
        let mut batch = TexturedBatch::default();
        batch.draw_image(texture, crate::Rect::new(0., 0., 1., 1.), [255; 4])?;
        let before = batch.vertices().len();
        assert_eq!(
            strict.draw(&mut batch, texture, "a\u{10FFFF}", 0., 0., [255; 4]),
            Err(Error::InvalidFont)
        );
        assert_eq!(batch.vertices().len(), before);
        Ok(())
    }

    #[test]
    fn invalid_inputs_are_rejected_without_touching_the_batch() {
        let Some(path) = dejavu() else { return };
        let budget = FontBudget::default();
        assert_eq!(
            DynamicFont::load(&path, 0, Some('?')).map(|_| ()),
            Err(Error::InvalidFont)
        );
        assert_eq!(
            DynamicFont::load(&path, 257, Some('?')).map(|_| ()),
            Err(Error::InvalidFont)
        );
        let bad = FontBudget {
            atlas_width: 0,
            ..budget
        };
        assert_eq!(
            DynamicFont::with_budget(&path, 20, Some('?'), bad).map(|_| ()),
            Err(Error::InvalidFont)
        );
        let bad = FontBudget {
            max_glyphs: 0,
            ..budget
        };
        assert_eq!(
            DynamicFont::with_budget(&path, 20, Some('?'), bad).map(|_| ()),
            Err(Error::InvalidFont)
        );
        let Some(mut font) = default_font() else {
            return;
        };
        let mut out = Vec::new();
        assert_eq!(
            font.shape_into(&mut out, "a", Point { x: f32::NAN, y: 0. }),
            Err(Error::InvalidGeometry)
        );
        assert!(out.is_empty());
        // The Arabic face path loads when present and stays usable
        // for its own script through the chain in the other tests.
        let arabic = PathBuf::from(ARABIC_FACE);
        if arabic.is_file() {
            let mut font = DynamicFont::load(&arabic, 20, Some('?')).unwrap();
            let out = shaped(&mut font, "\u{627}\u{644}\u{633}\u{644}\u{627}\u{645}");
            assert_eq!(out.len(), 5);
            assert!(out.iter().all(|g| g.face == 0));
        }
    }
}
