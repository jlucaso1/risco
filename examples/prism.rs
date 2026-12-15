use risco::{Batch, Color, Control, RotationY, Scene, Vertex, run};
use std::{f32::consts::TAU, time::Instant};

const MINT: Color = [87, 248, 206, 255];
const ICE: Color = [220, 238, 255, 255];
const GRID: Color = [44, 70, 97, 255];

fn main() -> Result<(), &'static str> {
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
            eprintln!("OpenGL {:?}", frame.renderer);
        }
        paused ^= frame.space_pressed;
        draw(scene, frame.size, angle, paused);
        if paused {
            Control::Wait
        } else {
            Control::Animate
        }
    })
}

fn draw(scene: &mut Scene, [w, h]: [f32; 2], angle: f32, paused: bool) {
    scene.camera.pitch_degrees = 18.;
    scene.clear = [9, 16, 33, 255];
    let bg = &mut scene.background;
    let (cx, cy) = (w * 0.5, h * 0.5);
    let radius = w.min(h) * 0.36;
    for i in 0..64 {
        let p = |j: f32| {
            let (s, c) = (j * TAU / 64.).sin_cos();
            Vertex::new(
                [cx + c * radius * 1.55, cy + s * radius * 1.55, 0.],
                scene.clear,
            )
        };
        bg.triangle([
            Vertex::new([cx, cy, 0.], [22, 55, 79, 255]),
            p(i as f32),
            p((i + 1) as f32),
        ]);
    }
    let step = ((w.max(h) / 96.) as usize).max(32);
    for x in (20..w as usize).step_by(step) {
        for y in (72..(h - 60.) as usize).step_by(step) {
            bg.rect(x as f32, y as f32, 2., 2., GRID);
        }
    }
    for i in 0..120 {
        let (s, c) = (i as f32 * TAU / 120.).sin_cos();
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

    let palette = [
        MINT,
        [37, 168, 229, 255],
        [67, 95, 224, 255],
        [163, 126, 248, 255],
        [255, 134, 120, 255],
        [255, 193, 109, 255],
    ];
    let mesh = &mut scene.world;
    let point = |i: usize, y: f32, r: f32, offset: f32, color: Color| {
        let (s, c) = (i as f32 * TAU / 6. + offset).sin_cos();
        Vertex::new([s * r, y, c * r], color)
    };
    for i in 0..6 {
        let color = palette[i];
        let next = palette[(i + 1) % 6];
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

    let ui = &mut scene.overlay;
    label(ui, "RISCO", 24., 22., 4., ICE);
    label(ui, "3D", w - 57., 24., 3., MINT);
    ui.rect(24., h - 48., w - 48., 1., GRID);
    ui.rect(24., h - 48., (w - 48.) * angle / TAU, 2., MINT);
    label(ui, "SPACE", 24., h - 30., 2., MINT);
    label(
        ui,
        if paused { "PLAY" } else { "PAUSE" },
        77.,
        h - 30.,
        2.,
        ICE,
    );
    for (i, color) in palette.into_iter().enumerate() {
        ui.rect(w - 110. + 15. * i as f32, h - 30., 10., 10., color);
    }
}

fn label(batch: &mut Batch, text: &str, mut x: f32, y: f32, scale: f32, color: Color) {
    for ch in text.bytes() {
        let rows = match ch {
            b'R' => [6, 5, 6, 5, 5],
            b'I' => [7, 2, 2, 2, 7],
            b'S' => [7, 4, 7, 1, 7],
            b'C' => [7, 4, 4, 4, 7],
            b'O' => [7, 5, 5, 5, 7],
            b'P' => [7, 5, 7, 4, 4],
            b'A' => [7, 5, 7, 5, 5],
            b'E' => [7, 4, 6, 4, 7],
            b'U' => [5, 5, 5, 5, 7],
            b'L' => [4, 4, 4, 4, 7],
            b'Y' => [5, 5, 2, 2, 2],
            b'3' => [7, 1, 7, 1, 7],
            b'D' => [6, 5, 5, 5, 6],
            _ => [0; 5],
        };
        for (row, bits) in rows.into_iter().enumerate() {
            for col in 0..3 {
                if bits & (4 >> col) != 0 {
                    batch.rect(
                        x + col as f32 * scale,
                        y + row as f32 * scale,
                        scale,
                        scale,
                        color,
                    );
                }
            }
        }
        x += scale * 4.;
    }
}
