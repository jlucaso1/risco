#![cfg_attr(windows, windows_subsystem = "windows")]

use risco::{
    Batch, Camera, Composition, DrawResult, DynamicFont, Error, Event, Layer, Point, Rect,
    TexturedBatch, with_window,
};
use std::path::PathBuf;

const ICE: [u8; 4] = [220, 238, 255, 255];
const MINT: [u8; 4] = [87, 248, 206, 255];
const PANEL: [u8; 4] = [18, 32, 52, 255];

const LINES: [&str; 6] = [
    "Texto em português, coração e atenção",
    "e\u{301} combining marks attach here",
    "\u{627}\u{644}\u{633}\u{644}\u{627}\u{645} \u{627}\u{644}\u{639}\u{631}\u{628}\u{64A}\u{629}",
    "\u{5E9}\u{5DC}\u{5D5}\u{5DD} \u{05D0}\u{05D1}\u{05D2} 123",
    "Olá ﬁ ligature and ☀ sun",
    "Emoji 👍🏽 and family 👨\u{200D}👩\u{200D}👧 clusters",
];

fn font_path() -> DrawResult<PathBuf> {
    if let Some(arg) = std::env::args().nth(1) {
        return Ok(PathBuf::from(arg));
    }
    system_font_path()
}

/// Installed-font discovery without the executable argument
/// override. Tests use this directly: under `cargo test` the first
/// argument is the test filter, not a font path.
fn system_font_path() -> DrawResult<PathBuf> {
    #[cfg(windows)]
    if let Some(windows) = std::env::var_os("WINDIR") {
        let fonts = PathBuf::from(windows).join("Fonts");
        for name in ["DejaVuSans.ttf", "arial.ttf", "segoeui.ttf"] {
            let path = fonts.join(name);
            if path.is_file() {
                return Ok(path);
            }
        }
    }
    for candidate in [
        "/usr/share/fonts/TTF/DejaVuSans.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/opentype/noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/Adwaita/AdwaitaSans-Regular.ttf",
    ] {
        let path = PathBuf::from(candidate);
        if path.is_file() {
            return Ok(path);
        }
    }
    Err(Error::InvalidFont)
}

fn main() -> DrawResult {
    let path = font_path()?;
    let mut font = DynamicFont::load(&path, 32, Some('?'))?;
    for extra in [
        "/usr/share/fonts/noto/NotoSansArabic-Regular.ttf",
        "/usr/share/fonts/noto/NotoSansHebrew-Regular.ttf",
    ] {
        let extra = PathBuf::from(extra);
        if extra.is_file() && extra != path {
            font.add_fallback(&extra)?;
        }
    }
    let mut widths = [0.; LINES.len()];
    for (width, line) in widths.iter_mut().zip(LINES) {
        *width = font.measure(line)?.width;
    }
    let panel_w = widths.into_iter().fold(0., f32::max) + 48.;
    let panel_h = font.line_height() * LINES.len() as f32 + 48.;
    with_window::<2, _>(c"Risco | Dynamic text", [900, 460], |window, renderer| {
        let texture = renderer.create_dynamic_font_texture(&font)?;
        renderer.update_dynamic_font_texture(texture, &font)?;
        let mut panel = Batch::default();
        let mut text = TexturedBatch::default();
        while let Event::Redraw { size, .. } = window.wait()? {
            let [w, h] = size.map(|n| n as f32);
            panel.clear();
            text.clear();
            let left = (w - panel_w) / 2.;
            let top = (h - panel_h) / 2.;
            panel.rect(left, top, panel_w, panel_h, PANEL)?;
            let mut canvas = text.canvas();
            let mut clipped = canvas.clipped(Rect::new(0., 0., w, h));
            let mut local = clipped.translated(left, top);
            for (index, line) in LINES.iter().enumerate() {
                let x = (panel_w - widths[index]) * 0.5;
                let y = 24. + index as f32 * font.line_height();
                let tint = if index == 0 { MINT } else { ICE };
                local.draw_dynamic_text(&mut font, texture, line, Point { x, y }, tint)?;
            }
            renderer.update_dynamic_font_texture(texture, &font)?;
            renderer.present(&Composition {
                clear: [9, 16, 33, 255],
                camera: Camera::default(),
                layers: [Layer::Flat(&panel), Layer::TexturedFlat(&text)],
            })?;
        }
        eprintln!("dynamic font cache: {:?}", font.stats());
        renderer.destroy_texture(texture)?;
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_lines_shape_with_a_system_font() {
        let Ok(path) = system_font_path() else { return };
        if !path.is_file() {
            return;
        }
        let mut font = DynamicFont::load(&path, 32, Some('?')).unwrap();
        for line in LINES {
            assert!(font.measure(line).unwrap().width > 0., "{line:?}");
            let mut out = Vec::new();
            font.shape_into(&mut out, line, risco::Point { x: 0., y: 0. })
                .unwrap();
            assert!(!out.is_empty(), "{line:?}");
            for glyph in &out {
                assert!(glyph.uv[0] >= 0. && glyph.uv[2] <= 1.);
                assert!(glyph.uv[1] >= 0. && glyph.uv[3] <= 1.);
            }
        }
        let stats = font.stats();
        assert!(stats.misses > 0 && stats.hits > 0);
    }
}
