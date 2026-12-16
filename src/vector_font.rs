#![deny(missing_docs)]

use crate::{DrawResult, Error, Rect, Size, Texture, TexturedBatch};
use std::{
    cell::{Cell, OnceCell},
    ffi::CString,
    iter::Peekable,
    marker::PhantomData,
    os::raw::{c_char, c_int, c_long, c_short, c_ulong, c_ushort, c_void},
    path::Path,
    rc::Rc,
    str::Chars,
};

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

fn alloc_kern_cache() -> Option<Box<[Cell<KernSlot>]>> {
    let mut slots: Vec<Cell<KernSlot>> = Vec::new();
    slots.try_reserve_exact(KERN_CACHE_SLOTS).ok()?;
    slots.resize_with(KERN_CACHE_SLOTS, || {
        Cell::new(KernSlot {
            key: u32::MAX,
            value: 0.,
        })
    });
    Some(slots.into_boxed_slice())
}

#[derive(Clone, Copy)]
struct KernSlot {
    key: u32,
    value: f32,
}

// FreeType constants, checked against the system headers.
const FT_LOAD_RENDER: c_int = 1 << 2;
const FT_PIXEL_MODE_GRAY: u8 = 2;

#[derive(Clone, Copy)]
struct GlyphRecord {
    ch: char,
    glyph_index: u32,
    advance: f32,
    bearing_x: i32,
    bearing_top: i32,
    bitmap_width: u32,
    bitmap_height: u32,
    atlas_x: u32,
    atlas_y: u32,
    cell_width: u32,
    cell_height: u32,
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

/// Expand coverage bytes to the white RGBA shape the backends fall
/// back to when a device cannot sample a single channel texture with
/// linear filtering. Callers build it per upload. Nothing stores it.
pub(crate) fn coverage_to_rgba(coverage: &[u8]) -> DrawResult<Vec<u8>> {
    let bytes = coverage.len().checked_mul(4).ok_or(Error::InvalidFont)?;
    let mut rgba: Vec<u8> = Vec::new();
    rgba.try_reserve_exact(bytes)
        .map_err(|_| Error::OutOfMemory)?;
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
    // once, and a failed allocation stores None to stay uncached.
    kern_cache: OnceCell<Option<Box<[Cell<KernSlot>]>>>,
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
    atlas_width: u32,
    atlas_height: u32,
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
        let mut chars: Vec<char> = Vec::new();
        chars
            .try_reserve_exact(charset.len())
            .map_err(|_| Error::OutOfMemory)?;
        chars.extend_from_slice(charset);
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
        // SAFETY: the face was just created by FreeType and is still owned.
        let status = unsafe { FT_Set_Pixel_Sizes(face.raw, 0, pixel_size) };
        if status != 0 {
            return Err(Error::InvalidFont);
        }
        // SAFETY: a usable face always carries its size and glyph slot.
        let (ascent, descent, line_height) = unsafe {
            let size = (*face.raw).size;
            if size.is_null() || (*face.raw).glyph.is_null() {
                return Err(Error::InvalidFont);
            }
            let metrics = (*size).metrics;
            let ascent = metrics.ascender as f32 / SUBPIXEL_SCALE;
            let Some(descender) = metrics.descender.checked_neg() else {
                return Err(Error::InvalidFont);
            };
            let descent = descender as f32 / SUBPIXEL_SCALE;
            let mut line_height = metrics.height as f32 / SUBPIXEL_SCALE;
            if line_height <= 0. {
                line_height = ascent + descent;
            }
            (ascent, descent.max(0.), line_height)
        };
        if !ascent.is_finite()
            || !descent.is_finite()
            || !line_height.is_finite()
            || line_height <= 0.
        {
            return Err(Error::InvalidFont);
        }

        let mut staged: Vec<StagedGlyph> = Vec::new();
        staged
            .try_reserve_exact(chars.len())
            .map_err(|_| Error::OutOfMemory)?;
        // The tight pixel total is bounded before each glyph copies its
        // bitmap. A charset that cannot fit the atlas fails here instead
        // of staging unbounded grey data first.
        let mut area_left = MAX_STAGED_AREA;
        for &ch in &chars {
            staged.push(load_glyph(&face, ch, &mut area_left)?);
        }

        let packed = pack(&staged)?;
        let (atlas_width, atlas_height, positions) =
            (packed.width, packed.height, &packed.positions);
        let texels = (atlas_width as usize)
            .checked_mul(atlas_height as usize)
            .ok_or(Error::InvalidFont)?;
        let mut pixels: Vec<u8> = Vec::new();
        pixels
            .try_reserve_exact(texels)
            .map_err(|_| Error::OutOfMemory)?;
        // Zero from the start. The margin around each glyph stays
        // zero, so filtering at a glyph edge samples no coverage from
        // outside the glyph.
        pixels.resize(texels, 0);
        for (glyph, &(cell_x, cell_y)) in staged.iter().zip(positions.iter()) {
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

        let mut glyphs: Vec<GlyphRecord> = Vec::new();
        glyphs
            .try_reserve_exact(staged.len())
            .map_err(|_| Error::OutOfMemory)?;
        for (glyph, &(cell_x, cell_y)) in staged.iter().zip(positions.iter()) {
            let (cell_width, cell_height) = cell_size(glyph);
            glyphs.push(GlyphRecord {
                ch: glyph.ch,
                glyph_index: glyph.index,
                advance: glyph.advance,
                bearing_x: glyph.bearing_x,
                bearing_top: glyph.bearing_top,
                bitmap_width: glyph.width,
                bitmap_height: glyph.height,
                atlas_x: cell_x,
                atlas_y: cell_y,
                cell_width,
                cell_height,
            });
        }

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
            atlas_width,
            atlas_height,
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
        Some(record.info(self.atlas_width, self.atlas_height))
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
        Ok(self.scan(text, 0., 0.)?.0)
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
            // is a miss overall and needs no search.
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
        if let Some(slots) = self.kern_cache.get().and_then(|slots| slots.as_deref())
            && let hit = slots[slot].get()
            && hit.key == key
        {
            return Ok(hit.value);
        }
        let mut pair = FtVector { x: 0, y: 0 };
        // SAFETY: both records carry indices from FT_Get_Char_Index on
        // this face. The font is confined to one thread, and no other
        // borrow of the face is live while a scan runs.
        let status = unsafe {
            FT_Get_Kerning(
                self.face.raw,
                self.glyphs[left].glyph_index,
                self.glyphs[right].glyph_index,
                0,
                &mut pair,
            )
        };
        if status != 0 {
            return Err(Error::InvalidFont);
        }
        let value = pair.x as f32 / SUBPIXEL_SCALE;
        if let Some(slots) = self.kern_cache.get_or_init(alloc_kern_cache).as_deref() {
            slots[slot].set(KernSlot { key, value });
        }
        Ok(value)
    }

    fn scan(&self, text: &str, x: f32, y: f32) -> DrawResult<(Size, usize)> {
        let mut scanner = Scanner::new(self, text, x, y);
        scanner.want_uv = false;
        let mut quads = 0usize;
        while let Some(step) = scanner.next_step() {
            let placement = step?;
            quads = quads.checked_add(1).ok_or(Error::CapacityOverflow)?;
            let right = placement.dst.origin.x + placement.dst.size.width;
            let bottom = placement.dst.origin.y + placement.dst.size.height;
            if !placement.dst.origin.x.is_finite()
                || !placement.dst.origin.y.is_finite()
                || !right.is_finite()
                || !bottom.is_finite()
            {
                return Err(Error::CapacityOverflow);
            }
        }
        let width = scanner.max_width();
        let lines = scanner
            .lines
            .checked_add(1)
            .ok_or(Error::CapacityOverflow)?;
        let height = self.line_height * lines as f32;
        let size = Size { width, height };
        if size.width.is_finite() && size.height.is_finite() {
            Ok((size, quads))
        } else {
            Err(Error::CapacityOverflow)
        }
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
        let (size, quads) = font.scan(text, x, y)?;
        if !(x + size.width).is_finite() || !(y + size.height).is_finite() {
            return Err(Error::CapacityOverflow);
        }
        self.batch.reserve_glyphs(quads)?;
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

impl GlyphRecord {
    fn info(&self, atlas_width: u32, atlas_height: u32) -> VectorGlyphInfo {
        let uv = if self.cell_width == 0 || self.cell_height == 0 {
            [0.; 4]
        } else {
            [
                self.atlas_x as f32 / atlas_width as f32,
                self.atlas_y as f32 / atlas_height as f32,
                (self.atlas_x + self.cell_width) as f32 / atlas_width as f32,
                (self.atlas_y + self.cell_height) as f32 / atlas_height as f32,
            ]
        };
        VectorGlyphInfo {
            ch: self.ch,
            advance: self.advance,
            bearing_x: self.bearing_x as f32,
            bearing_top: self.bearing_top as f32,
            bitmap_size: Size {
                width: self.bitmap_width as f32,
                height: self.bitmap_height as f32,
            },
            uv,
        }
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
    finished: bool,
    bad_origin: bool,
    want_uv: bool,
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
            finished: false,
            // Reported once, on the first step, so a caller that only
            // ever sees items still hears about a bad origin.
            bad_origin: !(text.is_empty() || x.is_finite() && y.is_finite()),
            want_uv: true,
        }
    }

    fn max_width(&self) -> f32 {
        self.widest.max(self.pen)
    }

    fn next_step(&mut self) -> Option<DrawResult<GlyphPlacement>> {
        if self.finished {
            return None;
        }
        if self.bad_origin {
            self.bad_origin = false;
            self.finished = true;
            return Some(Err(Error::InvalidGeometry));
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
                    self.finished = true;
                    return Some(Err(Error::CapacityOverflow));
                }
                continue;
            }
            let (index, record) = match self.font.resolve(ch) {
                Ok(found) => found,
                Err(error) => {
                    self.finished = true;
                    return Some(Err(error));
                }
            };
            if let Some(previous) = self.previous {
                match self.font.kern(previous, index) {
                    Ok(delta) => self.pen += delta,
                    Err(error) => {
                        self.finished = true;
                        return Some(Err(error));
                    }
                }
            }
            self.previous = Some(index);
            if record.cell_width == 0 || record.cell_height == 0 {
                self.pen += record.advance;
                continue;
            }
            let dst = Rect::new(
                self.origin_x + self.pen + record.bearing_x as f32 - GLYPH_MARGIN as f32,
                self.origin_y + self.line + self.font.ascent
                    - record.bearing_top as f32
                    - GLYPH_MARGIN as f32,
                record.cell_width as f32,
                record.cell_height as f32,
            );
            let uv = if self.want_uv {
                record
                    .info(self.font.atlas_width, self.font.atlas_height)
                    .uv
            } else {
                [0.; 4]
            };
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

struct StagedGlyph {
    ch: char,
    index: u32,
    advance: f32,
    bearing_x: i32,
    bearing_top: i32,
    width: u32,
    height: u32,
    gray: Vec<u8>,
}

fn load_glyph(face: &Face, ch: char, area_left: &mut usize) -> DrawResult<StagedGlyph> {
    // SAFETY: the face stays alive for the whole call, and each load is
    // finished before the slot is read again for the next character.
    let index = unsafe { FT_Get_Char_Index(face.raw, ch as c_ulong) };
    if index == 0 {
        return Err(Error::InvalidFont);
    }
    let status = unsafe { FT_Load_Char(face.raw, ch as c_ulong, FT_LOAD_RENDER) };
    if status != 0 {
        return Err(Error::InvalidFont);
    }
    // SAFETY: the slot pointer is owned by the face. The fields copied
    // here stay valid until the next load on this face.
    let (advance_raw, bearing_x, bearing_top, bitmap) = unsafe {
        let slot = (*face.raw).glyph;
        if slot.is_null() {
            return Err(Error::InvalidFont);
        }
        (
            (*slot).metrics.hori_advance,
            (*slot).bitmap_left,
            (*slot).bitmap_top,
            (*slot).bitmap,
        )
    };
    let advance = advance_raw as f32 / SUBPIXEL_SCALE;
    if !advance.is_finite() {
        return Err(Error::InvalidFont);
    }
    let (width, height) = (bitmap.width, bitmap.rows);
    if width == 0 && height == 0 {
        return Ok(StagedGlyph {
            ch,
            index,
            advance,
            bearing_x,
            bearing_top,
            width: 0,
            height: 0,
            gray: Vec::new(),
        });
    }
    if width == 0
        || height == 0
        || width > MAX_ATLAS_DIMENSION
        || height > MAX_ATLAS_DIMENSION
        || bitmap.pixel_mode != FT_PIXEL_MODE_GRAY
        || bitmap.buffer.is_null()
        || !(2..=256).contains(&bitmap.num_grays)
    {
        return Err(Error::InvalidFont);
    }
    // Bound the tight copy before allocating it. The caller budget is
    // the atlas texel count, so the staged total stays bounded too.
    let area = (width as usize)
        .checked_mul(height as usize)
        .ok_or(Error::InvalidFont)?;
    if area > *area_left {
        return Err(Error::InvalidFont);
    }
    // SAFETY: the rasterizer owns this buffer for the glyph slot and its
    // allocation spans one stride per row. The slot stays untouched
    // until the copy finishes. Only live width bytes per row get sliced.
    let gray =
        unsafe { unpack_gray_ptr(bitmap.buffer, width, height, bitmap.pitch, bitmap.num_grays) }?;
    *area_left -= area;
    Ok(StagedGlyph {
        ch,
        index,
        advance,
        bearing_x,
        bearing_top,
        width,
        height,
        gray,
    })
}

fn checked_stride(pitch: i32, width: u32) -> DrawResult<(i64, usize)> {
    // Widen before negating, then take the absolute value checked.
    let pitch = i64::from(pitch);
    let stride = pitch.checked_abs().ok_or(Error::InvalidFont)?;
    if pitch == 0 || stride < i64::from(width) {
        return Err(Error::InvalidFont);
    }
    let stride = usize::try_from(stride).map_err(|_| Error::InvalidFont)?;
    Ok((pitch, stride))
}

/// Bytes from the buffer start to the last live pixel of the last row.
fn row_span(width: u32, height: u32, stride: usize) -> DrawResult<usize> {
    (height as usize - 1)
        .checked_mul(stride)
        .and_then(|skip| skip.checked_add(width as usize))
        .ok_or(Error::InvalidFont)
}

fn physical_row(row: usize, height: u32, pitch: i64) -> usize {
    if pitch < 0 {
        height as usize - 1 - row
    } else {
        row
    }
}

/// Append one live row. Samples scale from `0..num_grays` to `0..255`.
fn push_row(out: &mut Vec<u8>, bytes: &[u8], num_grays: u16) -> DrawResult<()> {
    if num_grays == 256 {
        out.extend_from_slice(bytes);
        return Ok(());
    }
    let top = u32::from(num_grays - 1);
    for &sample in bytes {
        if u16::from(sample) >= num_grays {
            return Err(Error::InvalidFont);
        }
        out.push((u32::from(sample) * 255 / top) as u8);
    }
    Ok(())
}

/// Copy tight rows from physical storage held in a slice. Negative
/// pitch stores the bottom logical row first, so logical row `r` sits
/// at physical row `height - 1 - r`. Stepping by the signed pitch from
/// the buffer start would read before the buffer.
#[cfg(test)]
fn unpack_gray(
    physical: &[u8],
    width: u32,
    height: u32,
    pitch: i32,
    num_grays: u16,
) -> DrawResult<Vec<u8>> {
    if width == 0 || height == 0 || !(2..=256).contains(&num_grays) {
        return Err(Error::InvalidFont);
    }
    let (_, stride) = checked_stride(pitch, width)?;
    if physical.len() < row_span(width, height, stride)? {
        return Err(Error::InvalidFont);
    }
    // SAFETY: The input slice covers the complete checked span.
    unsafe { unpack_gray_ptr(physical.as_ptr(), width, height, pitch, num_grays) }
}

/// Copy a raw FreeType bitmap. Only the live `width` bytes of
/// each row become a slice. Padding bytes may be uninitialized, so no
/// slice ever covers the full span.
///
/// # Safety
/// `buffer` must stay valid for the checked span for the call. FreeType
/// glyph slots meet this until the next load on the face.
unsafe fn unpack_gray_ptr(
    buffer: *const u8,
    width: u32,
    height: u32,
    pitch: i32,
    num_grays: u16,
) -> DrawResult<Vec<u8>> {
    if width == 0 || height == 0 || !(2..=256).contains(&num_grays) {
        return Err(Error::InvalidFont);
    }
    let (pitch, stride) = checked_stride(pitch, width)?;
    // One span calculation bounds every row offset below.
    let span = row_span(width, height, stride)?;
    if isize::try_from(span).is_err() {
        return Err(Error::InvalidFont);
    }
    let mut gray: Vec<u8> = Vec::new();
    gray.try_reserve_exact(
        (width as usize)
            .checked_mul(height as usize)
            .ok_or(Error::InvalidFont)?,
    )
    .map_err(|_| Error::OutOfMemory)?;
    for row in 0..height as usize {
        let start = physical_row(row, height, pitch)
            .checked_mul(stride)
            .ok_or(Error::InvalidFont)?;
        // SAFETY: `start` is below the checked span, and the buffer is
        // valid for that span by the caller contract. The first `width`
        // bytes at that offset are live pixels.
        let src = unsafe { buffer.add(start) };
        // SAFETY: same contract. Only live pixels are sliced here.
        let bytes = unsafe { std::slice::from_raw_parts(src, width as usize) };
        push_row(&mut gray, bytes, num_grays)?;
    }
    Ok(gray)
}

/// Shelf pack over the power-of-two widths that fit the widest cell,
/// keeping the smallest area, then the squarest shape. Glyphs keep
/// charset order, which keeps the atlas stable between runs of the
/// same inputs. Returns the atlas size and one cell origin per staged
/// glyph.
struct PackedAtlas {
    width: u32,
    height: u32,
    positions: Vec<(u32, u32)>,
}

fn cell_size(glyph: &StagedGlyph) -> (u32, u32) {
    if glyph.width == 0 {
        (0, 0)
    } else {
        (
            glyph.width + 2 * GLYPH_MARGIN,
            glyph.height + 2 * GLYPH_MARGIN,
        )
    }
}

/// Shelf height at `width`, or None when it passes `cap` or a checked
/// sum overflows. Used height never shrinks, so passing the cap ends
/// the trial early.
fn shelf_height(staged: &[StagedGlyph], width: u32, cap: u32) -> Option<u32> {
    let (mut x, mut y, mut row_height) = (0u32, 0u32, 0u32);
    for glyph in staged {
        let (cell_w, cell_h) = cell_size(glyph);
        if cell_w == 0 {
            continue;
        }
        if x > 0 && x.checked_add(cell_w)? > width {
            y = y.checked_add(row_height)?;
            x = 0;
            row_height = 0;
        }
        x = x.checked_add(cell_w)?;
        row_height = row_height.max(cell_h);
        if y.checked_add(row_height)? > cap {
            return None;
        }
    }
    y.checked_add(row_height)
}

fn pack(staged: &[StagedGlyph]) -> DrawResult<PackedAtlas> {
    let widest = staged.iter().map(|g| cell_size(g).0).max().unwrap_or(0);
    let mut positions: Vec<(u32, u32)> = Vec::new();
    positions
        .try_reserve_exact(staged.len())
        .map_err(|_| Error::OutOfMemory)?;
    if widest == 0 {
        positions.resize(staged.len(), (0, 0));
        return Ok(PackedAtlas {
            width: 1,
            height: 1,
            positions,
        });
    }
    if widest > MAX_ATLAS_DIMENSION {
        return Err(Error::InvalidFont);
    }
    // Try the powers of two that can hold the widest cell, at most
    // twelve widths, and keep the smallest area. Ties prefer the
    // squarer atlas, then the narrower one. Shelf height is not
    // monotone in width, so no bound from other widths is trusted.
    // The trials allocate nothing and stop at the atlas height cap.
    let mut best: Option<(u64, u32, u32, u32)> = None;
    let mut width = widest.next_power_of_two();
    while width <= MAX_ATLAS_DIMENSION {
        if let Some(height) = shelf_height(staged, width, MAX_ATLAS_DIMENSION)
            && height > 0
        {
            let area = u64::from(width) * u64::from(height);
            let score = (area, width.abs_diff(height), width, height);
            if best.is_none_or(|current| score < current) {
                best = Some(score);
            }
        }
        match width.checked_mul(2) {
            Some(next) => width = next,
            None => break,
        }
    }
    let (_, _, width, height) = best.ok_or(Error::InvalidFont)?;
    // Place once at the winning width. Every coordinate is checked
    // against the atlas before it is recorded.
    let (mut x, mut y, mut row_height) = (0u32, 0u32, 0u32);
    for glyph in staged {
        let (cell_w, cell_h) = cell_size(glyph);
        if cell_w == 0 {
            positions.push((0, 0));
            continue;
        }
        if x > 0 {
            let end = x.checked_add(cell_w).ok_or(Error::InvalidFont)?;
            if end > width {
                x = 0;
                y = y.checked_add(row_height).ok_or(Error::InvalidFont)?;
                row_height = 0;
            }
        }
        let right = x.checked_add(cell_w).ok_or(Error::InvalidFont)?;
        let bottom = y.checked_add(cell_h).ok_or(Error::InvalidFont)?;
        if right > width || bottom > MAX_ATLAS_DIMENSION {
            return Err(Error::InvalidFont);
        }
        positions.push((x, y));
        x = right;
        row_height = row_height.max(cell_h);
    }
    if y.checked_add(row_height).ok_or(Error::InvalidFont)? != height {
        return Err(Error::InvalidFont);
    }
    Ok(PackedAtlas {
        width,
        height,
        positions,
    })
}

// FreeType declarations. Only the fields read here are named. The structs
// are prefixes of the C layouts in the system headers, with the offsets
// asserted below on 64 bit Linux.
#[allow(dead_code)]
#[repr(C)]
#[derive(Clone, Copy)]
struct FtVector {
    x: c_long,
    y: c_long,
}

#[allow(dead_code)]
#[repr(C)]
#[derive(Clone, Copy)]
struct FtBitmap {
    rows: u32,
    width: u32,
    pitch: c_int,
    buffer: *mut u8,
    num_grays: c_ushort,
    pixel_mode: u8,
    palette_mode: u8,
    palette: *mut c_void,
}

#[allow(dead_code)]
#[repr(C)]
#[derive(Clone, Copy)]
struct FtGlyphMetrics {
    width: c_long,
    height: c_long,
    hori_bearing_x: c_long,
    hori_bearing_y: c_long,
    hori_advance: c_long,
    vert_bearing_x: c_long,
    vert_bearing_y: c_long,
    vert_advance: c_long,
}

#[allow(dead_code)]
#[repr(C)]
struct FtGlyphSlotRec {
    library: *mut c_void,
    face: *mut FtFaceRec,
    next: *mut FtGlyphSlotRec,
    glyph_index: u32,
    generic: [*mut c_void; 2],
    metrics: FtGlyphMetrics,
    linear_hori_advance: c_long,
    linear_vert_advance: c_long,
    advance: FtVector,
    format: c_int,
    bitmap: FtBitmap,
    bitmap_left: c_int,
    bitmap_top: c_int,
}

#[allow(dead_code)]
#[repr(C)]
#[derive(Clone, Copy)]
struct FtSizeMetrics {
    x_ppem: c_ushort,
    y_ppem: c_ushort,
    x_scale: c_long,
    y_scale: c_long,
    ascender: c_long,
    descender: c_long,
    height: c_long,
    max_advance: c_long,
}

#[allow(dead_code)]
#[repr(C)]
struct FtSizeRec {
    face: *mut FtFaceRec,
    generic: [*mut c_void; 2],
    metrics: FtSizeMetrics,
    internal: *mut c_void,
}

#[allow(dead_code)]
#[repr(C)]
struct FtGeneric {
    data: *mut c_void,
    finalizer: *mut c_void,
}

#[allow(dead_code)]
#[repr(C)]
struct FtFaceRec {
    num_faces: c_long,
    face_index: c_long,
    face_flags: c_long,
    style_flags: c_long,
    num_glyphs: c_long,
    family_name: *const c_char,
    style_name: *const c_char,
    num_fixed_sizes: c_int,
    available_sizes: *mut c_void,
    num_charmaps: c_int,
    charmaps: *mut c_void,
    generic: FtGeneric,
    bbox: [c_long; 4],
    units_per_em: c_ushort,
    ascender: c_short,
    descender: c_short,
    height: c_short,
    max_advance_width: c_short,
    max_advance_height: c_short,
    underline_position: c_short,
    underline_thickness: c_short,
    glyph: *mut FtGlyphSlotRec,
    size: *mut FtSizeRec,
}

#[cfg(target_pointer_width = "64")]
const _: () = {
    use std::mem::{offset_of, size_of};
    // FT_Long follows C long, which stays 32 bits on Win64.
    let long = size_of::<c_long>();
    assert!(size_of::<FtVector>() == 2 * long && offset_of!(FtVector, y) == long);
    assert!(size_of::<FtBitmap>() == 40);
    assert!(offset_of!(FtBitmap, pitch) == 8);
    assert!(offset_of!(FtBitmap, buffer) == 16);
    assert!(offset_of!(FtBitmap, pixel_mode) == 26);
    assert!(size_of::<FtGlyphMetrics>() == 8 * long);
    assert!(offset_of!(FtGlyphMetrics, hori_advance) == 4 * long);
    assert!(offset_of!(FtGlyphSlotRec, metrics) == 48);
    assert!(offset_of!(FtGlyphSlotRec, bitmap) == if cfg!(windows) { 104 } else { 152 });
    assert!(offset_of!(FtGlyphSlotRec, bitmap_left) == offset_of!(FtGlyphSlotRec, bitmap) + 40);
    assert!(size_of::<FtSizeMetrics>() == 7 * long);
    assert!(offset_of!(FtSizeMetrics, ascender) == 3 * long);
    assert!(offset_of!(FtSizeRec, metrics) == 24);
    assert!(offset_of!(FtFaceRec, glyph) == if cfg!(windows) { 120 } else { 152 });
    assert!(offset_of!(FtFaceRec, size) == offset_of!(FtFaceRec, glyph) + 8);
};

#[cfg_attr(windows, link(name = "freetype", kind = "raw-dylib"))]
#[cfg_attr(not(windows), link(name = "freetype"))]
unsafe extern "C" {
    fn FT_Init_FreeType(library: *mut *mut c_void) -> c_int;
    fn FT_Done_FreeType(library: *mut c_void) -> c_int;
    fn FT_New_Face(
        library: *mut c_void,
        filepathname: *const c_char,
        face_index: c_long,
        aface: *mut *mut FtFaceRec,
    ) -> c_int;
    #[cfg(windows)]
    fn FT_New_Memory_Face(
        library: *mut c_void,
        data: *const u8,
        size: c_long,
        face_index: c_long,
        out: *mut *mut FtFaceRec,
    ) -> c_int;
    fn FT_Done_Face(face: *mut FtFaceRec) -> c_int;
    fn FT_Set_Pixel_Sizes(face: *mut FtFaceRec, width: u32, height: u32) -> c_int;
    fn FT_Get_Char_Index(face: *mut FtFaceRec, charcode: c_ulong) -> u32;
    fn FT_Load_Char(face: *mut FtFaceRec, charcode: c_ulong, load_flags: c_int) -> c_int;
    fn FT_Get_Kerning(
        face: *mut FtFaceRec,
        left_glyph: u32,
        right_glyph: u32,
        kern_mode: u32,
        akerning: *mut FtVector,
    ) -> c_int;
}

struct Library(*mut c_void);

impl Library {
    fn init() -> DrawResult<Self> {
        let mut ptr: *mut c_void = std::ptr::null_mut();
        // SAFETY: `ptr` is a valid out slot for the new library handle.
        let status = unsafe { FT_Init_FreeType(&mut ptr) };
        if status != 0 || ptr.is_null() {
            return Err(Error::InvalidFont);
        }
        Ok(Self(ptr))
    }
}

impl Drop for Library {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the handle was created by FT_Init_FreeType and the
            // face that borrowed it is dropped before this guard.
            unsafe {
                FT_Done_FreeType(self.0);
            }
        }
    }
}

struct Face {
    raw: *mut FtFaceRec,
    #[cfg(windows)]
    _data: Option<Vec<u8>>,
}

impl Face {
    fn new(library: &Library, path: &Path) -> DrawResult<Self> {
        let mut ptr = std::ptr::null_mut();
        #[cfg(windows)]
        if !path.as_os_str().as_encoded_bytes().is_ascii() {
            // FreeType's Windows stream opens ANSI paths. Rust opens Unicode
            // paths natively and the face must own the bytes until FT_Done_Face.
            use std::io::Read;
            let mut file = std::fs::File::open(path).map_err(|_| Error::InvalidFont)?;
            let len = file.metadata().map_err(|_| Error::InvalidFont)?.len();
            let len = c_long::try_from(len).map_err(|_| Error::InvalidFont)?;
            let mut data = Vec::new();
            data.try_reserve_exact(len as usize)
                .map_err(|_| Error::OutOfMemory)?;
            data.resize(len as usize, 0);
            file.read_exact(&mut data).map_err(|_| Error::InvalidFont)?;
            // SAFETY: The live library and boxed face share a lifetime. Moving
            // the Vec into the guard leaves its allocation at a stable address.
            let status = unsafe { FT_New_Memory_Face(library.0, data.as_ptr(), len, 0, &mut ptr) };
            if status != 0 || ptr.is_null() {
                return Err(Error::InvalidFont);
            }
            return Ok(Self {
                raw: ptr,
                _data: Some(data),
            });
        }
        let path =
            CString::new(path.as_os_str().as_encoded_bytes()).map_err(|_| Error::InvalidFont)?;
        // SAFETY: The NUL-terminated path stays live through opening the face.
        let status = unsafe { FT_New_Face(library.0, path.as_ptr(), 0, &mut ptr) };
        if status != 0 || ptr.is_null() {
            return Err(Error::InvalidFont);
        }
        Ok(Self {
            raw: ptr,
            #[cfg(windows)]
            _data: None,
        })
    }
}

impl Drop for Face {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: the handle was created by FT_New_Face and is owned
            // by this guard alone.
            unsafe {
                FT_Done_Face(self.raw);
            }
        }
    }
}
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
    for candidate in [
        "/usr/share/fonts/TTF/DejaVuSans.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/TTF/DejaVuSansMono.ttf",
        "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
        "/usr/share/fonts/TTF/LiberationSans-Regular.ttf",
        "/usr/share/fonts/opentype/noto/NotoSans-Regular.ttf",
    ] {
        let path = std::path::PathBuf::from(candidate);
        if path.is_file() {
            return Some(path);
        }
    }
    None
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
        for candidate in [
            "/usr/share/fonts/TTF/DejaVuSans.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
            "/usr/share/fonts/TTF/LiberationSans-Regular.ttf",
            "/usr/share/fonts/opentype/noto/NotoSans-Regular.ttf",
            "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
            "/usr/share/fonts/Adwaita/AdwaitaSans-Regular.ttf",
        ] {
            let path = PathBuf::from(candidate);
            if path.is_file() {
                return Some(path);
            }
        }
        None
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
    fn pack_minimizes_area_and_keeps_cells_inside_and_disjoint() {
        use super::{StagedGlyph, pack};
        let glyph = |ch: char, width: u32, height: u32| StagedGlyph {
            ch,
            index: 1,
            advance: 1.,
            bearing_x: 0,
            bearing_top: 0,
            width,
            height,
            gray: vec![0; (width * height) as usize],
        };
        let staged = vec![
            glyph('a', 10, 12),
            glyph('b', 30, 5),
            glyph('c', 0, 0),
            glyph('d', 7, 20),
            glyph('e', 16, 16),
        ];
        let packed = pack(&staged).unwrap();
        assert_eq!(packed.positions.len(), staged.len());
        assert!(packed.width >= 32 && packed.height >= 22);
        assert!(packed.width <= super::MAX_ATLAS_DIMENSION);
        assert!(packed.height <= super::MAX_ATLAS_DIMENSION);
        // Independent brute force over the power-of-two widths that
        // fit the widest cell must not beat the chosen area, and the
        // chosen width is itself a power of two.
        assert!(packed.width.is_power_of_two(), "width {}", packed.width);
        let cells: Vec<(u32, u32)> = staged.iter().map(super::cell_size).collect();
        let widest = cells.iter().map(|c| c.0).max().unwrap();
        let mut best_area = u64::MAX;
        let mut width = widest.next_power_of_two();
        while width <= super::MAX_ATLAS_DIMENSION {
            let (mut x, mut y, mut row) = (0u32, 0u32, 0u32);
            for &(w, h) in &cells {
                if w == 0 {
                    continue;
                }
                if x > 0 && x + w > width {
                    y += row;
                    x = 0;
                    row = 0;
                }
                x += w;
                row = row.max(h);
            }
            let height = y + row;
            if height <= super::MAX_ATLAS_DIMENSION && height > 0 {
                best_area = best_area.min(u64::from(width) * u64::from(height));
            }
            width *= 2;
        }
        assert_eq!(
            u64::from(packed.width) * u64::from(packed.height),
            best_area,
            "pack did not choose a minimum area power-of-two width"
        );
        // Every cell sits inside the atlas and no two cells overlap.
        let mut placed: Vec<(u32, u32, u32, u32)> = Vec::new();
        for (&(w, h), &(x, y)) in cells.iter().zip(&packed.positions) {
            if w == 0 {
                continue;
            }
            assert!(x + w <= packed.width && y + h <= packed.height);
            for &(px, py, pw, ph) in &placed {
                assert!(
                    x + w <= px || px + pw <= x || y + h <= py || py + ph <= y,
                    "cells overlap at ({x},{y})"
                );
            }
            placed.push((x, y, w, h));
        }
        // All empty glyphs fit in a 1 by 1 atlas.
        let empty = pack(&[glyph(' ', 0, 0)]).unwrap();
        assert_eq!((empty.width, empty.height), (1, 1));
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

    fn direct_kern(font: &VectorFont, left: usize, right: usize) -> f32 {
        let mut pair = super::FtVector { x: 0, y: 0 };
        // SAFETY: both indices came from FT_Get_Char_Index on this face.
        let status = unsafe {
            super::FT_Get_Kerning(
                font.face.raw,
                font.glyphs[left].glyph_index,
                font.glyphs[right].glyph_index,
                0,
                &mut pair,
            )
        };
        assert_eq!(status, 0);
        pair.x as f32 / super::SUBPIXEL_SCALE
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
                pen += direct_kern(font, previous_index, index);
            }
            previous = Some(index);
            if record.cell_width == 0 || record.cell_height == 0 {
                pen += record.advance;
                continue;
            }
            let dst = crate::Rect::new(
                x + pen + record.bearing_x as f32 - super::GLYPH_MARGIN as f32,
                y + line + font.ascent() - record.bearing_top as f32 - super::GLYPH_MARGIN as f32,
                record.cell_width as f32,
                record.cell_height as f32,
            );
            out.push(crate::GlyphPlacement {
                ch,
                glyph: record.ch,
                dst,
                uv: record.info(font.atlas_width, font.atlas_height).uv,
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
    fn negative_pitch_reads_physical_rows_in_reverse() {
        use super::unpack_gray;
        // Logical rows top to bottom are [1,2], [3,4], [5,6] with one
        // padding byte per row. Positive pitch stores them in that order.
        let down = [1, 2, 99, 3, 4, 99, 5, 6, 99];
        assert_eq!(
            unpack_gray(&down, 2, 3, 3, 256).unwrap(),
            vec![1, 2, 3, 4, 5, 6]
        );
        // Negative pitch stores the bottom logical row at the buffer
        // start. Reading row * pitch would step before the buffer.
        let up = [5, 6, 99, 3, 4, 99, 1, 2, 99];
        assert_eq!(
            unpack_gray(&up, 2, 3, -3, 256).unwrap(),
            vec![1, 2, 3, 4, 5, 6]
        );
        // Rejections happen before any row is copied.
        assert!(unpack_gray(&up, 2, 3, 0, 256).is_err());
        assert!(unpack_gray(&up, 4, 3, 3, 256).is_err());
        assert!(unpack_gray(&up[..5], 2, 3, -3, 256).is_err());
        assert!(unpack_gray(&up, 2, 3, -3, 4).is_err());
        assert!(unpack_gray(&up, 2, 3, -3, 0).is_err());
        assert!(unpack_gray(&up, 2, 3, -3, 257).is_err());
        // Samples below 256 grey levels scale to the full 0..255 range.
        assert_eq!(
            unpack_gray(&[0, 1, 2, 3], 2, 2, 2, 4).unwrap(),
            vec![0, 85, 170, 255]
        );
        assert_eq!(unpack_gray(&[0, 3], 2, 1, -2, 4).unwrap(), vec![0, 255]);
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
