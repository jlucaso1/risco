#![deny(missing_docs)]

use crate::{
    DrawResult, Error, Rect, Size, Texture, TexturedBatch, reserve_exact, try_vec_filled,
    try_vec_from_slice,
};
use std::{
    cell::{Cell, OnceCell},
    iter::Peekable,
    marker::PhantomData,
    path::Path,
    rc::Rc,
    str::Chars,
};

mod arabic_pf;
mod atlas;
mod dynamic;
mod ft;

use atlas::{cell_size, pack};
use ft::{Face, Library, StagedGlyph};

pub(crate) use dynamic::AtlasUpload;
pub use dynamic::{CacheStats, DynGlyphInfo, DynamicFont, FontBudget, ShapedGlyph};

const MAX_PIXEL_SIZE: u32 = 256;
const MAX_ATLAS_DIMENSION: u32 = 4096;
const MAX_CHARSET: usize = 1024;
/// Tight glyph pixels staged across the whole charset. The atlas holds
/// at most 4096 by 4096 texels, so staging more can never pack.
const MAX_STAGED_AREA: usize = 4096 * 4096;
const GLYPH_MARGIN: u32 = 1;
const SUBPIXEL_SCALE: f32 = 64.;
const KERN_CACHE_SLOTS: usize = 256;
const _: () = assert!(MAX_CHARSET <= 1024 && KERN_CACHE_SLOTS.is_power_of_two());
const KERN_SLOT_SHIFT: u32 = 32 - KERN_CACHE_SLOTS.trailing_zeros();

fn kern_slot(key: u32) -> usize {
    (key.wrapping_mul(0x9E37_79B1) >> KERN_SLOT_SHIFT) as usize
}

fn alloc_kern_cache() -> Box<[Cell<KernSlot>]> {
    let mut slots: Vec<Cell<KernSlot>> = Vec::new();
    // A failed allocation stays an empty cache for the life of the
    // font, so kern lookups miss instead of retrying the allocation.
    if slots.try_reserve_exact(KERN_CACHE_SLOTS).is_err() {
        return Vec::new().into_boxed_slice();
    }
    slots.resize_with(KERN_CACHE_SLOTS, || {
        Cell::new(KernSlot {
            key: u32::MAX,
            value: 0.,
        })
    });
    slots.into_boxed_slice()
}

#[derive(Clone, Copy)]
struct KernSlot {
    key: u32,
    value: f32,
}

#[derive(Clone, Copy)]
struct GlyphRecord {
    ch: char,
    glyph_index: u32,
    advance: f32,
    bearing_x: i32,
    bearing_top: i32,
    bitmap_width: u32,
    bitmap_height: u32,
    uv: [f32; 4],
}

/// Metrics and atlas coordinates for one glyph in a [`VectorFont`].
/// `uv` is `[u0, v0, u1, v1]` in the convention of [`TexturedVertex`](crate::TexturedVertex).
/// It is all zero for a glyph with no pixels, such as a space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VectorGlyphInfo {
    /// The atlas character.
    pub ch: char,
    /// Pen advance in atlas pixels.
    pub advance: f32,
    /// Distance from the pen to the left bitmap edge, in atlas pixels.
    pub bearing_x: f32,
    /// Distance from the baseline up to the top bitmap edge, in pixels.
    pub bearing_top: f32,
    /// Bitmap width and height in atlas pixels. Zero for a space.
    pub bitmap_size: Size,
    /// `[u0, v0, u1, v1]` in the atlas. All zero when there is no bitmap.
    pub uv: [f32; 4],
}

/// One glyph ready to draw. `dst` uses the coordinates passed to
/// [`VectorFont::placements`]. `glyph` is the atlas character, which is
/// the fallback when `ch` is missing from the atlas.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlyphPlacement {
    /// The character from the input text.
    pub ch: char,
    /// The atlas character that draws. This is the fallback character
    /// when `ch` is missing from the atlas.
    pub glyph: char,
    /// Destination rectangle in the coordinates passed to
    /// [`VectorFont::placements`].
    pub dst: Rect,
    /// `[u0, v0, u1, v1]` selecting this glyph in the atlas.
    pub uv: [f32; 4],
}

/// Packed single-channel glyph coverage for one [`VectorFont`]. One
/// byte per texel holds the coverage FreeType rasterized, with the
/// first row at the top. Empty texels and the one pixel margin around
/// each glyph are zero. Upload it with
/// `Renderer::create_font_texture`, which samples it as white with
/// coverage in alpha. The font owns the only copy.
pub struct FontCoverage {
    width: u32,
    height: u32,
    pixels: Box<[u8]>,
}

impl FontCoverage {
    /// Atlas width in texels.
    pub const fn width(&self) -> u32 {
        self.width
    }

    /// Atlas height in texels.
    pub const fn height(&self) -> u32 {
        self.height
    }

    /// Coverage bytes in row order, top row first. The length is
    /// `width * height`, one byte per texel.
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }
}

/// Expand coverage bytes to the white RGBA shape the renderer falls
/// back to when a device cannot sample a single channel texture with
/// linear filtering. Callers build it per upload. Nothing stores it.
pub(crate) fn coverage_to_rgba(coverage: &[u8]) -> DrawResult<Vec<u8>> {
    let bytes = coverage.len().checked_mul(4).ok_or(Error::InvalidFont)?;
    let mut rgba: Vec<u8> = Vec::new();
    reserve_exact(&mut rgba, bytes)?;
    for &value in coverage {
        rgba.extend_from_slice(&[255, 255, 255, value]);
    }
    debug_assert_eq!(rgba.len(), bytes);
    Ok(rgba)
}

/// A scalable font rasterized into a packed coverage atlas. Load a
/// second font for a second size.
///
/// The FreeType face stays open for on-demand kerning queries. The font
/// is neither `Send` nor `Sync`. Load, measure, place and draw run on
/// the creating thread. Face and library close with the font.
pub struct VectorFont {
    coverage: FontCoverage,
    glyphs: Vec<GlyphRecord>,
    ascii_index: [i16; 128],
    // Allocated on the first kerned pair. Initialization runs at most
    // once, and a failed allocation stores an empty box to stay
    // uncached.
    kern_cache: OnceCell<Box<[Cell<KernSlot>]>>,
    // Drop order follows declaration order. The face must close before
    // the library it borrows.
    face: Face,
    _library: Library,
    thread: PhantomData<Rc<()>>,
    fallback: Option<u32>,
    pixel_size: u32,
    ascent: f32,
    descent: f32,
    line_height: f32,
}

impl VectorFont {
    /// Build the atlas for `charset` at `pixel_size` pixels.
    ///
    /// `pixel_size` must run from 1 to 256. The charset holds at most 1024
    /// characters, must not be empty, and must not contain `'\n'`, `'\r'`
    /// or `'\0'`. Duplicates are dropped and the rest are sorted. Every
    /// character must exist in the font. The optional `fallback` character
    /// must be in the charset. It draws in place of a character that is
    /// missing from the atlas. Without a fallback, measuring, iterating
    /// and drawing a missing character fail with [`Error::InvalidFont`].
    ///
    /// The atlas side never passes 4096 pixels, and each glyph keeps a
    /// one pixel zero margin so linear filtering at the quad edge
    /// cannot pull coverage from the neighbouring glyph. Fails with
    /// [`Error::InvalidFont`] for a missing or unreadable file, a font
    /// FreeType cannot rasterize to grey coverage, or any size outside
    /// the limits above. FreeType keeps the font stream open and may
    /// read the file again during later kerning queries. On Windows a non-ASCII
    /// path requires keeping the font file in memory. Keep the file
    /// in place while the font lives. Kerning results are memoized in a
    /// bounded cache, so measured sizes stay exact for repeated text.
    pub fn load(
        path: &Path,
        pixel_size: u32,
        charset: &[char],
        fallback: Option<char>,
    ) -> DrawResult<Self> {
        if !(1..=MAX_PIXEL_SIZE).contains(&pixel_size)
            || charset.is_empty()
            || charset.len() > MAX_CHARSET
            || charset
                .iter()
                .any(|&ch| ch == '\n' || ch == '\r' || ch == '\0')
        {
            return Err(Error::InvalidFont);
        }
        let mut chars = try_vec_from_slice(charset)?;
        chars.sort_unstable();
        chars.dedup();
        let fallback_index = match fallback {
            None => None,
            Some(ch) => Some(
                u32::try_from(chars.binary_search(&ch).map_err(|_| Error::InvalidFont)?)
                    .map_err(|_| Error::InvalidFont)?,
            ),
        };

        let library = Library::init()?;
        let face = Face::new(&library, path)?;
        if !face.set_pixel_sizes(pixel_size) {
            return Err(Error::InvalidFont);
        }
        let Some((ascender, descender, height)) = face.raw_metrics() else {
            return Err(Error::InvalidFont);
        };
        let ascent = ascender as f32 / SUBPIXEL_SCALE;
        let Some(descender) = descender.checked_neg() else {
            return Err(Error::InvalidFont);
        };
        let descent = descender as f32 / SUBPIXEL_SCALE;
        let mut line_height = height as f32 / SUBPIXEL_SCALE;
        if line_height <= 0. {
            line_height = ascent + descent;
        }
        let descent = descent.max(0.);
        if !ascent.is_finite()
            || !descent.is_finite()
            || !line_height.is_finite()
            || line_height <= 0.
        {
            return Err(Error::InvalidFont);
        }

        let mut staged: Vec<StagedGlyph> = Vec::new();
        reserve_exact(&mut staged, chars.len())?;
        // The tight pixel total is bounded before each glyph copies its
        // bitmap. A charset that cannot fit the atlas fails here instead
        // of staging unbounded grey data first.
        let mut area_left = MAX_STAGED_AREA;
        for &ch in &chars {
            staged.push(face.load_glyph(ch, &mut area_left)?);
        }

        let packed = pack(&staged)?;
        let (atlas_width, atlas_height, positions) =
            (packed.width, packed.height, &packed.positions);
        let texels = (atlas_width as usize)
            .checked_mul(atlas_height as usize)
            .ok_or(Error::InvalidFont)?;
        // Zero from the start. The margin around each glyph stays
        // zero, so filtering at a glyph edge samples no coverage from
        // outside the glyph.
        let mut pixels = try_vec_filled(texels, 0)?;
        let mut glyphs: Vec<GlyphRecord> = Vec::new();
        reserve_exact(&mut glyphs, staged.len())?;
        for (glyph, &(cell_x, cell_y)) in staged.iter().zip(positions.iter()) {
            let (cell_width, cell_height) = cell_size(glyph);
            let uv = if cell_width == 0 {
                [0.; 4]
            } else {
                [
                    cell_x as f32 / atlas_width as f32,
                    cell_y as f32 / atlas_height as f32,
                    (cell_x + cell_width) as f32 / atlas_width as f32,
                    (cell_y + cell_height) as f32 / atlas_height as f32,
                ]
            };
            glyphs.push(GlyphRecord {
                ch: glyph.ch,
                glyph_index: glyph.index,
                advance: glyph.advance,
                bearing_x: glyph.bearing_x,
                bearing_top: glyph.bearing_top,
                bitmap_width: glyph.width,
                bitmap_height: glyph.height,
                uv,
            });
            if glyph.width == 0 {
                continue;
            }
            let width = glyph.width as usize;
            for row in 0..glyph.height as usize {
                let dst_row = (cell_y + GLYPH_MARGIN) as usize + row;
                let dst_col = (cell_x + GLYPH_MARGIN) as usize;
                let start = dst_row
                    .checked_mul(atlas_width as usize)
                    .and_then(|skip| skip.checked_add(dst_col))
                    .ok_or(Error::InvalidFont)?;
                let gray = glyph
                    .gray
                    .get(row * width..row * width + width)
                    .ok_or(Error::InvalidFont)?;
                let dst = pixels
                    .get_mut(start..start + width)
                    .ok_or(Error::InvalidFont)?;
                dst.copy_from_slice(gray);
            }
        }
        let coverage = FontCoverage {
            width: atlas_width,
            height: atlas_height,
            pixels: pixels.into_boxed_slice(),
        };

        let mut ascii_index = [-1i16; 128];
        for (index, glyph) in glyphs.iter().enumerate() {
            if (glyph.ch as u32) < 128 {
                ascii_index[glyph.ch as usize] =
                    i16::try_from(index).map_err(|_| Error::InvalidFont)?;
            }
        }
        Ok(Self {
            coverage,
            glyphs,
            ascii_index,
            kern_cache: OnceCell::new(),
            face,
            _library: library,
            thread: PhantomData,
            fallback: fallback_index,
            pixel_size,
            ascent,
            descent,
            line_height,
        })
    }

    /// The packed coverage atlas. Hand the font to the renderer once
    /// with `create_font_texture`. It stays the same for the life of
    /// the font.
    pub fn coverage(&self) -> &FontCoverage {
        &self.coverage
    }

    /// Atlas pixel size passed to [`VectorFont::load`].
    pub const fn pixel_size(&self) -> u32 {
        self.pixel_size
    }

    /// Distance from a line top to its baseline, in atlas pixels.
    pub const fn ascent(&self) -> f32 {
        self.ascent
    }

    /// Distance from a baseline to the descender line. Positive.
    pub const fn descent(&self) -> f32 {
        self.descent
    }

    /// Baseline to baseline distance. One line of text measures this high.
    pub const fn line_height(&self) -> f32 {
        self.line_height
    }

    /// Atlas characters, after sorting and deduplication.
    pub fn len(&self) -> usize {
        self.glyphs.len()
    }

    /// True when the atlas holds no characters. A loaded font always
    /// holds at least the charset it was built from.
    pub fn is_empty(&self) -> bool {
        self.glyphs.is_empty()
    }

    /// Metrics for one atlas character. A character outside the charset
    /// returns `None`, even when a fallback exists for drawing.
    pub fn glyph(&self, ch: char) -> Option<VectorGlyphInfo> {
        let record = self.find(ch)?.1;
        Some(VectorGlyphInfo {
            ch: record.ch,
            advance: record.advance,
            bearing_x: record.bearing_x as f32,
            bearing_top: record.bearing_top as f32,
            bitmap_size: Size {
                width: record.bitmap_width as f32,
                height: record.bitmap_height as f32,
            },
            uv: record.uv,
        })
    }

    /// Size of `text` at the atlas pixel size, without drawing.
    ///
    /// Lines split on `'\n'`, and `"\r\n"` counts as one ending. A lone
    /// `'\r'` is an ordinary character. The width is the trailing pen
    /// position of the widest line, advances and kerning included.
    /// Glyphs that overhang their advance can draw past this width. The
    /// height is one [`line_height`](Self::line_height) per line. Empty
    /// text measures zero wide and one line high. A missing character
    /// with no fallback fails with [`Error::InvalidFont`]. Allocates
    /// nothing.
    pub fn measure(&self, text: &str) -> DrawResult<Size> {
        Ok(self.scan_counted(text, 0., 0., |_| true)?.0)
    }

    /// Yield one placement per visible glyph. Pen starts at (`x`, `y`).
    /// Spaces advance without yielding. First item is
    /// [`Error::InvalidGeometry`] for a non-finite origin. A missing
    /// character with no fallback ends with [`Error::InvalidFont`].
    /// Callers that transform or clip glyphs themselves use this path.
    pub fn placements<'a>(&'a self, text: &'a str, x: f32, y: f32) -> GlyphPlacements<'a> {
        GlyphPlacements {
            scanner: Scanner::new(self, text, x, y),
        }
    }

    /// Draw `text` with its first line top at (`x`, `y`) and return its
    /// measured size. The atlas stores glyph coverage in one channel,
    /// sampled as white with coverage in alpha. The tint supplies the
    /// color and scales that coverage.
    ///
    /// Reserves every quad before writing any. Failure leaves the batch
    /// intact. Repeated draws allocate nothing after the reservation.
    pub fn draw(
        &self,
        batch: &mut TexturedBatch,
        texture: Texture,
        text: &str,
        x: f32,
        y: f32,
        tint: crate::Color,
    ) -> DrawResult<Size> {
        batch
            .canvas()
            .draw_text(self, texture, text, crate::Point { x, y }, tint)
    }

    fn find(&self, ch: char) -> Option<(usize, &GlyphRecord)> {
        if (ch as u32) < 128 {
            // The table holds every ASCII glyph record, so a miss here
            // is a miss and needs no search.
            let index = self.ascii_index[ch as usize];
            return (index >= 0).then(|| {
                let index = index as usize;
                (index, &self.glyphs[index])
            });
        }
        let index = self.glyphs.binary_search_by_key(&ch, |g| g.ch).ok()?;
        Some((index, &self.glyphs[index]))
    }

    fn resolve(&self, ch: char) -> DrawResult<(usize, &GlyphRecord)> {
        if let Some(found) = self.find(ch) {
            return Ok(found);
        }
        match self.fallback {
            Some(index) => {
                let index = index as usize;
                Ok((index, &self.glyphs[index]))
            }
            None => Err(Error::InvalidFont),
        }
    }

    fn kern(&self, left: usize, right: usize) -> DrawResult<f32> {
        debug_assert!(left < MAX_CHARSET && right < MAX_CHARSET);
        // Record indices stay below MAX_CHARSET, so the pair packs
        // into 20 bits and u32::MAX marks an empty slot.
        let key = ((left as u32) << 10) | right as u32;
        let slot = kern_slot(key);
        if let Some(slots) = self.kern_cache.get()
            && let Some(hit) = slots.get(slot).map(|cell| cell.get())
            && hit.key == key
        {
            return Ok(hit.value);
        }
        let value = self
            .face
            .kern(
                self.glyphs[left].glyph_index,
                self.glyphs[right].glyph_index,
            )
            .ok_or(Error::InvalidFont)?;
        if let Some(slots) = self.kern_cache.get_or_init(alloc_kern_cache).get(slot) {
            slots.set(KernSlot { key, value });
        }
        Ok(value)
    }

    fn scan_counted(
        &self,
        text: &str,
        x: f32,
        y: f32,
        mut visible: impl FnMut(Rect) -> bool,
    ) -> DrawResult<(Size, usize)> {
        let mut scanner = Scanner::new(self, text, x, y);
        let mut counted = 0usize;
        while let Some(step) = scanner.next_step() {
            let placement = step?;
            let right = placement.dst.origin.x + placement.dst.size.width;
            let bottom = placement.dst.origin.y + placement.dst.size.height;
            if !placement.dst.origin.x.is_finite()
                || !placement.dst.origin.y.is_finite()
                || !right.is_finite()
                || !bottom.is_finite()
            {
                return Err(Error::CapacityOverflow);
            }
            if visible(placement.dst) {
                counted = counted.saturating_add(1);
            }
        }
        let width = scanner.widest.max(scanner.pen);
        let lines = scanner
            .lines
            .checked_add(1)
            .ok_or(Error::CapacityOverflow)?;
        let height = self.line_height * lines as f32;
        let size = Size { width, height };
        if size.width.is_finite() && size.height.is_finite() {
            Ok((size, counted))
        } else {
            Err(Error::CapacityOverflow)
        }
    }
}

/// The built-in fixed atlas font as a provider. Shaping is the
/// direct [`VectorFont::placements`] walk with pair kerning; the
/// atlas never changes, so its revision stays zero, and a glyph id
/// is the atlas character itself.
#[cfg(feature = "font-provider")]
impl crate::FontProvider for VectorFont {
    fn metrics(&self) -> crate::FontMetrics {
        crate::FontMetrics {
            ascent: self.ascent,
            descent: self.descent,
            line_height: self.line_height,
        }
    }

    fn glyph_metrics(&mut self, id: crate::GlyphId) -> Option<crate::GlyphMetrics> {
        let ch = char::from_u32(u32::try_from(id.0).ok()?)?;
        let info = VectorFont::glyph(self, ch)?;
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
        origin: crate::Point,
        out: &mut Vec<crate::ProviderGlyph>,
    ) -> DrawResult<Size> {
        out.clear();
        let size = self.measure(text)?;
        // Placements yield visible glyphs in text order and skip
        // line breaks and zero-bitmap characters. Walking the text
        // beside them recovers each cluster exactly: a skipped
        // character can never equal the next placement character,
        // because the same character always resolves to the same
        // atlas record and so to the same bitmap.
        let mut chars = text.char_indices().peekable();
        for placement in self.placements(text, origin.x, origin.y) {
            let placement = match placement {
                Ok(placement) => placement,
                Err(error) => {
                    out.clear();
                    return Err(error);
                }
            };
            let cluster = loop {
                let Some((start, ch)) = chars.next() else {
                    out.clear();
                    return Err(Error::InvalidFont);
                };
                if ch == '\n' {
                    continue;
                }
                if ch == '\r' && chars.peek().is_some_and(|&(_, next)| next == '\n') {
                    chars.next();
                    continue;
                }
                if ch == placement.ch {
                    break start..start + ch.len_utf8();
                }
            };
            if out.try_reserve(1).is_err() {
                out.clear();
                return Err(Error::OutOfMemory);
            }
            out.push(crate::ProviderGlyph {
                id: crate::GlyphId(u64::from(placement.glyph as u32)),
                cluster,
                dst: placement.dst,
                uv: placement.uv,
            });
        }
        Ok(size)
    }

    fn atlas(&self) -> Option<crate::FontAtlas<'_>> {
        Some(crate::FontAtlas {
            width: self.coverage.width(),
            height: self.coverage.height(),
            pixels: self.coverage.pixels(),
            revision: 0,
        })
    }
}

impl crate::TextureCanvas<'_> {
    /// Draw glyphs from the uploaded font atlas with the current transform and clip.
    /// The returned size is in local pixels. A failed draw preserves prior geometry.
    pub fn draw_text(
        &mut self,
        font: &VectorFont,
        texture: Texture,
        text: &str,
        origin: crate::Point,
        tint: crate::Color,
    ) -> DrawResult<Size> {
        let crate::Point { x, y } = origin;
        // Only the reserve is clip-aware. The draw below still runs
        // every glyph through the transform and clip, so errors,
        // geometry and rollback are unchanged. The count is
        // conservative and may under-reserve clipped partials, which
        // the append path then grows as it already does.
        let unbounded = self.clip_is_unbounded();
        let (size, reserve) =
            font.scan_counted(text, x, y, |dst| unbounded || self.glyph_visible(dst))?;
        if !(x + size.width).is_finite() || !(y + size.height).is_finite() {
            return Err(Error::CapacityOverflow);
        }
        self.batch.reserve_glyphs(reserve)?;
        let start = self.batch.vertices().len() / 3;
        let drawn = font.placements(text, x, y).try_for_each(|item| {
            let glyph = item?;
            self.draw_image_region(texture, glyph.dst, glyph.uv, tint)
        });
        if drawn.is_err() {
            self.batch.truncate_triangles(start);
        }
        drawn.map(|()| size)
    }
}

/// Iterator over [`GlyphPlacement`] values. See
/// [`VectorFont::placements`].
pub struct GlyphPlacements<'a> {
    scanner: Scanner<'a>,
}

impl Iterator for GlyphPlacements<'_> {
    type Item = DrawResult<GlyphPlacement>;

    fn next(&mut self) -> Option<Self::Item> {
        self.scanner.next_step()
    }
}

struct Scanner<'a> {
    font: &'a VectorFont,
    chars: Peekable<Chars<'a>>,
    origin_x: f32,
    origin_y: f32,
    // Pen and line offsets stay relative to the origin. Absolute
    // coordinates at a large origin would round the advances away.
    pen: f32,
    line: f32,
    lines: u32,
    widest: f32,
    previous: Option<usize>,
    phase: ScannerPhase,
}

// One phase replaces the finished and bad-origin flags, whose
// combination allowed a finished scanner still owing its error.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ScannerPhase {
    BadOrigin,
    Running,
    Done,
}

impl<'a> Scanner<'a> {
    fn new(font: &'a VectorFont, text: &'a str, x: f32, y: f32) -> Self {
        Self {
            font,
            chars: text.chars().peekable(),
            origin_x: x,
            origin_y: y,
            pen: 0.,
            line: 0.,
            lines: 0,
            widest: 0.,
            previous: None,
            phase: if text.is_empty() || x.is_finite() && y.is_finite() {
                ScannerPhase::Running
            } else {
                ScannerPhase::BadOrigin
            },
        }
    }

    fn next_step(&mut self) -> Option<DrawResult<GlyphPlacement>> {
        match self.phase {
            ScannerPhase::Done => return None,
            ScannerPhase::BadOrigin => {
                self.phase = ScannerPhase::Done;
                return Some(Err(Error::InvalidGeometry));
            }
            ScannerPhase::Running => {}
        }
        loop {
            let ch = self.chars.next()?;
            if ch == '\n' || (ch == '\r' && self.chars.peek() == Some(&'\n')) {
                if ch == '\r' {
                    self.chars.next();
                }
                self.widest = self.widest.max(self.pen);
                self.pen = 0.;
                self.line += self.font.line_height;
                self.lines = self.lines.saturating_add(1);
                self.previous = None;
                if !self.line.is_finite() {
                    self.phase = ScannerPhase::Done;
                    return Some(Err(Error::CapacityOverflow));
                }
                continue;
            }
            let (index, record) = match self.font.resolve(ch) {
                Ok(found) => found,
                Err(error) => {
                    self.phase = ScannerPhase::Done;
                    return Some(Err(error));
                }
            };
            if let Some(previous) = self.previous {
                match self.font.kern(previous, index) {
                    Ok(delta) => self.pen += delta,
                    Err(error) => {
                        self.phase = ScannerPhase::Done;
                        return Some(Err(error));
                    }
                }
            }
            self.previous = Some(index);
            // The cell is the bitmap plus its margin, so an empty
            // bitmap (a space) is the only glyph with no cell.
            if record.bitmap_width == 0 {
                self.pen += record.advance;
                continue;
            }
            let dst = Rect::new(
                self.origin_x + self.pen + record.bearing_x as f32 - GLYPH_MARGIN as f32,
                self.origin_y + self.line + self.font.ascent
                    - record.bearing_top as f32
                    - GLYPH_MARGIN as f32,
                (record.bitmap_width + 2 * GLYPH_MARGIN) as f32,
                (record.bitmap_height + 2 * GLYPH_MARGIN) as f32,
            );
            let uv = record.uv;
            self.pen += record.advance;
            return Some(Ok(GlyphPlacement {
                ch,
                glyph: record.ch,
                dst,
                uv,
            }));
        }
    }
}

#[cfg(test)]
const FONT_CANDIDATES: [&str; 8] = [
    "/usr/share/fonts/TTF/DejaVuSans.ttf",
    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    "/usr/share/fonts/TTF/DejaVuSansMono.ttf",
    "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
    "/usr/share/fonts/TTF/LiberationSans-Regular.ttf",
    "/usr/share/fonts/opentype/noto/NotoSans-Regular.ttf",
    "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
    "/usr/share/fonts/Adwaita/AdwaitaSans-Regular.ttf",
];

#[cfg(test)]
pub(crate) fn system_font() -> Option<std::path::PathBuf> {
    #[cfg(windows)]
    if let Some(root) = std::env::var_os("WINDIR") {
        for name in ["DejaVuSans.ttf", "arial.ttf", "segoeui.ttf"] {
            let file = std::path::Path::new(&root).join("Fonts").join(name);
            if file.is_file() {
                return Some(file);
            }
        }
    }
    FONT_CANDIDATES.iter().find_map(|candidate| {
        let path = std::path::PathBuf::from(candidate);
        path.is_file().then_some(path)
    })
}

#[cfg(test)]
mod tests {
    use crate::{DrawResult, TexturedBatch, VectorFont};
    use std::path::PathBuf;

    use super::system_font;

    fn charset() -> Vec<char> {
        let mut chars: Vec<char> = Vec::new();
        chars.try_reserve_exact(120).expect("test charset reserve");
        chars.extend((32u8..127).map(char::from));
        chars.extend("ÁÉÍÓÚÂÊÔÃÕÇáéíóúâêôãõç€".chars());
        chars
    }

    fn proportional_font() -> Option<PathBuf> {
        super::FONT_CANDIDATES
            .iter()
            .filter(|path| !path.contains("Mono"))
            .find_map(|candidate| {
                let path = PathBuf::from(candidate);
                path.is_file().then_some(path)
            })
    }

    fn load_font() -> Option<VectorFont> {
        let path = system_font()?;
        Some(
            VectorFont::load(&path, 32, &charset(), Some('?'))
                .expect("system font should build an atlas"),
        )
    }

    #[test]
    fn atlas_builds_with_metrics_and_single_channel_coverage() {
        let Some(font) = load_font() else { return };
        assert_eq!(font.pixel_size(), 32);
        assert!(font.line_height() > 0.);
        assert!(font.ascent() > 0.);
        assert!(font.len() >= charset().len().min(95));
        let coverage = font.coverage();
        assert!(coverage.width() > 0 && coverage.height() > 0);
        assert_eq!(
            coverage.pixels().len(),
            (coverage.width() * coverage.height()) as usize,
            "coverage holds one byte per texel"
        );
        let a = font.glyph('A').expect("A in charset");
        assert!(a.advance > 0.);
        assert!(a.uv[2] > a.uv[0] && a.uv[3] > a.uv[1]);
        assert!(coverage.pixels().iter().any(|&byte| byte != 0));
        // The one pixel margin around every glyph stays zero, so linear
        // filtering at a glyph edge cannot pull in a neighbour. The
        // interior keeps the rasterized coverage.
        let (x0, y0, x1, y1) = texel_rect(&a.uv, coverage.width(), coverage.height());
        let at = |x: usize, y: usize| coverage.pixels()[y * coverage.width() as usize + x];
        for x in x0..x1 {
            assert_eq!(at(x, y0), 0, "top margin at x={x}");
            assert_eq!(at(x, y1 - 1), 0, "bottom margin at x={x}");
        }
        for y in y0..y1 {
            assert_eq!(at(x0, y), 0, "left margin at y={y}");
            assert_eq!(at(x1 - 1, y), 0, "right margin at y={y}");
        }
        assert!(
            (y0 + 1..y1 - 1).any(|y| (x0 + 1..x1 - 1).any(|x| at(x, y) > 0)),
            "glyph interior lost its coverage"
        );
        assert!(
            (y0 + 1..y1 - 1).any(|y| (x0 + 1..x1 - 1).any(|x| at(x, y) == 255)),
            "opaque glyph texels lost"
        );
        let space = font.glyph(' ').expect("space in charset");
        assert!(space.advance > 0.);
        assert_eq!(space.uv, [0., 0., 0., 0.]);
        // Non-ASCII glyphs from the charset are in the atlas too.
        for ch in "ÁÉÍÓÚÂÊÔÃÕÇáéíóúâêôãõç€".chars() {
            let info = font.glyph(ch).unwrap_or_else(|| panic!("{ch} in charset"));
            assert!(info.bitmap_size.width > 0., "{ch} has no bitmap");
        }
    }

    fn texel_rect(uv: &[f32; 4], width: u32, height: u32) -> (usize, usize, usize, usize) {
        (
            (uv[0] * width as f32).round() as usize,
            (uv[1] * height as f32).round() as usize,
            (uv[2] * width as f32).round() as usize,
            (uv[3] * height as f32).round() as usize,
        )
    }

    #[test]
    fn coverage_expansion_matches_the_rgba_reference_shape() {
        // The fallback expansion is white with coverage in alpha. It is
        // only built, never stored, on the single channel path.
        assert_eq!(
            super::coverage_to_rgba(&[0, 128, 255]).unwrap(),
            vec![255, 255, 255, 0, 255, 255, 255, 128, 255, 255, 255, 255]
        );
        assert!(super::coverage_to_rgba(&[]).unwrap().is_empty());
    }

    #[test]
    fn measure_and_placements_cover_kerning_and_lines() {
        let Some(font) = load_font() else { return };
        let size = font.measure("AV").unwrap();
        assert!(size.width > 0. && size.height > 0.);
        // Kerning narrows AV below the sum of the two advances.
        let plain = font.glyph('A').unwrap().advance + font.glyph('V').unwrap().advance;
        assert!(size.width <= plain + 0.01, "{size:?} vs {plain}");
        // Kerning needs a proportional font with pair data. Monospaced
        // fixtures such as DejaVuSansMono carry none, so this assertion
        // only runs against a known proportional system font.
        if let Some(path) = proportional_font() {
            let kern_font = VectorFont::load(&path, 32, &charset(), Some('?')).unwrap();
            let kerned = [
                "AV", "VA", "To", "Ta", "Te", "Yo", "Ya", "Ay", "Ty", "Vy", "WA", "We", "L.", "f.",
                "W.", "r.", "A.", "e.", "o.",
            ]
            .iter()
            .any(|pair| {
                let mut chars = pair.chars();
                let sum = kern_font.glyph(chars.next().unwrap()).unwrap().advance
                    + kern_font.glyph(chars.next().unwrap()).unwrap().advance;
                kern_font.measure(pair).unwrap().width < sum - 0.01
            });
            assert!(kerned, "no kerning found in candidate pairs");
        }
        let two_lines = font.measure("A\nV").unwrap();
        assert_eq!(two_lines.height, font.line_height() * 2.);
        assert_eq!(font.measure("").unwrap().width, 0.);
        assert_eq!(font.measure("").unwrap().height, font.line_height());

        let placements: Vec<_> = font.placements("A V\nA", 10., 20.).collect();
        assert_eq!(placements.len(), 3);
        let first = placements[0].as_ref().unwrap();
        assert_eq!(first.ch, 'A');
        assert_eq!(first.glyph, 'A');
        assert!(first.dst.size.width > 0. && first.dst.origin.y >= 20.);
        assert_eq!(placements[1].as_ref().unwrap().ch, 'V');
        assert_eq!(placements[2].as_ref().unwrap().ch, 'A');
    }

    #[test]
    fn missing_characters_use_the_fallback_or_fail() {
        let Some(font) = load_font() else { return };
        let mut with_fallback = font.placements("\u{1f642}", 0., 0.);
        let placed = with_fallback.next().expect("one placement").unwrap();
        assert_eq!(placed.ch, '\u{1f642}');
        assert_eq!(placed.glyph, '?');
        assert_eq!(with_fallback.next(), None);

        let path = system_font().unwrap();
        let strict = VectorFont::load(&path, 16, &charset(), None).unwrap();
        assert!(strict.measure("\u{1f642}").is_err());
        let mut batch = TexturedBatch::default();
        let before = batch.vertices().len();
        assert!(
            strict
                .draw(&mut batch, dummy_texture(), "A\u{1f642}", 0., 0., [255; 4])
                .is_err()
        );
        assert_eq!(batch.vertices().len(), before);
    }

    // Placements recomputed through the uncached FreeType kern path.
    fn direct_placements(
        font: &VectorFont,
        text: &str,
        x: f32,
        y: f32,
    ) -> Vec<crate::GlyphPlacement> {
        use std::iter::Peekable;
        use std::str::Chars;
        let mut chars: Peekable<Chars<'_>> = text.chars().peekable();
        let (mut pen, mut line, mut previous): (f32, f32, Option<usize>) = (0f32, 0f32, None);
        let mut out = Vec::new();
        while let Some(ch) = chars.next() {
            if ch == '\n' || (ch == '\r' && chars.peek() == Some(&'\n')) {
                if ch == '\r' {
                    chars.next();
                }
                pen = 0.;
                line += font.line_height();
                previous = None;
                continue;
            }
            let (index, record) = font.resolve(ch).unwrap();
            if let Some(previous_index) = previous {
                let kern = font
                    .face
                    .kern(font.glyphs[previous_index].glyph_index, record.glyph_index)
                    .unwrap();
                pen += kern;
            }
            previous = Some(index);
            if record.bitmap_width == 0 {
                pen += record.advance;
                continue;
            }
            let dst = crate::Rect::new(
                x + pen + record.bearing_x as f32 - super::GLYPH_MARGIN as f32,
                y + line + font.ascent() - record.bearing_top as f32 - super::GLYPH_MARGIN as f32,
                (record.bitmap_width + 2 * super::GLYPH_MARGIN) as f32,
                (record.bitmap_height + 2 * super::GLYPH_MARGIN) as f32,
            );
            out.push(crate::GlyphPlacement {
                ch,
                glyph: record.ch,
                dst,
                uv: record.uv,
            });
            pen += record.advance;
        }
        out
    }

    fn assert_bit_exact(font: &VectorFont, text: &str, x: f32, y: f32) {
        let expected = direct_placements(font, text, x, y);
        let got: Vec<crate::GlyphPlacement> = font
            .placements(text, x, y)
            .collect::<DrawResult<_>>()
            .unwrap();
        assert_eq!(got.len(), expected.len(), "placement count for {text:?}");
        for (g, e) in got.iter().zip(&expected) {
            assert_eq!((g.ch, g.glyph), (e.ch, e.glyph), "{text:?}");
            assert_eq!(
                g.dst.origin.x.to_bits(),
                e.dst.origin.x.to_bits(),
                "{text:?}"
            );
            assert_eq!(
                g.dst.origin.y.to_bits(),
                e.dst.origin.y.to_bits(),
                "{text:?}"
            );
            assert_eq!(g.dst.size.width.to_bits(), e.dst.size.width.to_bits());
            assert_eq!(g.dst.size.height.to_bits(), e.dst.size.height.to_bits());
            for i in 0..4 {
                assert_eq!(g.uv[i].to_bits(), e.uv[i].to_bits(), "uv {i} for {text:?}");
            }
        }
    }

    #[test]
    fn kern_cache_allocates_on_first_kerned_pair() {
        let Some(font) = load_font() else { return };
        assert!(font.kern_cache.get().is_none());
        font.measure("A").unwrap();
        assert!(font.kern_cache.get().is_none(), "one glyph kerns nothing");
        font.measure("AV").unwrap();
        assert!(font.kern_cache.get().is_some());
    }

    #[test]
    fn kern_cache_survives_forced_hash_collisions() -> DrawResult {
        let Some(font) = load_font() else {
            return Ok(());
        };
        let mut by_slot: std::collections::HashMap<usize, Vec<(usize, usize)>> = Default::default();
        for left in 0..font.glyphs.len() {
            for right in 0..font.glyphs.len() {
                let key = ((left as u32) << 10) | right as u32;
                by_slot
                    .entry(super::kern_slot(key))
                    .or_default()
                    .push((left, right));
            }
        }
        let colliding: Vec<Vec<(usize, usize)>> = by_slot
            .into_values()
            .filter(|pairs| pairs.len() > 1)
            .collect();
        assert!(colliding.len() > 10, "expected many forced collisions");
        for pairs in colliding.iter().take(4) {
            let texts: Vec<String> = pairs
                .iter()
                .take(3)
                .map(|&(left, right)| {
                    let mut text = String::new();
                    text.push(font.glyphs[left].ch);
                    text.push(font.glyphs[right].ch);
                    text
                })
                .collect();
            for _ in 0..8 {
                for text in &texts {
                    assert_bit_exact(&font, text, 3., -2.);
                }
            }
        }
        Ok(())
    }

    #[test]
    fn kern_cache_matches_direct_freetype_on_mixed_text() -> DrawResult {
        let Some(font) = load_font() else {
            return Ok(());
        };
        assert_bit_exact(&font, "ÁÉÍÓÚÂÊÔÃÕÇáéíóúâêôãõç€AVVA", 0., 0.);
        // Missing characters resolve through the fallback record, and
        // DEL exercises the ASCII table miss.
        assert_bit_exact(&font, "\u{1f642}AV\u{7f}To\u{1f642}\u{7f}", 10., 20.);
        assert_bit_exact(&font, "AV\r\nVA\nTo\rTa", -5., 7.);
        let pool = charset();
        let mut seed: u64 = 0x2545_F491;
        let mut text = String::new();
        for _ in 0..2000 {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            text.push(pool[(seed >> 33) as usize % pool.len()]);
        }
        assert_bit_exact(&font, &text, 0., 0.);
        assert_bit_exact(&font, &text, 123.5, -40.25);
        Ok(())
    }

    #[test]
    fn drawn_glyph_bytes_match_direct_placements() -> DrawResult {
        let Some(font) = load_font() else {
            return Ok(());
        };
        let text = "AVÁv\u{1f642}To\u{7f}ÁV";
        let tint = [10u8, 20, 30, 128];
        let mut batch = TexturedBatch::default();
        let size = font.draw(&mut batch, dummy_texture(), text, 3.5, 4.5, tint)?;
        assert_eq!(size, font.measure(text)?);
        let mut expected = Vec::new();
        for placement in direct_placements(&font, text, 3.5, 4.5) {
            let [a, b, c, d] = crate::TexturedVertex::image_quad(
                placement.dst.checked_corners()?,
                placement.uv,
                tint,
            )?;
            expected.extend([a, b, c, a, c, d]);
        }
        let got = batch.vertices();
        assert_eq!(got.len(), expected.len());
        for (g, e) in got.iter().zip(&expected) {
            assert_eq!(g.color, e.color);
            for i in 0..3 {
                assert_eq!(g.position[i].to_bits(), e.position[i].to_bits());
            }
            for i in 0..2 {
                assert_eq!(g.uv[i].to_bits(), e.uv[i].to_bits());
            }
        }
        Ok(())
    }

    #[test]
    fn ascii_miss_uses_the_fallback_or_none() {
        let Some(font) = load_font() else { return };
        // DEL is ASCII but absent from the test charset.
        let mut placements = font.placements("\u{7f}A", 0., 0.);
        let placed = placements.next().expect("one placement").unwrap();
        assert_eq!(placed.ch, '\u{7f}');
        assert_eq!(placed.glyph, '?');
        for byte in 32u8..127 {
            let ch = char::from(byte);
            assert!(font.glyph(ch).is_some(), "{ch}");
        }
    }

    #[test]
    fn invalid_build_inputs_are_rejected() {
        assert!(matches!(
            VectorFont::load(
                std::path::Path::new("/nonexistent/font.ttf"),
                32,
                &charset(),
                Some('?')
            ),
            Err(crate::Error::InvalidFont)
        ));
        let Some(path) = system_font() else { return };
        for size in [0, 257, u32::MAX] {
            assert!(matches!(
                VectorFont::load(&path, size, &charset(), Some('?')),
                Err(crate::Error::InvalidFont)
            ));
        }
        assert!(matches!(
            VectorFont::load(&path, 32, &[], None),
            Err(crate::Error::InvalidFont)
        ));
        assert!(matches!(
            VectorFont::load(&path, 32, &['a', '\n'], None),
            Err(crate::Error::InvalidFont)
        ));
        assert!(matches!(
            VectorFont::load(&path, 32, &charset(), Some('\u{1f642}')),
            Err(crate::Error::InvalidFont)
        ));
        // A charset character the font does not have fails the whole build.
        assert!(matches!(
            VectorFont::load(&path, 32, &['a', '\u{10ffff}'], None),
            Err(crate::Error::InvalidFont)
        ));
    }

    #[test]
    fn draw_writes_one_quad_per_visible_glyph_and_reuses_storage() -> DrawResult {
        let Some(font) = load_font() else {
            return Ok(());
        };
        let tex = dummy_texture();
        let mut batch = TexturedBatch::default();
        batch.reserve_triangles(64)?;
        let size = font.draw(&mut batch, tex, "A V", 5., 7., [10, 20, 30, 128])?;
        assert!(size.width > 0.);
        assert_eq!(batch.vertices().len(), 12);
        assert!(
            batch
                .vertices()
                .iter()
                .all(|v| v.color == [10, 20, 30, 128])
        );
        let storage = batch.vertices().as_ptr();
        let drawn: Vec<_> = batch.vertices().to_vec();
        for _ in 0..16 {
            batch.clear();
            font.draw(&mut batch, tex, "A V", 5., 7., [10, 20, 30, 128])?;
            assert_eq!(batch.vertices().as_ptr(), storage);
            assert_eq!(batch.vertices(), drawn.as_slice());
        }
        // Bad coordinates leave the batch intact.
        assert_eq!(
            font.draw(&mut batch, tex, "A", f32::NAN, 0., [255; 4]),
            Err(crate::Error::InvalidGeometry)
        );
        assert_eq!(batch.vertices(), drawn.as_slice());
        Ok(())
    }

    #[test]
    fn canvas_clips_translated_glyphs_in_destination_pixels() -> DrawResult {
        let Some(font) = load_font() else {
            return Ok(());
        };
        let mut batch = TexturedBatch::default();
        let glyph = font.placements("A", 0., 0.).next().unwrap()?;
        let left = glyph.dst.origin.x + 10. + glyph.dst.size.width / 2.;
        let clip = crate::Rect::new(left, 0., 100., 100.);
        let size = batch.canvas().clipped(clip).translated(10., 5.).draw_text(
            &font,
            dummy_texture(),
            "A",
            crate::Point { x: 0., y: 0. },
            [255; 4],
        )?;
        assert_eq!(size, font.measure("A")?);
        assert!(!batch.vertices().is_empty());
        let middle = (glyph.uv[0] + glyph.uv[2]) * 0.5;
        for v in batch.vertices() {
            assert!(v.position[0] >= left);
            assert!(v.uv[0] >= middle - f32::EPSILON);
        }
        Ok(())
    }

    #[test]
    fn empty_clip_draws_nothing_but_still_checks_transforms() -> DrawResult {
        let Some(font) = load_font() else {
            return Ok(());
        };
        let tex = dummy_texture();
        let mut batch = TexturedBatch::default();
        let size = batch
            .canvas()
            .clipped(crate::Rect::new(0., 0., 0., 0.))
            .draw_text(&font, tex, "AVÀ", crate::Point { x: 1., y: 2. }, [255; 4])?;
        assert_eq!(size, font.measure("AVÀ")?);
        assert!(batch.vertices().is_empty());
        let revision = batch.revision;
        let bad = crate::Transform2D {
            x_axis: crate::Point { x: 1e38, y: 0. },
            ..crate::Transform2D::IDENTITY
        };
        assert_eq!(
            batch
                .canvas()
                .clipped(crate::Rect::new(0., 0., 0., 0.))
                .transformed(bad)
                .draw_text(&font, tex, "AV", crate::Point { x: 0., y: 0. }, [255; 4]),
            Err(crate::Error::InvalidGeometry)
        );
        assert!(batch.vertices().is_empty());
        assert_eq!(batch.revision, revision);
        Ok(())
    }

    #[test]
    fn scan_errors_precede_transform_errors_under_clip_counting() -> DrawResult {
        let Some(path) = system_font() else {
            return Ok(());
        };
        let strict = VectorFont::load(&path, 16, &charset(), None)?;
        let mut batch = TexturedBatch::default();
        let bad = crate::Transform2D {
            x_axis: crate::Point { x: 1e38, y: 0. },
            ..crate::Transform2D::IDENTITY
        };
        assert_eq!(
            batch
                .canvas()
                .clipped(crate::Rect::new(0., 0., 0., 0.))
                .transformed(bad)
                .draw_text(
                    &strict,
                    dummy_texture(),
                    "A\u{1f642}",
                    crate::Point::default(),
                    [255; 4],
                ),
            Err(crate::Error::InvalidFont)
        );
        assert!(batch.vertices().is_empty());
        Ok(())
    }

    #[test]
    fn glyph_visibility_matches_the_clip() {
        let Some(_font) = load_font() else { return };
        let mut batch = TexturedBatch::default();
        {
            let mut canvas = batch.canvas();
            let clipped = canvas.clipped(crate::Rect::new(0., 0., 40., 1000.));
            assert!(clipped.glyph_visible(crate::Rect::new(0., 0., 20., 10.)));
            assert!(!clipped.glyph_visible(crate::Rect::new(10000., 0., 20., 10.)));
            assert!(!clipped.clip_is_unbounded());
        }
        {
            let mut canvas = batch.canvas();
            let mut clipped = canvas.clipped(crate::Rect::new(0., 0., 40., 1000.));
            let shifted = clipped.translated(10000., 0.);
            assert!(!shifted.glyph_visible(crate::Rect::new(0., 0., 20., 10.)));
        }
        {
            let mut canvas = batch.canvas();
            let mut clipped = canvas.clipped(crate::Rect::new(0., 0., 40., 1000.));
            let rotated = clipped.transformed(crate::Transform2D {
                x_axis: crate::Point { x: 0., y: 1. },
                y_axis: crate::Point { x: -1., y: 0. },
                translation: crate::Point { x: 10000., y: 0. },
            });
            assert!(!rotated.glyph_visible(crate::Rect::new(0., 0., 20., 10.)));
        }
        {
            let mut canvas = batch.canvas();
            let empty = canvas.clipped(crate::Rect::new(0., 0., 0., 0.));
            assert!(!empty.glyph_visible(crate::Rect::new(0., 0., 20., 10.)));
        }
        {
            let plain = batch.canvas();
            assert!(plain.clip_is_unbounded());
            assert!(plain.glyph_visible(crate::Rect::new(10000., 0., 20., 10.)));
        }
    }

    #[test]
    fn clipped_multiline_text_draws_later_lines() -> DrawResult {
        let Some(font) = load_font() else {
            return Ok(());
        };
        let mut batch = TexturedBatch::default();
        let size = batch
            .canvas()
            .clipped(crate::Rect::new(0., 0., 30., 200.))
            .draw_text(
                &font,
                dummy_texture(),
                "AAAA\nAAAA",
                crate::Point { x: 0., y: 0. },
                [255; 4],
            )?;
        assert_eq!(size, font.measure("AAAA\nAAAA")?);
        assert!(!batch.vertices().is_empty());
        assert!(batch.vertices().iter().all(|v| v.position[0] <= 30.));
        assert!(
            batch
                .vertices()
                .iter()
                .any(|v| v.position[1] > font.line_height() + 2.),
            "second line drawn"
        );
        Ok(())
    }

    #[test]
    fn measured_size_does_not_depend_on_origin_rounding() {
        let Some(font) = load_font() else { return };
        let near = font
            .draw(
                &mut TexturedBatch::default(),
                dummy_texture(),
                "AV\nA x",
                0.,
                0.,
                [255; 4],
            )
            .unwrap();
        let far = font
            .draw(
                &mut TexturedBatch::default(),
                dummy_texture(),
                "AV\nA x",
                1_000_000_000.,
                -1_000_000_000.,
                [255; 4],
            )
            .unwrap();
        assert_eq!(near, far);
        let at_origin: Vec<_> = font.placements("AV", 0., 0.).collect();
        let at_far: Vec<_> = font.placements("AV", 100_000., -50_000.).collect();
        for (a, b) in at_origin.iter().zip(&at_far) {
            let a = a.as_ref().unwrap();
            let b = b.as_ref().unwrap();
            assert!((b.dst.origin.x - 100_000. - a.dst.origin.x).abs() < 0.01);
            assert!((b.dst.origin.y + 50_000. - a.dst.origin.y).abs() < 0.01);
            assert_eq!(a.dst.size, b.dst.size);
            assert_eq!(a.uv, b.uv);
        }
    }

    #[test]
    fn bad_origin_is_reported_once_by_placements() {
        let Some(font) = load_font() else { return };
        let mut placements = font.placements("A", f32::NAN, 0.);
        assert_eq!(placements.next(), Some(Err(crate::Error::InvalidGeometry)));
        assert_eq!(placements.next(), None);
    }

    fn dummy_texture() -> crate::Texture {
        crate::Texture::new(1, 0, 0)
    }
}
