use super::{
    Session,
    sim::{COOLDOWN, GATE, Phase, RADIUS, ROCKS, SHARDS},
};
use risco::{Batch, BitmapFont, Color, DrawResult, Glyph, Point, Rect};

include!("../shared/glyphs.rs");

// Every character the HUD strings below draw, plus the '?' fallback,
// in the shared table's ascending order. Sunward draws no lowercase,
// digits past 6, or accented letters, so it pays only for these rows.
static SUNWARD_GLYPHS: [Glyph<'static>; 32] = [
    GLYPHS[0], GLYPHS[12], GLYPHS[13], GLYPHS[14], GLYPHS[15], GLYPHS[16], GLYPHS[17], GLYPHS[18],
    GLYPHS[19], GLYPHS[26], GLYPHS[27], GLYPHS[29], GLYPHS[30], GLYPHS[31], GLYPHS[33], GLYPHS[34],
    GLYPHS[35], GLYPHS[37], GLYPHS[38], GLYPHS[39], GLYPHS[40], GLYPHS[41], GLYPHS[42], GLYPHS[44],
    GLYPHS[45], GLYPHS[46], GLYPHS[47], GLYPHS[48], GLYPHS[49], GLYPHS[50], GLYPHS[51], GLYPHS[52],
];

const INK: Color = [31, 28, 56, 255];
const GLASS: Color = [34, 29, 57, 226];
const WHITE: Color = [255, 246, 213, 255];
const GOLD: Color = [255, 197, 82, 255];
const AQUA: Color = [93, 255, 218, 255];
const RED: Color = [255, 86, 85, 255];

fn unit([w, h]: [f32; 2]) -> f32 {
    (w / 820.).min(h / 620.).clamp(0.01, 3.)
}

fn button(size: [f32; 2], phase: Phase) -> Rect {
    let [w, h] = size;
    let u = unit(size);
    if phase == Phase::Playing {
        Rect::new(w - 66. * u, 20. * u, 46. * u, 44. * u)
    } else {
        Rect::new(w * 0.5 - 101. * u, h - 127. * u, 202. * u, 45. * u)
    }
}

pub fn over_button(size: [f32; 2], phase: Phase, pos: Option<[f32; 2]>) -> bool {
    pos.is_some_and(|[x, y]| button(size, phase).contains(Point { x, y }))
}

fn panel(b: &mut Batch, r: Rect, c: Color, u: f32) -> DrawResult {
    b.canvas().fill_rounded_rect(r, 9. * u, c)
}

fn label(
    b: &mut Batch,
    font: BitmapFont<'_>,
    text: &str,
    x: f32,
    y: f32,
    scale: f32,
    c: Color,
) -> DrawResult {
    let x = (x - font.measure(text, scale)?.width / 2.).round();
    font.draw(b, text, x, y.round(), scale, c)?;
    Ok(())
}

fn diamond(b: &mut Batch, x: f32, y: f32, r: f32, c: Color) -> DrawResult {
    b.canvas().quad(
        [
            Point { x, y: y - r },
            Point { x: x + r * 0.72, y },
            Point { x, y: y + r },
            Point { x: x - r * 0.72, y },
        ],
        c,
    )
}

/// Triangles reserved for the dynamic HUD batch. Sized from the
/// measured Playing peak of 1248 vertices (416 triangles) so the
/// batch reaches its working capacity on the first frame instead
/// of paying a pow2 growth step; larger frames grow as usual.
const HUD_DYNAMIC_TRIANGLES: usize = 420;

pub struct Hud {
    pub panel: Batch,
    pub dynamic: Batch,
    font: BitmapFont<'static>,
    key: Option<([f32; 2], Phase, bool, u8, usize)>,
}

impl Hud {
    pub fn new() -> DrawResult<Self> {
        let mut dynamic = Batch::default();
        dynamic.reserve_triangles(HUD_DYNAMIC_TRIANGLES)?;
        Ok(Self {
            panel: Batch::default(),
            dynamic,
            font: BitmapFont::new(&SUNWARD_GLYPHS, Some('?'))?,
            key: None,
        })
    }

    pub fn draw(&mut self, s: &Session, size: [f32; 2]) -> DrawResult {
        let g = &s.game;
        let u = unit(size);
        let [w, h] = size;
        let active = g.phase == Phase::Playing;
        let count = g.collected.iter().filter(|&&v| v).count();
        let hover = over_button(size, g.phase, s.controls.pointer);
        let key = (size, g.phase, hover, g.hearts, count);
        if Some(key) != self.key {
            self.layout(size, g.phase, hover, g.hearts, count)?;
            self.key = Some(key);
        }
        let b = &mut self.dynamic;
        b.clear();
        if active {
            // The map rotates with the camera so up always matches W.
            let (sn, cs) = s.camera.yaw.sin_cos();
            let map = |[x, z]: [f32; 2]| Point {
                x: w - 86. * u + (cs * x - sn * z) * 55. * u / RADIUS,
                y: h - 85. * u + (sn * x + cs * z) * 55. * u / RADIUS,
            };
            for &(p, r) in &ROCKS {
                b.canvas()
                    .fill_circle(map(p), r * 2.7 * u, [116, 94, 115, 255])?;
            }
            for (p, taken) in SHARDS.iter().zip(g.collected) {
                if !taken {
                    let p = map(*p);
                    diamond(b, p.x, p.y, 4.5 * u, AQUA)?;
                }
            }
            let gate = map(GATE);
            b.rect(gate.x - 5. * u, gate.y - 2. * u, 10. * u, 4. * u, GOLD)?;
            for foe in g.foes {
                b.canvas().fill_circle(map(foe), 3.1 * u, RED)?;
            }
            let p = map(g.pos);
            let a = g.facing - s.camera.yaw;
            let pt = |angle: f32, r: f32| Point {
                x: p.x - angle.sin() * r * u,
                y: p.y - angle.cos() * r * u,
            };
            b.canvas()
                .triangle([pt(a, 8.), pt(a + 2.3, 6.), pt(a - 2.3, 6.)], WHITE)?;
            let ready = (1. - g.cooldown / COOLDOWN).clamp(0., 1.);
            b.rect(
                35. * u,
                h - 41. * u,
                ready * 132. * u,
                5. * u,
                if ready >= 1. { AQUA } else { GOLD },
            )?;
            if g.invulnerable > 0.85 {
                let c = [255, 40, 32, ((g.invulnerable - 0.85) * 180.) as u8];
                b.rect(0., 0., w, h, c)?;
            }
        }
        Ok(())
    }

    fn layout(
        &mut self,
        size: [f32; 2],
        phase: Phase,
        hover: bool,
        hearts: u8,
        count: usize,
    ) -> DrawResult {
        let u = unit(size);
        let [w, h] = size;
        let b = &mut self.panel;
        let font = self.font;
        b.clear();
        let r = button(size, phase);
        if phase == Phase::Playing {
            panel(b, Rect::new(20. * u, 20. * u, 128. * u, 44. * u), GLASS, u)?;
            for i in 0..3 {
                let x = (34. + i as f32 * 35.) * u;
                let c = if i < hearts { RED } else { [93, 76, 95, 255] };
                for (row, bits) in [54u8, 127, 127, 62, 28, 8].iter().enumerate() {
                    for j in 0..7 {
                        if bits & (1 << j) != 0 {
                            b.rect(
                                x + j as f32 * 3.8 * u,
                                (30. + row as f32 * 3.8) * u,
                                3.8 * u,
                                3.8 * u,
                                c,
                            )?;
                        }
                    }
                }
            }
            panel(
                b,
                Rect::new(w - 182. * u, 20. * u, 108. * u, 44. * u),
                GLASS,
                u,
            )?;
            diamond(b, w - 162. * u, 42. * u, 12. * u, AQUA)?;
            label(
                b,
                font,
                [
                    "0 / 6", "1 / 6", "2 / 6", "3 / 6", "4 / 6", "5 / 6", "6 / 6",
                ][count],
                w - 118. * u,
                33. * u,
                2.2 * u,
                WHITE,
            )?;
            panel(b, r, if hover { GOLD } else { GLASS }, u)?;
            for x in [w - 50. * u, w - 41. * u] {
                b.rect(x, 34. * u, 5. * u, 16. * u, if hover { INK } else { WHITE })?;
            }
            panel(
                b,
                Rect::new(20. * u, h - 79. * u, 162. * u, 59. * u),
                GLASS,
                u,
            )?;
            label(b, font, "DASH", 64. * u, h - 68. * u, 2. * u, WHITE)?;
            b.rect(35. * u, h - 41. * u, 132. * u, 5. * u, [94, 77, 101, 255])?;
            let center = Point {
                x: w - 86. * u,
                y: h - 85. * u,
            };
            b.canvas().fill_circle(center, 64. * u, GLASS)?;
            b.canvas().fill_circle(center, 57. * u, [60, 51, 79, 255])?;
            if count == 6 {
                panel(
                    b,
                    Rect::new(w * 0.5 - 121. * u, 20. * u, 242. * u, 40. * u),
                    GLASS,
                    u,
                )?;
                label(b, font, "RETURN TO THE GATE", w / 2., 32. * u, 2. * u, GOLD)?;
            }
        } else {
            let (name, subtitle, cta) = match phase {
                Phase::Ready => ("SUNWARD", "COLLECT 6 SHARDS AND RETURN TO THE GATE", "PLAY"),
                Phase::Paused => ("PAUSED", "AVOID THE RED SENTRIES", "RESUME"),
                Phase::Won => ("GATE OPEN", "ALL SIX SHARDS RECOVERED", "PLAY AGAIN"),
                Phase::Lost => ("SIGNAL LOST", "KEEP MOVING TO EVADE THE SENTRIES", "RETRY"),
                Phase::Playing => unreachable!(),
            };
            if phase != Phase::Ready {
                b.rect(0., 0., w, h, [30, 20, 50, 116])?;
            }
            let top = 49. * u;
            let title = (w / (name.len() as f32 * 8.)).min(10. * u);
            label(b, font, name, w / 2., top + 5. * u, title, INK)?;
            label(b, font, name, w / 2., top, title, WHITE)?;
            panel(
                b,
                Rect::new(w / 2. - 256. * u, top + 94. * u, 512. * u, 35. * u),
                GLASS,
                u,
            )?;
            label(b, font, subtitle, w / 2., top + 103. * u, 2. * u, WHITE)?;
            panel(
                b,
                Rect::new(r.origin.x, r.origin.y + 4. * u, r.size.width, r.size.height),
                INK,
                u,
            )?;
            panel(b, r, if hover { AQUA } else { GOLD }, u)?;
            label(b, font, cta, w / 2., r.origin.y + 11. * u, 2.65 * u, INK)?;
            panel(
                b,
                Rect::new(w / 2. - 365. * u, h - 56. * u, 730. * u, 38. * u),
                GLASS,
                u,
            )?;
            label(
                b,
                font,
                "WASD MOVE   RIGHT DRAG LOOK   WHEEL ZOOM   SPACE DASH   P PAUSE",
                w / 2.,
                h - 45. * u,
                1.8 * u,
                WHITE,
            )?;
        }
        b.retain();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::SUNWARD_GLYPHS;

    #[test]
    fn glyph_subset_pins_every_hud_character() {
        // The subset selects shared-table entries by index. Pinning the
        // characters here turns a reorder or insertion in that table
        // into a test failure instead of silently wrong glyphs.
        let chars: String = SUNWARD_GLYPHS.iter().map(|glyph| glyph.ch).collect();
        assert_eq!(chars, " /0123456?ACDEGHIKLMNOPRSTUVWXYZ");
    }
}
