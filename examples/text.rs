#![cfg_attr(windows, windows_subsystem = "windows")]

use risco::{BitmapFont, Color, Control, DrawResult, Glyph, Scene, run};

const ICE: Color = [220, 238, 255, 255];
const MINT: Color = [87, 248, 206, 255];
const PANEL: Color = [18, 32, 52, 255];
const SCALE: f32 = 3.;

const LINES: [&str; 6] = [
    "Texto em português",
    "Árvore, você e limão",
    "coração, maçã e atenção",
    "Olá, mundo!",
    "Preço: R$ 25,00",
    // No euro glyph in this table. The fallback question mark stands in.
    "Moeda: €",
];

fn main() -> DrawResult {
    let font = BitmapFont::new(&GLYPHS, Some('?'))?;
    run(c"Risco | Text", [800, 520], |frame, scene| {
        draw(scene, frame.size, font)?;
        Ok(Control::Wait)
    })
}

fn draw(scene: &mut Scene, [w, h]: [f32; 2], font: BitmapFont<'_>) -> DrawResult {
    scene.clear = [9, 16, 33, 255];
    let line_height = font.height() as f32 * SCALE;
    let gap = 10.;
    let block = line_height * LINES.len() as f32 + gap * (LINES.len() - 1) as f32;
    let mut widest = 0f32;
    let mut widths = [0.; LINES.len()];
    for (width, line) in widths.iter_mut().zip(LINES) {
        *width = font.measure(line, SCALE)?.width;
        widest = widest.max(*width);
    }
    let panel_w = widest + 48.;
    let panel_h = block + 48.;
    let left = (w - panel_w) / 2.;
    let mut y = (h - panel_h) / 2. + 24.;
    scene.overlay.rect(left, y - 24., panel_w, panel_h, PANEL)?;
    for (index, line) in LINES.iter().enumerate() {
        let color = if index == 0 { MINT } else { ICE };
        font.draw(
            &mut scene.overlay,
            line,
            (w - widths[index]) / 2.,
            y,
            SCALE,
            color,
        )?;
        y += line_height + gap;
    }
    Ok(())
}

include!("shared/glyphs.rs");
#[cfg(test)]
mod tests {
    use super::*;
    use risco::Batch;

    fn font() -> BitmapFont<'static> {
        BitmapFont::new(&GLYPHS, Some('?')).unwrap()
    }

    #[test]
    fn sample_lines_draw_and_the_euro_sign_uses_the_fallback() {
        let font = font();
        for line in LINES {
            let mut batch = Batch::default();
            assert!(font.measure(line, SCALE).unwrap().width > 0.);
            font.draw(&mut batch, line, 0., 0., SCALE, ICE).unwrap();
            assert!(!batch.vertices().is_empty());
        }
        let mut euro = Batch::default();
        let mut question = Batch::default();
        font.draw(&mut euro, "Moeda: €", 0., 0., 1., ICE).unwrap();
        font.draw(&mut question, "Moeda: ?", 0., 0., 1., ICE)
            .unwrap();
        assert_eq!(euro.vertices(), question.vertices());
    }
}
