#![cfg_attr(windows, windows_subsystem = "windows")]

use risco::{
    Batch, Camera, Composition, DrawResult, Error, Event, Layer, Point, Rect, TexturedBatch,
    VectorFont, with_window,
};
use std::path::PathBuf;

const ICE: [u8; 4] = [220, 238, 255, 255];
const MINT: [u8; 4] = [87, 248, 206, 255];
const PANEL: [u8; 4] = [18, 32, 52, 255];

const LINES: [&str; 4] = [
    "Texto em português",
    "Árvore, você e limão",
    "coração, maçã e atenção",
    "Olá, mundo! AV kern",
];

fn font_path() -> DrawResult<PathBuf> {
    if let Some(arg) = std::env::args().nth(1) {
        return Ok(PathBuf::from(arg));
    }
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
        "/usr/share/fonts/TTF/DejaVuSansMono.ttf",
        "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
        "/usr/share/fonts/opentype/noto/NotoSans-Regular.ttf",
    ] {
        let path = PathBuf::from(candidate);
        if path.is_file() {
            return Ok(path);
        }
    }
    Err(Error::InvalidFont)
}

fn charset() -> Vec<char> {
    let mut chars: Vec<char> = (32u8..127).map(char::from).collect();
    chars.extend("ÁÉÍÓÚÂÊÔÃÕÇáéíóúâêôãõç€".chars());
    chars
}

fn main() -> DrawResult {
    let path = font_path()?;
    let font = VectorFont::load(&path, 32, &charset(), Some('?'))?;
    let mut widths = [0.; LINES.len()];
    for (width, line) in widths.iter_mut().zip(LINES) {
        *width = font.measure(line)?.width;
    }
    let panel_w = widths.into_iter().fold(0., f32::max) + 48.;
    let panel_h = font.line_height() * LINES.len() as f32 + 48.;
    with_window::<2, _>(c"Risco | Vector text", [760, 420], |window, renderer| {
        let texture = renderer.create_font_texture(&font)?;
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
                local.draw_text(&font, texture, line, Point { x, y }, tint)?;
            }
            renderer.present(&Composition {
                clear: [9, 16, 33, 255],
                camera: Camera::default(),
                layers: [Layer::Flat(&panel), Layer::TexturedFlat(&text)],
            })?;
        }
        renderer.destroy_texture(texture)?;
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_lines_measure_and_place_with_a_system_font() {
        let Ok(path) = font_path() else { return };
        if !path.is_file() {
            return;
        }
        let font = VectorFont::load(&path, 32, &charset(), Some('?')).unwrap();
        for line in LINES {
            assert!(font.measure(line).unwrap().width > 0.);
            let count = font.placements(line, 0., 0.).count();
            assert!(count > 0);
            for placement in font.placements(line, 0., 0.) {
                let placement = placement.unwrap();
                assert!(placement.uv[0] >= 0. && placement.uv[2] <= 1.);
                assert!(placement.uv[1] >= 0. && placement.uv[3] <= 1.);
            }
        }
    }
}
