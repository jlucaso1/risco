use risco::{Batch, Color, Control, RotationY, Scene, Vertex, run};
use std::{f32::consts::TAU, time::Instant};

const MINT: Color = [87, 248, 206, 255];
const ICE: Color = [220, 238, 255, 255];
const GRID: Color = [44, 70, 97, 255];

fn main() -> Result<(), &'static str> {
    let dial = Dial::new();
    let mut angle = 0.25;
    let mut paused = false;
    let mut last = None;
    run(c"Risco | Prism", [800, 520], |frame, scene| {
        let now = Instant::now();
        if let Some(previous) = last.replace(now) {
            if !paused {
                angle = (angle + now.duration_since(previous).as_secs_f32() * 0.7) % TAU;
            }
        } else {
            #[cfg(feature = "vulkan")]
            eprintln!("Vulkan {:?}", frame.renderer);
            #[cfg(not(feature = "vulkan"))]
            eprintln!("OpenGL {:?}", frame.renderer);
        }
        paused ^= frame.space_pressed;
        draw(scene, frame.size, angle, paused, &dial);
        if paused {
            Control::Wait
        } else {
            Control::Animate
        }
    })
}

fn draw(scene: &mut Scene, [w, h]: [f32; 2], angle: f32, paused: bool, dial: &Dial) {
    scene.camera.pitch_degrees = 18.;
    scene.clear = CLEAR;
    background(&mut scene.background, w, h, dial);
    prism(&mut scene.world, angle);
    overlay(&mut scene.overlay, w, h, angle, paused);
}

const CLEAR: Color = [9, 16, 33, 255];
const PALETTE: [Color; 6] = [
    MINT,
    [37, 168, 229, 255],
    [67, 95, 224, 255],
    [163, 126, 248, 255],
    [255, 134, 120, 255],
    [255, 193, 109, 255],
];

const SECTORS: usize = 64;
const TICKS: usize = 120;

struct Dial {
    rim: [(f32, f32); SECTORS + 1],
    ticks: [(f32, f32); TICKS],
}

impl Dial {
    fn new() -> Self {
        Self {
            rim: std::array::from_fn(|i| (i as f32 * TAU / SECTORS as f32).sin_cos()),
            ticks: std::array::from_fn(|i| (i as f32 * TAU / TICKS as f32).sin_cos()),
        }
    }
}

fn background(bg: &mut Batch, w: f32, h: f32, dial: &Dial) {
    let (cx, cy) = (w * 0.5, h * 0.5);
    let radius = w.min(h) * 0.36;
    let step = ((w.max(h) / 96.) as usize).max(32);
    let cols = (20..w as usize).step_by(step);
    let rows = (72..(h - 60.) as usize).step_by(step);
    bg.reserve_triangles(SECTORS + 2 * (TICKS + cols.len() * rows.len()));

    let rim = |i: usize| {
        let (s, c) = dial.rim[i];
        Vertex::new([cx + c * radius * 1.55, cy + s * radius * 1.55, 0.], CLEAR)
    };
    let center = Vertex::new([cx, cy, 0.], [22, 55, 79, 255]);
    let mut prev = rim(0);
    for i in 1..=SECTORS {
        let next = rim(i);
        bg.triangle([center, prev, next]);
        prev = next;
    }
    for x in cols {
        for y in rows.clone() {
            bg.rect(x as f32, y as f32, 2., 2., GRID);
        }
    }
    for (i, &(s, c)) in dial.ticks.iter().enumerate() {
        let r = if i % 10 == 0 { 4. } else { 2. };
        bg.rect(
            cx + c * radius - r / 2.,
            cy + s * radius - r / 2.,
            r,
            r,
            if i % 10 == 0 {
                MINT
            } else {
                [65, 110, 137, 255]
            },
        );
    }
}

fn prism(mesh: &mut Batch, angle: f32) {
    let point = |i: usize, y: f32, r: f32, offset: f32, color: Color| {
        let (s, c) = (i as f32 * TAU / 6. + offset).sin_cos();
        Vertex::new([s * r, y, c * r], color)
    };
    mesh.reserve_triangles(4 * PALETTE.len());
    for i in 0..PALETTE.len() {
        let color = PALETTE[i];
        let next = PALETTE[(i + 1) % PALETTE.len()];
        let a = point(i, 0.37, 1.22, 0., color);
        let b = point(i + 1, 0.37, 1.22, 0., next);
        let c = point(i, -0.58, 0.94, TAU / 12., [42, 50, 134, 255]);
        let d = point(i + 1, -0.58, 0.94, TAU / 12., next);
        let tip = if i % 2 == 0 {
            ICE
        } else {
            [127, 184, 235, 255]
        };
        mesh.triangle([
            a,
            Vertex::new(b.position, color),
            Vertex::new([0., 1.65, 0.], tip),
        ]);
        mesh.triangle([a, b, c]);
        mesh.triangle([b, c, d]);
        mesh.triangle([c, d, Vertex::new([0., -1.75, 0.], [18, 22, 73, 255])]);
    }
    RotationY::radians(angle).apply(mesh.vertices_mut());
}

fn overlay(ui: &mut Batch, w: f32, h: f32, angle: f32, paused: bool) {
    const TITLE: &str = "RISCO";
    const MODE: &str = "3D";
    const KEY: &str = "SPACE";
    const PAUSE: &str = "PAUSE";
    const PLAY: &str = "PLAY";
    const CELLS: usize = pixels(TITLE) + pixels(MODE) + pixels(KEY) + pixels(PAUSE);
    const _: () = assert!(pixels(PLAY) <= pixels(PAUSE));
    ui.reserve_triangles(2 * (CELLS + 2 + PALETTE.len()));
    label(ui, TITLE, 24., 22., 4., ICE);
    label(ui, MODE, w - 57., 24., 3., MINT);
    ui.rect(24., h - 48., w - 48., 1., GRID);
    ui.rect(24., h - 48., (w - 48.) * angle / TAU, 2., MINT);
    label(ui, KEY, 24., h - 30., 2., MINT);
    label(ui, if paused { PLAY } else { PAUSE }, 77., h - 30., 2., ICE);
    for (i, color) in PALETTE.into_iter().enumerate() {
        ui.rect(w - 110. + 15. * i as f32, h - 30., 10., 10., color);
    }
}

const fn glyph(ch: u8) -> u16 {
    // The high row comes first. Reverse the 15 bits to visit lit cells in draw order.
    let rows: u16 = match ch {
        b'R' => 0b110_101_110_101_101,
        b'I' => 0b111_010_010_010_111,
        b'S' => 0b111_100_111_001_111,
        b'C' => 0b111_100_100_100_111,
        b'O' => 0b111_101_101_101_111,
        b'P' => 0b111_101_111_100_100,
        b'A' => 0b111_101_111_101_101,
        b'E' => 0b111_100_110_100_111,
        b'U' => 0b101_101_101_101_111,
        b'L' => 0b100_100_100_100_111,
        b'Y' => 0b101_101_010_010_010,
        b'3' => 0b111_001_111_001_111,
        b'D' => 0b110_101_101_101_110,
        _ => 0,
    };
    rows.reverse_bits() >> 1
}

const fn pixels(text: &str) -> usize {
    let mut total = 0;
    let mut bytes = text.as_bytes();
    while let Some((&ch, rest)) = bytes.split_first() {
        total += glyph(ch).count_ones() as usize;
        bytes = rest;
    }
    total
}

#[inline(never)]
fn label(batch: &mut Batch, text: &str, mut x: f32, y: f32, scale: f32, color: Color) {
    for ch in text.bytes() {
        let mut bits = glyph(ch);
        while bits != 0 {
            let index = bits.trailing_zeros();
            bits &= bits - 1;
            batch.rect(
                x + (index % 3) as f32 * scale,
                y + (index / 3) as f32 * scale,
                scale,
                scale,
                color,
            );
        }
        x += scale * 4.;
    }
}
