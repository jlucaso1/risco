use crate::{Batch, Color, DrawResult, Error, Point, Rect, Size};
use std::{iter::Peekable, str::Chars};

/// One user supplied bitmap glyph.
///
/// `rows` holds one entry per cell row, from the top row to the bottom row.
/// Only the low `width` bits of each entry are read. The highest of those
/// bits is the leftmost cell, so a width 5 row written as `0b01110` lights
/// the middle three cells. Bits above `width` must be zero.
///
/// All glyphs in one font must share the same number of rows. The caller
/// owns the glyph data and Risco ships no font of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Glyph<'a> {
    /// Character this glyph draws.
    pub ch: char,
    /// Cells across. A validated font requires a width from 1 to 32.
    pub width: u32,
    /// One entry per row, top row first. See the struct notes for the bit rules.
    pub rows: &'a [u32],
}

impl<'a> Glyph<'a> {
    /// Store a glyph as given. [`BitmapFont::new`] validates the table.
    pub const fn new(ch: char, width: u32, rows: &'a [u32]) -> Self {
        Self { ch, width, rows }
    }
}

/// A validated set of bitmap glyphs plus the fallback for unknown characters.
///
/// `glyphs` must be in strictly ascending order by `ch`, with no repeats.
/// Validation checks that order once and lookup then uses binary search.
///
/// One Unicode scalar maps to one glyph. There is no shaping, combining or
/// grapheme clustering, so a combining accent draws through the fallback
/// glyph of its own. Callers who need composed characters supply a glyph
/// for the composed scalar, such as `é` as a single `char`.
///
/// `'\n'` starts a new line. A `'\r'` immediately before it is ignored as
/// part of the line ending. A lone `'\r'` is an ordinary character and goes
/// through the missing glyph policy below.
///
/// A character with no glyph uses the fallback glyph given to
/// [`BitmapFont::new`], with that glyph's width. Without a fallback,
/// measuring and drawing fail with [`Error::InvalidText`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BitmapFont<'a> {
    glyphs: &'a [Glyph<'a>],
    fallback: Option<&'a Glyph<'a>>,
    height: u32,
}

impl<'a> BitmapFont<'a> {
    /// Validate `glyphs` once and keep the slice without copying it.
    ///
    /// Fails with [`Error::InvalidText`] for an empty font, a glyph width
    /// outside 1 to 32, rows of differing lengths, a row with bits above
    /// its width, characters out of strict ascending order, a glyph for
    /// `'\n'` or `'\r'`, or a fallback character that is missing or
    /// structural. Validation is one pass over the table and allocates
    /// nothing.
    pub fn new(glyphs: &'a [Glyph<'a>], fallback: Option<char>) -> DrawResult<Self> {
        let first = glyphs.first().ok_or(Error::InvalidText)?;
        let height = u32::try_from(first.rows.len()).map_err(|_| Error::InvalidText)?;
        if height == 0 {
            return Err(Error::InvalidText);
        }
        let mut previous: Option<char> = None;
        for glyph in glyphs {
            if glyph.ch == '\n' || glyph.ch == '\r' || !(1..=32).contains(&glyph.width) {
                return Err(Error::InvalidText);
            }
            if previous.is_some_and(|seen| glyph.ch <= seen) {
                return Err(Error::InvalidText);
            }
            previous = Some(glyph.ch);
            if glyph.rows.len() != height as usize {
                return Err(Error::InvalidText);
            }
            let mask = mask(glyph.width);
            if glyph.rows.iter().any(|row| row & !mask != 0) {
                return Err(Error::InvalidText);
            }
        }
        let fallback = match fallback {
            None => None,
            Some(ch) if ch == '\n' || ch == '\r' => return Err(Error::InvalidText),
            Some(ch) => Some(
                glyphs
                    .binary_search_by_key(&ch, |glyph| glyph.ch)
                    .ok()
                    .map(|index| &glyphs[index])
                    .ok_or(Error::InvalidText)?,
            ),
        };
        Ok(Self {
            glyphs,
            fallback,
            height,
        })
    }

    /// Glyph rows in one line.
    pub const fn height(&self) -> u32 {
        self.height
    }

    fn find(&self, ch: char) -> DrawResult<&'a Glyph<'a>> {
        match self.glyphs.binary_search_by_key(&ch, |glyph| glyph.ch) {
            Ok(index) => Ok(&self.glyphs[index]),
            Err(_) => self.fallback.ok_or(Error::InvalidText),
        }
    }

    /// Size in pixels of `text` drawn at `scale`, without drawing anything.
    ///
    /// Lines split on `'\n'`. The width is the widest line. One empty cell
    /// separates glyphs and lines, and that gap is not counted after the
    /// last glyph or line. Empty text measures zero wide and one line high.
    /// `scale` is the pixel size of one cell and must be positive and
    /// finite.
    pub fn measure(&self, text: &str, scale: f32) -> DrawResult<Size> {
        check_scale(scale)?;
        let (layout, _) = self.scan(text, false)?;
        to_pixels(layout.width, layout.height, scale)
    }

    fn scan(&self, text: &str, count_runs: bool) -> DrawResult<(Layout, usize)> {
        let mut layout = Layout {
            width: 0,
            height: self.height,
        };
        let mut runs = 0usize;
        let mut steps = Steps::new(self, text);
        while let Some(step) = steps.next().transpose()? {
            match step {
                Step::Glyph(glyph, x, y) => {
                    let right = x.checked_add(glyph.width).ok_or(Error::CapacityOverflow)?;
                    let bottom = y.checked_add(self.height).ok_or(Error::CapacityOverflow)?;
                    layout.width = layout.width.max(right);
                    layout.height = layout.height.max(bottom);
                    if count_runs {
                        for &row in glyph.rows {
                            let count = Runs::new(row, glyph.width).count();
                            runs = runs.checked_add(count).ok_or(Error::CapacityOverflow)?;
                        }
                    }
                }
                Step::Newline(y) => {
                    let bottom = y.checked_add(self.height).ok_or(Error::CapacityOverflow)?;
                    layout.height = layout.height.max(bottom);
                }
            }
        }
        Ok((layout, runs))
    }

    /// Draw `text` with its first cell at (`x`, `y`) and return its size.
    ///
    /// Each horizontal run of lit cells becomes one rectangle in `color`,
    /// `scale` pixels high and one cell wide per cell in the run. Adjacent
    /// cells in a run share the color, so the merged rectangle covers the
    /// same area as the cells it replaces. The batch is reserved for every
    /// rectangle before the first one is drawn, and the origin plus the
    /// measured size must stay finite, so a failing call leaves the batch
    /// vertices intact. Empty or newline only text draws nothing.
    pub fn draw(
        &self,
        batch: &mut Batch,
        text: &str,
        x: f32,
        y: f32,
        scale: f32,
        color: Color,
    ) -> DrawResult<Size> {
        if !x.is_finite() || !y.is_finite() {
            return Err(Error::InvalidText);
        }
        check_scale(scale)?;
        let (layout, planned) = self.scan(text, true)?;
        let size = to_pixels(layout.width, layout.height, scale)?;
        // A finite size at a finite origin can still overflow at the far
        // edge. Every emitted coordinate lies between the origin and that
        // edge, so checking both edges now keeps every vertex finite.
        if !(x + size.width).is_finite() || !(y + size.height).is_finite() {
            return Err(Error::CapacityOverflow);
        }
        batch.reserve_triangles(planned.checked_mul(2).ok_or(Error::CapacityOverflow)?)?;
        self.runs(text, Point { x, y }, scale, |r| {
            batch.rect(r.origin.x, r.origin.y, r.size.width, r.size.height, color)
        })?;
        Ok(size)
    }

    pub(crate) fn runs(
        &self,
        text: &str,
        origin: Point,
        scale: f32,
        mut draw: impl FnMut(Rect) -> DrawResult,
    ) -> DrawResult {
        for step in Steps::new(self, text) {
            let Step::Glyph(glyph, cell_x, cell_y) = step? else {
                continue;
            };
            for (row, bits) in glyph.rows.iter().enumerate() {
                for (start, len) in Runs::new(*bits, glyph.width) {
                    draw(Rect::new(
                        origin.x + (cell_x + start) as f32 * scale,
                        origin.y + (cell_y as usize + row) as f32 * scale,
                        len as f32 * scale,
                        scale,
                    ))?;
                }
            }
        }
        Ok(())
    }
}

const fn mask(width: u32) -> u32 {
    if width >= 32 {
        u32::MAX
    } else {
        (1 << width) - 1
    }
}

fn check_scale(scale: f32) -> DrawResult {
    if scale.is_finite() && scale > 0. {
        Ok(())
    } else {
        Err(Error::InvalidText)
    }
}

fn to_pixels(width: u32, height: u32, scale: f32) -> DrawResult<Size> {
    let size = Size {
        width: width as f32 * scale,
        height: height as f32 * scale,
    };
    if size.width.is_finite() && size.height.is_finite() {
        Ok(size)
    } else {
        Err(Error::CapacityOverflow)
    }
}

struct Layout {
    width: u32,
    height: u32,
}

enum Step<'g> {
    Glyph(&'g Glyph<'g>, u32, u32),
    Newline(u32),
}

/// Horizontal runs of lit cells in one row, left to right.
///
/// The highest of the low `width` bits is the leftmost cell, matching the
/// glyph layout. Each item is a starting column and a run length in cells.
/// Counting and emitting both walk this iterator, so the reservation in
/// `draw` always matches the rectangles it then writes.
struct Runs {
    row: u32,
    width: u32,
    col: u32,
}

impl Runs {
    fn new(row: u32, width: u32) -> Self {
        Self { row, width, col: 0 }
    }

    fn lit(&self, col: u32) -> bool {
        self.row >> (self.width - 1 - col) & 1 == 1
    }
}

impl Iterator for Runs {
    type Item = (u32, u32);

    fn next(&mut self) -> Option<Self::Item> {
        while self.col < self.width && !self.lit(self.col) {
            self.col += 1;
        }
        if self.col == self.width {
            return None;
        }
        let start = self.col;
        while self.col < self.width && self.lit(self.col) {
            self.col += 1;
        }
        Some((start, self.col - start))
    }
}

struct Steps<'a, 'g> {
    font: &'a BitmapFont<'g>,
    chars: Peekable<Chars<'a>>,
    x: u32,
    y: u32,
}

impl<'a, 'g> Steps<'a, 'g> {
    fn new(font: &'a BitmapFont<'g>, text: &'a str) -> Self {
        Self {
            font,
            chars: text.chars().peekable(),
            x: 0,
            y: 0,
        }
    }

    fn newline(&mut self) -> DrawResult<Step<'g>> {
        self.y = self
            .y
            .checked_add(self.font.height)
            .and_then(|y| y.checked_add(1))
            .ok_or(Error::CapacityOverflow)?;
        self.x = 0;
        Ok(Step::Newline(self.y))
    }
}

impl<'a, 'g> Iterator for Steps<'a, 'g> {
    type Item = DrawResult<Step<'g>>;

    fn next(&mut self) -> Option<Self::Item> {
        let ch = self.chars.next()?;
        if ch == '\n' || (ch == '\r' && self.chars.peek() == Some(&'\n')) {
            if ch == '\r' {
                self.chars.next();
            }
            return Some(self.newline());
        }
        let glyph = match self.font.find(ch) {
            Ok(glyph) => glyph,
            Err(error) => return Some(Err(error)),
        };
        let step = Step::Glyph(glyph, self.x, self.y);
        self.x = match self
            .x
            .checked_add(glyph.width)
            .and_then(|x| x.checked_add(1))
        {
            Some(x) => x,
            None => return Some(Err(Error::CapacityOverflow)),
        };
        Some(Ok(step))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{TestRng, Vertex};

    // Strictly ascending by scalar value, as `BitmapFont::new` requires.
    static GLYPHS: [Glyph<'static>; 6] = [
        Glyph::new(' ', 2, &[0, 0, 0]),
        Glyph::new('?', 3, &[0b111, 0b001, 0b010]),
        Glyph::new('a', 3, &[0b010, 0b101, 0b111]),
        Glyph::new('b', 3, &[0b110, 0b101, 0b110]),
        Glyph::new('e', 3, &[0b111, 0b110, 0b111]),
        Glyph::new('Á', 3, &[0b101, 0b010, 0b111]),
    ];

    fn font() -> BitmapFont<'static> {
        BitmapFont::new(&GLYPHS, Some('?')).unwrap()
    }

    fn strict() -> BitmapFont<'static> {
        BitmapFont::new(&GLYPHS, None).unwrap()
    }

    #[test]
    fn measure_counts_gaps_lines_and_empty_text() {
        let font = font();
        assert_eq!(font.height(), 3);
        assert_eq!(
            font.measure("ab", 2.).unwrap(),
            Size {
                width: 14.,
                height: 6.
            }
        );
        assert_eq!(
            font.measure("a b", 1.).unwrap(),
            Size {
                width: 10.,
                height: 3.
            }
        );
        assert_eq!(
            font.measure("ab\nba", 1.).unwrap(),
            Size {
                width: 7.,
                height: 7.
            }
        );
        assert_eq!(
            font.measure("ab\r\nba", 1.).unwrap(),
            Size {
                width: 7.,
                height: 7.
            }
        );
        assert_eq!(
            font.measure("ab\n", 1.).unwrap(),
            Size {
                width: 7.,
                height: 7.
            }
        );
        assert_eq!(
            font.measure("", 3.).unwrap(),
            Size {
                width: 0.,
                height: 9.
            }
        );
        assert_eq!(
            font.measure("b\naaa", 1.).unwrap(),
            Size {
                width: 11.,
                height: 7.
            }
        );
    }

    #[test]
    fn draw_writes_runs_in_reading_order() {
        let mut batch = Batch::default();
        let size = font()
            .draw(&mut batch, "a\nb", 10., 20., 2., [255; 4])
            .unwrap();
        assert_eq!(
            size,
            Size {
                width: 6.,
                height: 14.
            }
        );
        // Four runs per glyph, two triangles and three vertices each.
        assert_eq!(batch.vertices().len(), 48);
        assert_eq!(batch.vertices()[0].position, [12., 20., 0.]);
        assert_eq!(batch.vertices()[6].position, [10., 22., 0.]);
        assert_eq!(batch.vertices()[24].position, [10., 28., 0.]);
        assert!(
            batch
                .vertices()
                .iter()
                .all(|v| v.color == [255; 4] && v.position[2] == 0.)
        );
    }

    #[test]
    fn unicode_scalars_are_never_split() {
        let font = font();
        // One scalar each, even when the encoding takes more than one byte.
        assert_eq!(font.measure("ÁÁ", 1.).unwrap().width, 7.);
        // A four byte scalar with no glyph draws the fallback once.
        assert_eq!(font.measure("\u{1f642}", 1.).unwrap().width, 3.);
        let mut emoji = Batch::default();
        let mut question = Batch::default();
        font.draw(&mut emoji, "\u{1f642}", 0., 0., 1., [1; 4])
            .unwrap();
        font.draw(&mut question, "?", 0., 0., 1., [1; 4]).unwrap();
        assert_eq!(emoji.vertices(), question.vertices());
        // A combining accent is its own scalar and uses the fallback.
        assert_eq!(font.measure("e\u{301}", 1.).unwrap().width, 7.);
        let mut combined = Batch::default();
        font.draw(&mut combined, "e\u{301}", 0., 0., 1., [1; 4])
            .unwrap();
        // Three runs in `e` and three in the fallback, six vertices each.
        assert_eq!(combined.vertices().len(), 36);
    }

    #[test]
    fn missing_glyphs_follow_the_fallback_policy() {
        assert_eq!(strict().measure("a\u{1f642}", 1.), Err(Error::InvalidText));
        assert_eq!(font().measure("a\u{1f642}", 1.).unwrap().width, 7.);
        // A lone carriage return is an ordinary character.
        assert_eq!(strict().measure("a\rb", 1.), Err(Error::InvalidText));
        assert_eq!(font().measure("a\rb", 1.).unwrap().width, 11.);
    }

    #[test]
    fn malformed_fonts_are_rejected() {
        let glyph = |ch, width, rows: &'static [u32]| Glyph::new(ch, width, rows);
        let cases: [&[Glyph<'static>]; 9] = [
            &[],
            &[glyph('a', 0, &[0])],
            &[glyph('a', 33, &[0])],
            &[glyph('a', 3, &[])],
            &[glyph('a', 3, &[0, 0]), glyph('b', 3, &[0])],
            &[glyph('a', 2, &[0b100])],
            &[glyph('a', 3, &[0]), glyph('a', 3, &[0])],
            &[glyph('b', 3, &[0]), glyph('a', 3, &[0])],
            &[glyph('\n', 3, &[0])],
        ];
        for glyphs in cases {
            assert_eq!(BitmapFont::new(glyphs, None), Err(Error::InvalidText));
        }
        assert_eq!(BitmapFont::new(&GLYPHS, Some('x')), Err(Error::InvalidText));
        assert_eq!(
            BitmapFont::new(&GLYPHS, Some('\n')),
            Err(Error::InvalidText)
        );
        assert_eq!(
            BitmapFont::new(&GLYPHS, Some('\r')),
            Err(Error::InvalidText)
        );
    }

    #[test]
    fn failures_leave_the_batch_and_its_retention_intact() {
        let mut scene = crate::Scene::default();
        scene.overlay.rect(1., 2., 3., 4., [9; 4]).unwrap();
        scene.overlay.retain();
        let before: Vec<Vertex> = scene.overlay.vertices().to_vec();
        let overlay = &mut scene.overlay;
        assert_eq!(
            strict().draw(overlay, "ab\u{1f642}", 0., 0., 1., [1; 4]),
            Err(Error::InvalidText)
        );
        for scale in [0., -1., f32::NAN, f32::INFINITY] {
            assert_eq!(
                font().draw(overlay, "ab", 0., 0., scale, [1; 4]),
                Err(Error::InvalidText)
            );
        }
        assert_eq!(
            font().draw(overlay, "ab", f32::NAN, 0., 1., [1; 4]),
            Err(Error::InvalidText)
        );
        assert_eq!(
            font().draw(overlay, "ab", 0., f32::INFINITY, 1., [1; 4]),
            Err(Error::InvalidText)
        );
        assert_eq!(
            font().draw(overlay, "ab", 0., 0., f32::MAX, [1; 4]),
            Err(Error::CapacityOverflow)
        );
        assert_eq!(overlay.vertices(), before.as_slice());
        scene.reset();
        assert_eq!(scene.overlay.vertices(), before.as_slice());
    }

    #[test]
    fn draw_rejects_an_origin_whose_far_edge_overflows() {
        let mut batch = Batch::default();
        batch.rect(0., 0., 1., 1., [9; 4]).unwrap();
        let before: Vec<Vertex> = batch.vertices().to_vec();
        // At this scale the measured size stays finite (7 cells at 2e37).
        // The far edge past the origin does not.
        assert_eq!(
            font().draw(&mut batch, "ab", f32::MAX, 0., 2e37, [1; 4]),
            Err(Error::CapacityOverflow)
        );
        assert_eq!(
            font().draw(&mut batch, "ab", 0., f32::MAX, 2e37, [1; 4]),
            Err(Error::CapacityOverflow)
        );
        assert_eq!(
            font().draw(&mut batch, "ab", f32::MAX / 2., f32::MAX, 2e37, [1; 4]),
            Err(Error::CapacityOverflow)
        );
        assert_eq!(batch.vertices(), before.as_slice());
        assert!(
            batch
                .vertices()
                .iter()
                .all(|v| v.position.iter().all(|n| n.is_finite()))
        );
    }

    #[test]
    fn runs_cover_the_same_cells_at_fractional_scale_with_alpha() {
        static WIDE: [Glyph<'static>; 1] =
            [Glyph::new('W', 32, &[u32::MAX, 0x8000_0001, 0xf000_000f])];
        let font = BitmapFont::new(&WIDE, None).unwrap();
        let mut batch = Batch::default();
        let color = [10, 20, 30, 128];
        font.draw(&mut batch, "W", 1., 2., 0.5, color).unwrap();
        // Five runs in total, two triangles and three vertices each.
        assert_eq!(batch.vertices().len(), 30);
        assert!(batch.vertices().iter().all(|v| v.color == color));
        let covered = |batch: &Batch| {
            let mut cells = Vec::new();
            for quad in batch.vertices().as_chunks::<6>().0 {
                let min_x = quad
                    .iter()
                    .map(|v| v.position[0])
                    .fold(f32::INFINITY, f32::min);
                let max_x = quad
                    .iter()
                    .map(|v| v.position[0])
                    .fold(f32::NEG_INFINITY, f32::max);
                let min_y = quad
                    .iter()
                    .map(|v| v.position[1])
                    .fold(f32::INFINITY, f32::min);
                let max_y = quad
                    .iter()
                    .map(|v| v.position[1])
                    .fold(f32::NEG_INFINITY, f32::max);
                let row = ((min_y - 2.) / 0.5) as u32;
                assert_eq!(max_y - min_y, 0.5);
                for col in ((min_x - 1.) / 0.5) as u32..((max_x - 1.) / 0.5) as u32 {
                    cells.push((col, row));
                }
            }
            cells.sort_unstable();
            cells
        };
        let mut expected = Vec::new();
        for (row, bits) in WIDE[0].rows.iter().enumerate() {
            for col in 0..32 {
                if bits >> (31 - col) & 1 == 1 {
                    expected.push((col, row as u32));
                }
            }
        }
        expected.sort_unstable();
        assert_eq!(covered(&batch), expected);
        // The full width row is one rectangle 32 fractional cells wide.
        let first = &batch.vertices()[..6];
        let width = first
            .iter()
            .map(|v| v.position[0])
            .fold(f32::NEG_INFINITY, f32::max)
            - first
                .iter()
                .map(|v| v.position[0])
                .fold(f32::INFINITY, f32::min);
        assert_eq!(width, 16.);
    }

    #[test]
    fn random_text_draws_match_measure_and_fail_without_touching() {
        let alphabet = [
            'a',
            'b',
            'e',
            ' ',
            '?',
            '\n',
            '\r',
            'é',
            '\u{1f642}',
            'Á',
            'x',
        ];
        let scales = [
            0.5,
            1.,
            2.,
            0.1,
            1e20,
            0.,
            -1.,
            f32::NAN,
            f32::INFINITY,
            f32::MAX,
        ];
        let mut rng = TestRng::new(0x7e57);
        let f = font();
        for _ in 0..300 {
            let len = (rng.next() % 9) as usize;
            let text: String = (0..len).map(|_| *rng.pick(&alphabet)).collect();
            let scale = *rng.pick(&scales);
            let measured = f.measure(&text, scale);
            let mut batch = Batch::default();
            batch.rect(0., 0., 1., 1., [9; 4]).unwrap();
            let before = batch.vertices().to_vec();
            let drawn = f.draw(&mut batch, &text, 3., 4., scale, [5; 4]);
            match (measured, drawn) {
                (Err(measure_error), Err(draw_error)) => {
                    assert_eq!(
                        batch.vertices(),
                        before.as_slice(),
                        "text {text:?} scale {scale}"
                    );
                    // Measure rejects before draw plans runs, except for a
                    // far edge overflow that only draw can see.
                    assert!(
                        matches!(
                            (measure_error, draw_error),
                            (Error::InvalidText, Error::InvalidText) | (Error::CapacityOverflow, _)
                        ),
                        "text {text:?} scale {scale}: {measure_error:?} vs {draw_error:?}"
                    );
                }
                (Ok(size), Ok(drawn_size)) => {
                    assert_eq!(size, drawn_size);
                    let new = &batch.vertices()[before.len()..];
                    assert_eq!(new.len() % 6, 0);
                    for v in new {
                        assert_eq!(v.color, [5; 4]);
                        assert!(v.position.iter().all(|n| n.is_finite()), "{text:?} {v:?}");
                        // Separate roundings can pass the far edge by a few ulps.
                        let slack_x = (3. + size.width).abs() * 1e-6 + 1e-4;
                        let slack_y = (4. + size.height).abs() * 1e-6 + 1e-4;
                        assert!(
                            v.position[0] >= 3. && v.position[0] <= 3. + size.width + slack_x,
                            "{text:?} scale {scale} size {size:?} vertex {v:?} x"
                        );
                        assert!(
                            v.position[1] >= 4. && v.position[1] <= 4. + size.height + slack_y,
                            "{text:?} scale {scale} size {size:?} vertex {v:?} y"
                        );
                    }
                }
                (measured, drawn) => {
                    panic!(
                        "measure and draw disagree on {text:?} scale {scale}: {measured:?} vs {drawn:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn steady_drawing_reuses_the_reserved_storage() {
        let font = font();
        let mut batch = Batch::default();
        batch.reserve_triangles(256).unwrap();
        font.draw(&mut batch, "ab\nÁ", 0., 0., 2., [3; 4]).unwrap();
        let storage = batch.vertices().as_ptr();
        let drawn: Vec<Vertex> = batch.vertices().to_vec();
        for _ in 0..32 {
            batch.clear();
            font.draw(&mut batch, "ab\nÁ", 0., 0., 2., [3; 4]).unwrap();
            assert_eq!(batch.vertices().as_ptr(), storage);
            assert_eq!(batch.vertices(), drawn.as_slice());
        }
    }
}
