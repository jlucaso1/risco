#![deny(missing_docs)]

//! The font provider boundary.
//!
//! A provider owns everything that needs font data: parsing, metrics,
//! shaping and glyph rasterization into a coverage atlas. Risco owns
//! the batches, transforms, clipping and the reserve/rollback rules
//! around a draw. The boundary is crossed once per shaped run, never
//! per pixel and never per glyph from Risco's side, so a consumer can
//! plug a shaping and rasterizing stack of its own (for example
//! skrifa for metrics and outlines with HarfRust for shaping) without
//! Risco depending on it, and the per-pixel paths never see a trait
//! call.
//!
//! The built-in scalable fonts are the default providers. With the
//! `vector-font` feature, [`VectorFont`](crate::VectorFont) and
//! [`DynamicFont`](crate::DynamicFont) implement [`FontProvider`]
//! over FreeType. Without that feature nothing here pulls FreeType,
//! a window or a texture in: the trait and its data types stand
//! alone, and drawing shaped glyphs additionally needs `textures`.
//! The bitmap font stays a separate, simpler path with no atlas.
//!
//! Atlas upload stays the caller's step, as it is for the built-in
//! fonts. Read [`FontProvider::atlas`] after shaping; when its
//! revision moved, upload the coverage page again. With the
//! `font-atlas` feature, `create_provider_texture` and
//! `update_provider_texture` on the renderer and on the CPU
//! targets upload the page as one coverage byte per texel,
//! sampled as white with coverage in alpha, matching
//! `create_font_texture` for any provider instead of only the
//! built-in fonts. Without that feature, expanding the page to
//! white RGBA with coverage in alpha and handing it to `Image`
//! plus `create_texture` works on every target at four bytes per
//! texel.

#[cfg(any(feature = "textures", test))]
use crate::Error;
use crate::{DrawResult, Point, Rect, Size};
use alloc::vec::Vec;
use core::ops::Range;

/// Opaque glyph identity inside one provider. The value is only
/// meaningful to the provider that minted it, for example as a face
/// and glyph index packed together. It stays valid while the glyph
/// stays in the provider's atlas; a provider that evicts glyphs may
/// answer [`FontProvider::glyph_metrics`] with `None` for an evicted id.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GlyphId(pub u64);

/// Line metrics of one provider at its current size, in pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FontMetrics {
    /// Distance from a line top to its baseline.
    pub ascent: f32,
    /// Distance from the baseline to the descender line. Positive.
    pub descent: f32,
    /// Baseline to baseline distance. One line measures this high.
    pub line_height: f32,
}

/// Metrics of one rasterized glyph, in pixels at the provider size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlyphMetrics {
    /// Pen advance of the glyph on its own, before kerning or
    /// shaping adjustments.
    pub advance: f32,
    /// Distance from the pen to the left bitmap edge.
    pub bearing_x: f32,
    /// Distance from the baseline up to the top bitmap edge.
    pub bearing_top: f32,
    /// Bitmap width and height. Zero for a glyph with no pixels,
    /// such as a space.
    pub bitmap_size: Size,
    /// `[u0, v0, u1, v1]` selecting the glyph in the atlas page,
    /// in the convention of `TexturedVertex::uv` when the
    /// `textures` feature is on. All zero when there is no bitmap.
    pub uv: [f32; 4],
}

/// One shaped glyph, ready to draw. Glyphs arrive in visual order.
#[derive(Clone, Debug, PartialEq)]
pub struct ProviderGlyph {
    /// Provider-local identity of the glyph that draws.
    pub id: GlyphId,
    /// Byte range of the source cluster this glyph draws, for
    /// cursor and selection mapping. A ligature covers every
    /// character it replaced.
    pub cluster: Range<usize>,
    /// Destination rectangle in the coordinates passed to
    /// [`FontProvider::shape_run`], including any atlas margin the
    /// provider keeps around the bitmap. A zero width or height
    /// means the glyph has no bitmap, like a space or a combining
    /// mark the provider folded into its base, and drawing skips
    /// it while the pen advance already happened inside shaping.
    pub dst: Rect,
    /// `[u0, v0, u1, v1]` selecting this glyph in the atlas page.
    /// All zero when `dst` has no area.
    pub uv: [f32; 4],
}

/// A borrowed view of a provider's coverage atlas page. One byte
/// per texel holds glyph coverage, first row at the top, sampled
/// as white with coverage in alpha.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FontAtlas<'a> {
    /// Page width in texels.
    pub width: u32,
    /// Page height in texels.
    pub height: u32,
    /// Coverage bytes in row order, top row first. The length is
    /// `width * height`, one byte per texel.
    pub pixels: &'a [u8],
    /// Page revision. It changes whenever shaping rasterized or
    /// evicted a glyph, so a caller uploads the page again only
    /// when the revision it last uploaded differs. A provider with
    /// a fixed atlas keeps one revision for its whole life.
    pub revision: u64,
}

#[cfg(feature = "font-atlas")]
impl FontAtlas<'_> {
    /// Reject a page no upload can take honestly: a zero side or a
    /// byte count that is not exactly one coverage byte per texel.
    /// The provider is trusted with shaping, not with geometry, so
    /// this runs before any slot is created or touched.
    pub(crate) fn validate(&self) -> DrawResult {
        let texels = u64::from(self.width)
            .checked_mul(u64::from(self.height))
            .ok_or(Error::InvalidFont)?;
        if self.width == 0 || self.height == 0 || texels != self.pixels.len() as u64 {
            return Err(Error::InvalidFont);
        }
        Ok(())
    }
}

/// A font engine Risco draws shaped runs from. See the module
/// notes for where the boundary sits.
///
/// Implementations shape a whole run per call. Risco never calls a
/// provider per glyph or per pixel, and a provider never sees a
/// batch, a transform or a clip. Calls run on the drawing thread;
/// the trait carries no `Send` or `Sync` bound, matching the
/// built-in fonts, whose faces stay on their creating thread. The
/// trait is object safe, so a registry of providers can hold
/// `Box<dyn FontProvider>` and still draw through
/// `TextureCanvas::draw_provider_text` with the `textures` feature.
pub trait FontProvider {
    /// Line metrics at the provider's current size.
    fn metrics(&self) -> FontMetrics;

    /// Metrics of one glyph by id, or `None` when the provider
    /// does not hold that glyph, for example after eviction. This
    /// is a lookup for callers that cache or inspect glyphs; the
    /// draw path does not call it. A provider may rasterize the
    /// glyph to answer, moving the atlas revision exactly as
    /// shaping would, so read [`FontProvider::atlas`] again
    /// after a lookup that must stay uploaded.
    fn glyph_metrics(&mut self, id: GlyphId) -> Option<GlyphMetrics>;

    /// Shape `text` with its first line top at `origin`, in visual
    /// order, replacing the contents of `out`, and return the
    /// measured size. Lines split on `'\n'` and `"\r\n"` counts as
    /// one ending; the height is one line height per line, and
    /// empty text measures zero wide and one line high. Shaping
    /// may rasterize glyphs into the atlas, which moves the atlas
    /// revision. On error `out` is empty. Reusing one `out` buffer
    /// across calls keeps steady shaping allocation free after
    /// warmup, as far as the provider's own caches allow.
    fn shape_run(
        &mut self,
        text: &str,
        origin: Point,
        out: &mut Vec<ProviderGlyph>,
    ) -> DrawResult<Size>;

    /// The coverage atlas page the shaped glyphs sample, or `None`
    /// for a provider that draws without one. The page stays valid
    /// until the next shaping call.
    fn atlas(&self) -> Option<FontAtlas<'_>>;

    /// Measured size of `text` without drawing, shaping into the
    /// caller's scratch buffer. This shapes for real, so it can
    /// rasterize glyphs and move the atlas revision, exactly like
    /// the built-in fonts' `measure`.
    fn measure_run(&mut self, text: &str, scratch: &mut Vec<ProviderGlyph>) -> DrawResult<Size> {
        self.shape_run(text, Point { x: 0., y: 0. }, scratch)
    }
}

/// Reject a shaped run Risco cannot draw honestly, before any
/// vertex is appended. A provider is trusted with shaping, not
/// with geometry: non-finite or negative destination sizes,
/// non-finite UVs and clusters outside the text fail here instead
/// of reaching a batch.
#[cfg(feature = "textures")]
fn validate_run(text: &str, size: Size, glyphs: &[ProviderGlyph]) -> DrawResult {
    if !(size.width.is_finite() && size.width >= 0. && size.height.is_finite() && size.height >= 0.)
    {
        return Err(Error::InvalidFont);
    }
    for glyph in glyphs {
        let dst = glyph.dst;
        let right = dst.origin.x + dst.size.width;
        let bottom = dst.origin.y + dst.size.height;
        if !(dst.size.width >= 0.
            && dst.size.height >= 0.
            && right.is_finite()
            && bottom.is_finite()
            && dst.origin.x.is_finite()
            && dst.origin.y.is_finite()
            && glyph.uv.iter().all(|value| value.is_finite()))
        {
            return Err(Error::InvalidFont);
        }
        if glyph.cluster.start > glyph.cluster.end
            || glyph.cluster.end > text.len()
            || !text.is_char_boundary(glyph.cluster.start)
            || !text.is_char_boundary(glyph.cluster.end)
        {
            return Err(Error::InvalidFont);
        }
    }
    Ok(())
}

#[cfg(feature = "textures")]
impl crate::TextureCanvas<'_> {
    /// Shape `text` through `provider` once and draw the run from
    /// the uploaded atlas `texture` with the current transform and
    /// clip. The returned size is in local pixels. `scratch` holds
    /// the shaped glyphs and keeps its capacity for the next call.
    ///
    /// The provider is called once for the whole run. Every glyph
    /// is validated and the batch is reserved before the first
    /// quad is appended, so a provider error, a malformed glyph or
    /// a failed append leaves prior geometry intact. Glyphs with
    /// no bitmap area are skipped. Upload the provider's atlas
    /// again after this call when its revision moved; shaping here
    /// may have rasterized new glyphs into the page.
    pub fn draw_provider_text<P: FontProvider + ?Sized>(
        &mut self,
        provider: &mut P,
        texture: crate::Texture,
        text: &str,
        origin: Point,
        tint: crate::Color,
        scratch: &mut Vec<ProviderGlyph>,
    ) -> DrawResult<Size> {
        // The trait promises an empty `out` on error; enforce
        // it here so a provider that leaves garbage behind
        // cannot hand the caller a scratch that looks shaped.
        let size = match provider.shape_run(text, origin, scratch) {
            Ok(size) => size,
            Err(error) => {
                scratch.clear();
                return Err(error);
            }
        };
        validate_run(text, size, scratch)?;
        if !(origin.x + size.width).is_finite() || !(origin.y + size.height).is_finite() {
            return Err(Error::CapacityOverflow);
        }
        // Only the reserve is clip-aware, as in the built-in font
        // draws. Drawing still runs every glyph through the
        // transform and clip, so errors, geometry and rollback
        // match those paths.
        let unbounded = self.clip_is_unbounded();
        let reserve = scratch
            .iter()
            .filter(|glyph| glyph.dst.size.width > 0. && glyph.dst.size.height > 0.)
            .filter(|glyph| unbounded || self.glyph_visible(glyph.dst))
            .count();
        self.batch.reserve_glyphs(reserve)?;
        let start = self.batch.vertices().len() / 3;
        let mut drawn = Ok(());
        for glyph in scratch.iter() {
            if glyph.dst.size.width == 0. || glyph.dst.size.height == 0. {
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A consumer-side provider written against the trait only, the
    /// way a skrifa/HarfRust plug-in would be: it owns metrics,
    /// shaping (a ligature, one kern pair, a combining mark folded
    /// into its base, a fallback) and rasterization into its own
    /// coverage page. Risco sees one call per run.
    struct FakeFont {
        page: Vec<u8>,
        cells: Vec<(GlyphId, usize)>,
        revision: u64,
        shape_calls: usize,
    }

    const PAGE: u32 = 64;
    const CELL: u32 = 8;
    const ADVANCE: f32 = 8.;
    // Bitmap rows per glyph id, six cells wide inside the 8px cell.
    fn pattern(id: GlyphId) -> [u8; 8] {
        match id.0 {
            // 'A'
            65 => [
                0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001, 0,
            ],
            // 'V'
            86 => [
                0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100, 0,
            ],
            // 'f' + 'i' ligature, minted as one id.
            0x6669 => [
                0b00111, 0b00100, 0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0,
            ],
            // '?' fallback and everything else.
            _ => [0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0, 0b00100, 0],
        }
    }

    impl FakeFont {
        fn new() -> Self {
            Self {
                page: alloc::vec![0; (PAGE * PAGE) as usize],
                cells: Vec::new(),
                revision: 0,
                shape_calls: 0,
            }
        }

        fn cell(&mut self, id: GlyphId) -> usize {
            if let Some(&(_, cell)) = self.cells.iter().find(|(known, _)| *known == id) {
                return cell;
            }
            let cell = self.cells.len();
            self.cells.push((id, cell));
            let (cx, cy) = ((cell as u32 % 8) * CELL, (cell as u32 / 8) * CELL);
            for (row, bits) in pattern(id).iter().enumerate() {
                for col in 0..5u32 {
                    if bits >> (4 - col) & 1 == 1 {
                        let x = cx + 1 + col;
                        let y = cy + row as u32;
                        self.page[(y * PAGE + x) as usize] = 255;
                    }
                }
            }
            self.revision += 1;
            cell
        }

        fn uv(&self, id: GlyphId) -> [f32; 4] {
            let cell = self
                .cells
                .iter()
                .find(|(known, _)| *known == id)
                .map(|&(_, cell)| cell)
                .unwrap_or(0);
            let (cx, cy) = ((cell as u32 % 8) * CELL, (cell as u32 / 8) * CELL);
            [
                (cx + 1) as f32 / PAGE as f32,
                cy as f32 / PAGE as f32,
                (cx + 6) as f32 / PAGE as f32,
                (cy + CELL) as f32 / PAGE as f32,
            ]
        }
    }

    impl FontProvider for FakeFont {
        fn metrics(&self) -> FontMetrics {
            FontMetrics {
                ascent: 8.,
                descent: 2.,
                line_height: 12.,
            }
        }

        fn glyph_metrics(&mut self, id: GlyphId) -> Option<GlyphMetrics> {
            self.cells
                .iter()
                .any(|(known, _)| *known == id)
                .then(|| GlyphMetrics {
                    advance: ADVANCE,
                    bearing_x: 1.,
                    bearing_top: 8.,
                    bitmap_size: Size {
                        width: 5.,
                        height: 8.,
                    },
                    uv: self.uv(id),
                })
        }

        fn shape_run(
            &mut self,
            text: &str,
            origin: Point,
            out: &mut Vec<ProviderGlyph>,
        ) -> DrawResult<Size> {
            self.shape_calls += 1;
            out.clear();
            if !text.is_empty() && !(origin.x.is_finite() && origin.y.is_finite()) {
                return Err(Error::InvalidGeometry);
            }
            let (mut pen, mut line, mut widest, mut previous) = (0f32, 0f32, 0f32, None::<GlyphId>);
            let mut chars = text.char_indices().peekable();
            while let Some((start, ch)) = chars.next() {
                if ch == '\n' || (ch == '\r' && chars.peek().is_some_and(|&(_, c)| c == '\n')) {
                    if ch == '\r' {
                        chars.next();
                    }
                    widest = widest.max(pen);
                    pen = 0.;
                    line += self.metrics().line_height;
                    previous = None;
                    continue;
                }
                // The ligature replaces two characters with one glyph.
                let (id, end) = if ch == 'f' && chars.peek().is_some_and(|&(_, c)| c == 'i') {
                    let (i_start, _) = chars.next().unwrap();
                    (GlyphId(0x6669), i_start + 1)
                } else if ch == '\u{301}' {
                    // A combining mark folds into its base: no glyph,
                    // no advance, cluster covers the mark alone here
                    // so the test can see it was consumed.
                    out.push(ProviderGlyph {
                        id: GlyphId(0),
                        cluster: start..start + ch.len_utf8(),
                        dst: Rect::new(origin.x + pen, origin.y + line, 0., 0.),
                        uv: [0.; 4],
                    });
                    continue;
                } else if ch == ' ' {
                    pen += ADVANCE;
                    previous = None;
                    continue;
                } else if matches!(ch, 'A' | 'V') {
                    (GlyphId(ch as u64), start + ch.len_utf8())
                } else {
                    (GlyphId('?' as u64), start + ch.len_utf8())
                };
                // One kern pair, applied inside shaping.
                if previous == Some(GlyphId('A' as u64)) && id == GlyphId('V' as u64) {
                    pen -= 2.;
                }
                self.cell(id);
                out.push(ProviderGlyph {
                    id,
                    cluster: start..end,
                    dst: Rect::new(origin.x + pen + 1., origin.y + line, 5., 8.),
                    uv: self.uv(id),
                });
                pen += ADVANCE;
                previous = Some(id);
            }
            let size = Size {
                width: widest.max(pen),
                height: line + self.metrics().line_height,
            };
            Ok(size)
        }

        fn atlas(&self) -> Option<FontAtlas<'_>> {
            Some(FontAtlas {
                width: PAGE,
                height: PAGE,
                pixels: &self.page,
                revision: self.revision,
            })
        }
    }

    #[test]
    fn fake_provider_shapes_a_run_in_one_call() {
        let mut font = FakeFont::new();
        let mut out = Vec::new();
        // Ligature, kern pair, combining mark, fallback, second line.
        let size = font
            .shape_run(
                "fi AVe\u{301}\u{1f642}\nA",
                Point { x: 10., y: 20. },
                &mut out,
            )
            .unwrap();
        assert_eq!(font.shape_calls, 1, "one call for the whole run");
        // Line one: fi(8) space(8) A(8) kerned V(6) fallback e(8)
        // mark(0) fallback emoji(8) = 46 wide; two lines at 12.
        assert_eq!(
            size,
            Size {
                width: 46.,
                height: 24.
            }
        );
        let ids: Vec<u64> = out.iter().map(|glyph| glyph.id.0).collect();
        assert_eq!(ids, [0x6669, 65, 86, 63, 0, 63, 65]);
        assert_eq!(out[0].cluster, 0..2, "ligature covers both chars");
        assert_eq!(out[2].dst.origin.x, 10. + 16. + 8. - 2. + 1., "kerned V");
        assert_eq!(out[4].dst.size.width, 0., "mark has no bitmap");
        assert_eq!(out[6].dst.origin.y, 20. + 12., "second line");
        // Metrics and glyph lookup answer from the same provider.
        assert_eq!(font.metrics().line_height, 12.);
        let a = font.glyph_metrics(GlyphId(65)).expect("A rasterized");
        assert_eq!(a.advance, ADVANCE);
        assert!(a.uv[2] > a.uv[0]);
        assert_eq!(font.glyph_metrics(GlyphId(0x10ffff)), None);
        // The atlas revision moved once per rasterized glyph:
        // ligature, A, V and the shared fallback.
        let atlas = font.atlas().expect("page");
        assert_eq!(atlas.revision, 4);
        assert_eq!(atlas.pixels.len(), (PAGE * PAGE) as usize);
        assert!(atlas.pixels.contains(&255));
        // Measuring shapes through the same single call.
        let measured = font.measure_run("AV", &mut out).unwrap();
        assert_eq!(measured.width, 14., "kerned pair");
        assert_eq!(font.atlas().unwrap().revision, 4, "no new glyphs");
        // Bad origin fails and empties the output.
        assert_eq!(
            font.shape_run("A", Point { x: f32::NAN, y: 0. }, &mut out),
            Err(Error::InvalidGeometry)
        );
        assert!(out.is_empty());
    }

    #[cfg(feature = "textures")]
    #[test]
    fn fake_provider_draws_text_into_a_batch() {
        use crate::{Texture, TexturedBatch};
        let mut font = FakeFont::new();
        let mut batch = TexturedBatch::default();
        let mut scratch = Vec::new();
        let texture = Texture::new(1, 0, 0);
        let size = batch
            .canvas()
            .draw_provider_text(
                &mut font,
                texture,
                "fi AV",
                Point { x: 4., y: 6. },
                [255; 4],
                &mut scratch,
            )
            .unwrap();
        assert_eq!(font.shape_calls, 1);
        assert_eq!(
            size,
            Size {
                width: 30.,
                height: 12.
            }
        );
        // Three visible glyphs, two triangles each; the space and
        // the pen-only steps append nothing.
        assert_eq!(batch.vertices().len(), 18);
        assert_eq!(batch.vertices()[0].position, [5., 6., 0.]);
        // A dyn provider draws through the same path.
        let mut boxed: alloc::boxed::Box<dyn FontProvider> =
            alloc::boxed::Box::new(FakeFont::new());
        batch.clear();
        batch
            .canvas()
            .draw_provider_text(
                &mut *boxed,
                texture,
                "A",
                Point { x: 0., y: 0. },
                [9; 4],
                &mut scratch,
            )
            .unwrap();
        assert_eq!(batch.vertices().len(), 6);
        assert!(batch.vertices().iter().all(|v| v.color == [9; 4]));
    }

    #[cfg(feature = "textures")]
    #[test]
    fn malformed_provider_output_leaves_the_batch_intact() {
        use crate::{Texture, TexturedBatch};
        struct Broken(ProviderGlyph);
        impl FontProvider for Broken {
            fn metrics(&self) -> FontMetrics {
                FontMetrics {
                    ascent: 8.,
                    descent: 2.,
                    line_height: 12.,
                }
            }
            fn glyph_metrics(&mut self, _id: GlyphId) -> Option<GlyphMetrics> {
                None
            }
            fn shape_run(
                &mut self,
                _text: &str,
                _origin: Point,
                out: &mut Vec<ProviderGlyph>,
            ) -> DrawResult<Size> {
                out.clear();
                out.push(self.0.clone());
                Ok(Size {
                    width: 8.,
                    height: 12.,
                })
            }
            fn atlas(&self) -> Option<FontAtlas<'_>> {
                None
            }
        }
        let good = ProviderGlyph {
            id: GlyphId(65),
            cluster: 0..1,
            dst: Rect::new(0., 0., 5., 8.),
            uv: [0., 0., 0.1, 0.1],
        };
        let cases = [
            ProviderGlyph {
                dst: Rect::new(f32::NAN, 0., 5., 8.),
                ..good.clone()
            },
            ProviderGlyph {
                dst: Rect::new(0., 0., -5., 8.),
                ..good.clone()
            },
            ProviderGlyph {
                uv: [0., 0., f32::INFINITY, 0.1],
                ..good.clone()
            },
            ProviderGlyph {
                cluster: 0..99,
                ..good.clone()
            },
            ProviderGlyph {
                cluster: core::ops::Range { start: 1, end: 0 },
                ..good.clone()
            },
        ];
        for glyph in cases {
            let mut batch = TexturedBatch::default();
            batch
                .draw_image_region(
                    Texture::new(1, 0, 0),
                    Rect::new(0., 0., 2., 2.),
                    [0.; 4],
                    [7; 4],
                )
                .unwrap();
            let before: Vec<_> = batch.vertices().to_vec();
            let mut scratch = Vec::new();
            assert_eq!(
                batch.canvas().draw_provider_text(
                    &mut Broken(glyph),
                    Texture::new(1, 0, 0),
                    "A",
                    Point { x: 0., y: 0. },
                    [255; 4],
                    &mut scratch,
                ),
                Err(Error::InvalidFont)
            );
            assert_eq!(batch.vertices(), before.as_slice());
        }
        // A provider that errors after filling `out` breaks
        // the trait promise of an empty output on error; the
        // draw enforces it so the scratch never looks shaped.
        struct Failing;
        impl FontProvider for Failing {
            fn metrics(&self) -> FontMetrics {
                FontMetrics {
                    ascent: 8.,
                    descent: 2.,
                    line_height: 12.,
                }
            }
            fn glyph_metrics(&mut self, _id: GlyphId) -> Option<GlyphMetrics> {
                None
            }
            fn shape_run(
                &mut self,
                _text: &str,
                _origin: Point,
                out: &mut Vec<ProviderGlyph>,
            ) -> DrawResult<Size> {
                out.push(ProviderGlyph {
                    id: GlyphId(65),
                    cluster: 0..1,
                    dst: Rect::new(0., 0., 5., 8.),
                    uv: [0.; 4],
                });
                Err(Error::InvalidFont)
            }
            fn atlas(&self) -> Option<FontAtlas<'_>> {
                None
            }
        }
        let mut batch = TexturedBatch::default();
        let mut scratch = Vec::new();
        assert_eq!(
            batch.canvas().draw_provider_text(
                &mut Failing,
                Texture::new(1, 0, 0),
                "A",
                Point { x: 0., y: 0. },
                [255; 4],
                &mut scratch,
            ),
            Err(Error::InvalidFont)
        );
        assert!(scratch.is_empty());
        assert!(batch.vertices().is_empty());
    }

    #[cfg(all(feature = "soft", feature = "textures", feature = "image"))]
    #[test]
    fn fake_provider_text_renders_pixels() {
        use crate::{Composition, Image, Layer, Offscreen, TexturedBatch};
        let mut font = FakeFont::new();
        let mut scratch = Vec::new();
        // Shape first so the atlas page holds the glyphs, then
        // upload it expanded to white RGBA, the documented path.
        font.shape_run("AV", Point { x: 0., y: 0. }, &mut scratch)
            .unwrap();
        let atlas = font.atlas().unwrap();
        let mut rgba = Vec::new();
        for &coverage in atlas.pixels {
            rgba.extend_from_slice(&[255, 255, 255, coverage]);
        }
        let image = Image::new(atlas.width, atlas.height, &rgba).unwrap();
        let mut target = Offscreen::new(32, 16).unwrap();
        let texture = target.create_texture(&image).unwrap();
        let mut batch = TexturedBatch::default();
        let size = batch
            .canvas()
            .draw_provider_text(
                &mut font,
                texture,
                "AV",
                Point { x: 2., y: 2. },
                [255, 0, 0, 255],
                &mut scratch,
            )
            .unwrap();
        assert_eq!(size.width, 14.);
        target
            .draw_composition(&Composition {
                clear: [0, 0, 0, 255],
                camera: Default::default(),
                layers: [Layer::TexturedFlat(&batch)],
            })
            .unwrap();
        let pixels = target.pixels();
        let lit = pixels
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|px| px[0] > 200 && px[1] < 60)
            .count();
        assert!(lit >= 20, "glyph coverage rendered red, lit={lit}");
        // The far corner stays clear.
        let corner = &pixels[(15 * 32 + 31) * 4..(15 * 32 + 31) * 4 + 4];
        assert_eq!(corner, [0, 0, 0, 255]);
    }

    /// The generic single-channel upload, exercised the way a
    /// consumer font engine uses it: shape, upload the page at one
    /// byte per texel, draw, shape a new glyph, replace the page
    /// whole. The same scene through the white RGBA expansion must
    /// land byte for byte, so the R8 slot is the expansion minus
    /// the three constant channels.
    #[cfg(all(feature = "font-atlas", feature = "soft"))]
    #[test]
    fn fake_provider_atlas_uploads_single_channel() {
        use crate::{Composition, Image, Layer, Offscreen, SurfaceMut, TexturedBatch};
        fn render(
            target: &mut Offscreen,
            font: &mut FakeFont,
            texture: crate::Texture,
            text: &str,
            scratch: &mut Vec<ProviderGlyph>,
        ) -> Vec<u8> {
            let mut batch = TexturedBatch::default();
            batch
                .canvas()
                .draw_provider_text(
                    font,
                    texture,
                    text,
                    Point { x: 2., y: 2. },
                    [255, 0, 0, 255],
                    scratch,
                )
                .unwrap();
            target
                .draw_composition(&Composition {
                    clear: [0, 0, 0, 255],
                    camera: Default::default(),
                    layers: [Layer::TexturedFlat(&batch)],
                })
                .unwrap();
            target.pixels().to_vec()
        }
        fn lit(pixels: &[u8]) -> usize {
            pixels
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|px| px[0] > 200 && px[1] < 60)
                .count()
        }

        let mut font = FakeFont::new();
        let mut scratch = Vec::new();
        font.shape_run("A", Point { x: 0., y: 0. }, &mut scratch)
            .unwrap();
        let uploaded = font.atlas().unwrap().revision;
        let mut target = Offscreen::new(32, 16).unwrap();
        let texture = target
            .create_provider_texture(font.atlas().unwrap())
            .unwrap();
        let single = render(&mut target, &mut font, texture, "A", &mut scratch);
        assert!(lit(&single) >= 10, "A rendered from the R8 page");

        // The expansion path renders the identical bytes.
        let atlas = font.atlas().unwrap();
        let mut rgba = Vec::new();
        for &coverage in atlas.pixels {
            rgba.extend_from_slice(&[255, 255, 255, coverage]);
        }
        let image = Image::new(atlas.width, atlas.height, &rgba).unwrap();
        let mut expanded = Offscreen::new(32, 16).unwrap();
        let image_texture = expanded.create_texture(&image).unwrap();
        let reference = render(&mut expanded, &mut font, image_texture, "A", &mut scratch);
        assert_eq!(single, reference, "R8 page matches the RGBA expansion");

        // Shaping a new glyph moves the revision; replacing the
        // page whole makes the new glyph drawable from the slot.
        font.shape_run("V", Point { x: 0., y: 0. }, &mut scratch)
            .unwrap();
        assert_ne!(font.atlas().unwrap().revision, uploaded);
        target
            .update_provider_texture(texture, font.atlas().unwrap())
            .unwrap();
        let both = render(&mut target, &mut font, texture, "AV", &mut scratch);
        assert!(lit(&both) > lit(&single), "V joined A after the update");

        // Malformed pages create nothing and touch nothing.
        let page = font.atlas().unwrap().pixels.to_vec();
        let good = FontAtlas {
            pixels: &page,
            ..font.atlas().unwrap()
        };
        for bad in [
            FontAtlas { width: 0, ..good },
            FontAtlas { height: 0, ..good },
            FontAtlas {
                pixels: &good.pixels[..good.pixels.len() - 1],
                ..good
            },
            FontAtlas {
                width: good.width + 1,
                ..good
            },
        ] {
            assert_eq!(target.create_provider_texture(bad), Err(Error::InvalidFont));
            assert_eq!(
                target.update_provider_texture(texture, bad),
                Err(Error::InvalidFont)
            );
        }
        let after = render(&mut target, &mut font, texture, "AV", &mut scratch);
        assert_eq!(after, both, "rejected updates keep the page");

        // Cross-kind updates fail by kind, never by copying bytes
        // into a slot of the wrong shape.
        assert_eq!(
            expanded.update_provider_texture(image_texture, good),
            Err(Error::InvalidTexture),
            "image slot takes no provider page"
        );
        assert_eq!(
            target.update_texture(texture, &image),
            Err(Error::InvalidImage),
            "provider slot takes no image update"
        );
        let small = FontAtlas {
            width: 1,
            height: 1,
            pixels: &[255],
            revision: 99,
        };
        assert_eq!(
            target.update_provider_texture(texture, small),
            Err(Error::InvalidFont),
            "page size change needs a new texture"
        );

        // The borrowed-surface wrappers reach the same slot rules.
        let mut pixels = alloc::vec![0; 32 * 16 * 4];
        let mut surface = SurfaceMut::new(&mut pixels, 32, 16, 32 * 4).unwrap();
        let surface_texture = surface.create_provider_texture(good).unwrap();
        surface
            .update_provider_texture(surface_texture, good)
            .unwrap();
        assert_eq!(
            surface.update_provider_texture(surface_texture, small),
            Err(Error::InvalidFont)
        );
    }

    #[cfg(all(
        feature = "vector-font",
        any(target_os = "linux", target_os = "windows")
    ))]
    #[test]
    fn builtin_fonts_are_the_default_providers() {
        use crate::{DynamicFont, Texture, TexturedBatch, VectorFont};
        let Some(path) = crate::vector_font::system_font() else {
            return;
        };
        let charset: Vec<char> = (32u8..127).map(char::from).collect();
        let mut fixed = VectorFont::load(&path, 32, &charset, Some('?')).unwrap();
        let mut out = Vec::new();
        let text = "AV fi\nA\u{1f642}";
        let size = fixed
            .shape_run(text, Point { x: 3., y: 4. }, &mut out)
            .unwrap();
        assert_eq!(size, fixed.measure(text).unwrap());
        let placements: Vec<_> = fixed
            .placements(text, 3., 4.)
            .collect::<DrawResult<Vec<_>>>()
            .unwrap();
        assert_eq!(out.len(), placements.len());
        for (glyph, placement) in out.iter().zip(&placements) {
            assert_eq!(glyph.dst, placement.dst);
            assert_eq!(glyph.uv, placement.uv);
            assert_eq!(glyph.id, GlyphId(u64::from(placement.glyph as u32)));
            // The cluster is the source character, fallback included.
            assert_eq!(text[glyph.cluster.clone()].chars().count(), 1, "{glyph:?}");
            assert_eq!(
                text[glyph.cluster.clone()].chars().next(),
                Some(placement.ch)
            );
        }
        assert_eq!(fixed.metrics().line_height, fixed.line_height());
        assert_eq!(fixed.metrics().descent, fixed.descent());
        let a = fixed.glyph_metrics(GlyphId(u64::from('A' as u32))).unwrap();
        assert_eq!(a.advance, fixed.glyph('A').unwrap().advance);
        assert_eq!(fixed.atlas().unwrap().revision, 0);
        assert_eq!(fixed.atlas().unwrap().pixels, fixed.coverage().pixels());

        let mut dynamic = DynamicFont::load(&path, 32, Some('?')).unwrap();
        let shaped_size = dynamic
            .shape_run("fi AV", Point { x: 1., y: 2. }, &mut out)
            .unwrap();
        assert_eq!(shaped_size, dynamic.measure("fi AV").unwrap());
        assert!(!out.is_empty());
        assert!(out.iter().all(|glyph| glyph.cluster.end <= 5));
        let revision = dynamic.atlas().unwrap().revision;
        assert!(revision > 0, "shaping rasterized into the page");
        assert_eq!(
            dynamic.atlas().unwrap().pixels.len(),
            (dynamic.atlas_width() * dynamic.atlas_height()) as usize
        );
        assert_eq!(dynamic.metrics().descent, dynamic.descent());
        assert!(dynamic.descent() > 0.);
        let first = out[0].id;
        assert!(dynamic.glyph_metrics(first).is_some());
        assert_eq!(dynamic.glyph_metrics(GlyphId(u64::MAX)), None);

        // Drawing through the boundary appends the same vertices
        // as the direct dynamic draw.
        let texture = Texture::new(1, 0, 0);
        let mut direct = TexturedBatch::default();
        dynamic
            .draw(&mut direct, texture, "fi AV", 1., 2., [255; 4])
            .unwrap();
        let mut via_provider = TexturedBatch::default();
        let mut scratch = Vec::new();
        via_provider
            .canvas()
            .draw_provider_text(
                &mut dynamic,
                texture,
                "fi AV",
                Point { x: 1., y: 2. },
                [255; 4],
                &mut scratch,
            )
            .unwrap();
        assert_eq!(via_provider.vertices(), direct.vertices());
    }
}
