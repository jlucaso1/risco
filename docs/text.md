# Fonts and text

## Draw text

The opt-in `text` feature adds `BitmapFont` and `Glyph`. Risco ships no font data. You supply a glyph table, and each run of lit cells becomes one `Batch` rectangle. The [text example](../examples/text.rs) draws accented Portuguese lines from an original 5 by 8 table.

```sh
cargo run --release --features text --example text
```

Each glyph row holds the low `width` bits of a `u32`, with the highest bit as the leftmost cell. Widths run from 1 to 32, every glyph needs the same row count, and the table must be in strictly ascending character order. `BitmapFont::new` checks the table once, rejects out-of-order characters and stray bits, and takes an optional fallback character. Measuring allocates nothing. Drawing allocates only when the batch grows.

```rust
#[cfg(feature = "text")]
fn main() -> risco::DrawResult {
    use risco::{BitmapFont, Glyph};

    const GLYPHS: [Glyph<'static>; 3] = [
        Glyph::new('?', 3, &[0b111, 0b001, 0b010]),
        Glyph::new('a', 3, &[0b010, 0b101, 0b111]),
        Glyph::new('n', 3, &[0b110, 0b101, 0b101]),
    ];
    let font = BitmapFont::new(&GLYPHS, Some('?'))?;
    assert_eq!(font.measure("banana", 2.)?.width, 46.);
    let mut batch = risco::Batch::default();
    font.draw(&mut batch, "banana", 8., 8., 2., [220, 238, 255, 255])?;
    Ok(())
}

#[cfg(not(feature = "text"))]
fn main() {}
```

Pass `scale` as the pixel size of one cell. It must be positive and finite. `measure` returns the size in pixels. `draw` reserves every rectangle before writing the first one and rejects an origin whose far edge would overflow to infinity, so a failure leaves the batch unchanged. A character with no glyph uses the fallback glyph at its width, or returns `Error::InvalidText` without a fallback.

One Unicode scalar maps to one glyph. There is no shaping or grapheme clustering, so supply a glyph for each composed character. `'\n'` starts a new line and `'\r\n'` counts as one line ending. For transformed or clipped text, use `batch.canvas().clipped(bounds).translated(x, y).text(&font, label, origin, scale, color)?`. The returned size stays in local coordinates.

## Draw scalable vector text

The optional `vector-font` feature uses FreeType on Linux and enables `textures`, `image` and `std`, not `window`: the FreeType path needs `std`, and a headless CPU build can rasterize and draw scalable text with no window or Vulkan code. Supply a font path, or let [vector-text](../examples/vector-text.rs) look for a system font. The `image` feature alone owns and edits straight RGBA pixels on the CPU. That ownership is covered under [Draw textures](drawing.md#draw-textures).

```sh
cargo run --locked --release --features window,vector-font --example vector-text /path/to/font.ttf
```

`VectorFont::load(path, pixel_size, charset, fallback)` rasterizes up to 1,024 characters at a size of 1 to 256 pixels. The atlas uses one coverage byte per texel and leaves a one-pixel margin around each glyph. Each side is limited to 4,096 pixels. Read its dimensions and bytes with `font.coverage()`.

Call `renderer.create_font_texture(&font)` once per renderer. The texture samples white RGB with coverage in alpha. A font texture is immutable, so `update_texture` rejects it. Destroy it and upload another atlas to change the size.

`measure` and `draw` use glyph advances and FreeType pair kerning. Text maps one Unicode scalar to one glyph, with no shaping. Missing characters use the fallback or return `Error::InvalidFont`. Use `TexturedBatch::canvas` and `TextureCanvas::draw_text` for clipped or transformed text, and `placements` for individual positions and UV coordinates. The font face stays on the thread that loaded it. The [vector text example](../examples/vector-text.rs) centers each line in a panel and clips glyphs to the window.

### Draw shaped text on demand

`DynamicFont::load(path, pixel_size, fallback)` needs no charset. It rasterizes each glyph the first time shaped text uses it into one bounded atlas page, and evicts glyphs older than the budget retention window when the page fills or the glyph count reaches the ceiling. A glyph stays pinned while its idle age is within the window, because geometry already emitted still samples its cell. `FontBudget` sets the page size (1 to 4096 texels a side, at most 4096 by 4096), the glyph ceiling (at most 65536) and the retention window in shape, measure and draw calls. `font.stats()` reports hits, misses and evictions. When every candidate is pinned, the call fails with `Error::InvalidFont` and leaves the batch intact instead of substituting another glyph, so retire geometry within the window or raise the budget.

```rust,no_run
#[cfg(feature = "vector-font")]
fn main() -> risco::DrawResult {
    use risco::{DynamicFont, FontBudget, TexturedBatch};
    use std::path::Path;

    fn draw(dynamic: &mut DynamicFont, batch: &mut TexturedBatch, texture: risco::Texture) -> risco::DrawResult {
        let size = dynamic.measure("Olá, mundo!")?;
        dynamic.draw(batch, texture, "Olá, mundo!", 8., 8., [220, 238, 255, 255])?;
        let _ = size;
        Ok(())
    }

    let mut dynamic = DynamicFont::with_budget(
        Path::new("/path/to/font.ttf"),
        32,
        Some('?'),
        FontBudget::default(),
    )?;
    let mut batch = TexturedBatch::default();
    let _ = draw;
    let _ = (&mut batch, &mut dynamic);
    Ok(())
}
#[cfg(not(feature = "vector-font"))]
fn main() {}
```

Call `renderer.create_dynamic_font_texture(&font)` once per renderer, then `renderer.update_dynamic_font_texture(texture, &font)` after shaping, measuring or drawing text with new glyphs. The update copies only the dirtied atlas rectangle since that texture last synced, and the whole page when the font journal no longer covers the gap. Measuring and shaping rasterize too, so measure first and upload once for a frame. `TextureCanvas::draw_dynamic_text` draws with the current transform and clip, and `shape_into` writes `ShapedGlyph` values with their grapheme cluster byte range for cursor and selection mapping. Callers who only draw watch `font.stats()` for the hit ratio.

`add_fallback(path)` appends a face to the resolution chain. Each character takes the first face that holds a glyph for it, so a primary face for Hebrew plus a Latin fallback serves mixed lines from one font object. Kerning stays inside one face. The fallback character itself resolves through the chain on first use.

Shaping covers combining marks attached to their base at zero advance, FreeType pair kerning between adjacent glyphs, the Latin ligatures `ff`, `fi`, `fl`, `ffi`, `ffl` and `st` when a face holds the ligature glyph, Arabic joining forms with the lam-alef ligature, and bidirectional visual ordering for mixed left-to-right and right-to-left lines where numbers keep their internal order. Emoji sequences form one cluster and draw their first pictographic glyph through the chain. A face without the Arabic presentation form falls back to the base letter. Explicit bidi controls, bracket pairing, Indic conjuncts, GPOS mark positioning and colour emoji are outside this subset, and degrade to component glyphs in logical order rather than failing.

The standalone `text-layout` feature carries `graphemes` with no font or FreeType dependency for cursor math in callers that draw with the bitmap font or their own rasterizer.

The [dynamic text example](../examples/dynamic-text.rs) draws Portuguese, Arabic, Hebrew and emoji lines through one dynamic font and uploads new glyphs as they appear.

### Plug in your own font engine

The standalone `font-provider` feature carries the `FontProvider` trait: metrics, glyph lookup and shaping, plus a borrowed view of the provider's coverage atlas page and its revision. Risco calls a provider once per shaped run, never per glyph or per pixel, and keeps the batches, transforms, clipping and reserve/rollback rules on its side. A consumer with its own shaping and rasterizing stack, such as skrifa for metrics and outlines with HarfRust for shaping, implements the trait and draws through `TextureCanvas::draw_provider_text` with the `textures` feature, reusing one scratch buffer of `ProviderGlyph` values across calls. The trait alone pulls in no FreeType, window or texture code, and it is object safe, so providers can live behind `Box<dyn FontProvider>`.

The built-in scalable fonts are the default providers: with `vector-font`, `VectorFont` and `DynamicFont` implement `FontProvider` over FreeType, with the same shaping, atlas and error behavior as their direct `measure`, `placements`, `shape_into` and `draw` calls. The bitmap font stays a separate path with no atlas. Malformed provider output, such as a non-finite destination or a cluster outside the text, fails with `Error::InvalidFont` before any vertex is appended.

Atlas upload stays the caller's step. After shaping, compare `provider.atlas()` revision with the one last uploaded; when it moved, upload the page again. The opt-in `font-atlas` feature, which enables `font-provider` and `textures`, wires the single-channel upload for any provider: `renderer.create_provider_texture(atlas)` uploads the coverage page at one byte per texel, sampled as white with coverage in alpha like `create_font_texture`, and `renderer.update_provider_texture(texture, atlas)` replaces the page whole when the revision moved. The CPU targets mirror both calls as `create_provider_texture` and `update_provider_texture` on `Offscreen`, `SurfaceMut` and `SoftState` with `soft`. A provider atlas carries no dirty rectangle, so an update always copies the full page; call it only when the revision moved, and destroy and recreate the texture to change the page size. A malformed page, a zero side or a byte count that is not one per texel, fails with `Error::InvalidFont` before any slot is created or touched, and cross-kind updates fail by kind: an image slot rejects a provider page, a provider slot rejects an image update. Hardware without single-channel filtering gets the expanded white RGBA page instead, like the built-in font textures. Without `font-atlas`, expanding the page to white RGBA yourself and handing it to `Image` plus `create_texture` still works on every target at four bytes per texel. Callers who never enable the feature compile none of it.

```rust,no_run
#[cfg(all(feature = "font-provider", feature = "vector-font"))]
fn main() -> risco::DrawResult {
    use risco::{FontProvider, Point, ProviderGlyph, Size, Texture, TexturedBatch};

    fn draw<P: FontProvider + ?Sized>(
        provider: &mut P,
        batch: &mut TexturedBatch,
        texture: Texture,
        scratch: &mut Vec<ProviderGlyph>,
    ) -> risco::DrawResult<Size> {
        batch.canvas().draw_provider_text(
            provider,
            texture,
            "Olá, mundo!",
            Point { x: 8., y: 8. },
            [220, 238, 255, 255],
            scratch,
        )
    }
    let _ = draw::<risco::DynamicFont>;
    Ok(())
}
#[cfg(not(all(feature = "font-provider", feature = "vector-font")))]
fn main() {}
```
