#![cfg_attr(windows, windows_subsystem = "windows")]

use risco::{
    Batch, Camera, Color, Composition, DrawResult, Event, Layer, Mesh, Rect, Transform3D, Vertex,
    with_window,
};
use std::{f32::consts::TAU, time::Instant};

const CLEAR: Color = [9, 16, 33, 255];
const GRID: Color = [44, 70, 97, 255];
const INSTANCES: usize = 48;

fn octahedron() -> DrawResult<Mesh> {
    let vertex = |p: [f32; 3], c: Color| Vertex::new(p, c);
    let vertices = [
        vertex([1., 0., 0.], [255, 134, 120, 255]),
        vertex([-1., 0., 0.], [87, 248, 206, 255]),
        vertex([0., 1., 0.], [255, 193, 109, 255]),
        vertex([0., -1., 0.], [37, 168, 229, 255]),
        vertex([0., 0., 1.], [163, 126, 248, 255]),
        vertex([0., 0., -1.], [67, 95, 224, 255]),
    ];
    let indices = [
        4, 0, 2, 4, 2, 1, 4, 1, 3, 4, 3, 0, 5, 2, 0, 5, 1, 2, 5, 3, 1, 5, 0, 3,
    ];
    Mesh::new(&vertices, &indices)
}

fn floor_grid() -> DrawResult<Batch> {
    let mut batch = Batch::default();
    let strip = |batch: &mut Batch, a: [f32; 2], b: [f32; 2]| -> DrawResult {
        let quad = |x: f32, z: f32| Vertex::new([x, -1.6, z], GRID);
        batch.quad([
            quad(a[0], a[1]),
            quad(b[0], b[1]),
            quad(b[0], b[1] + 0.04),
            quad(a[0], a[1] + 0.04),
        ])
    };
    let strip_z = |batch: &mut Batch, a: [f32; 2], b: [f32; 2]| -> DrawResult {
        let quad = |x: f32, z: f32| Vertex::new([x, -1.6, z], [65, 110, 137, 255]);
        batch.quad([
            quad(a[0], a[1]),
            quad(b[0], b[1]),
            quad(b[0] + 0.04, b[1]),
            quad(a[0] + 0.04, a[1]),
        ])
    };
    for i in -4..=4 {
        let at = i as f32 * 1.2;
        strip(&mut batch, [-4.8, at], [4.8, at])?;
        strip_z(&mut batch, [at, -4.8], [at, 4.8])?;
    }
    batch.retain();
    Ok(batch)
}

fn main() -> DrawResult {
    let mesh = octahedron()?;
    let grid = floor_grid()?;
    let mut instances: Vec<Transform3D> = Vec::new();
    let mut background = Batch::default();
    let mut shown_size = [0., 0.];
    let mut angle = 0.25f32;
    let mut paused = false;
    let mut last: Option<Instant> = None;
    with_window::<3, _>(c"Risco | Mesh", [800, 520], |window, renderer| {
        while let Event::Redraw {
            size,
            space_pressed,
        } = window.wait()?
        {
            let now = Instant::now();
            if let Some(previous) = last.replace(now)
                && !paused
            {
                angle = (angle + now.duration_since(previous).as_secs_f32() * 0.6) % TAU;
            }
            paused ^= space_pressed;
            let [w, h] = size.map(|n| n as f32);
            if shown_size != [w, h] {
                background.clear();
                background.canvas().rect(Rect::new(0., 0., w, h), CLEAR)?;
                background.retain();
                shown_size = [w, h];
            }
            instances.clear();
            for k in 0..INSTANCES {
                let ring = (k / 12) as f32;
                let slot = (k % 12) as f32;
                let a = slot * TAU / 12. + angle * (0.7 + 0.2 * ring);
                let radius = 1.7 + ring * 0.95;
                let position = [
                    a.cos() * radius,
                    (ring - 1.5) * 0.65 + (angle + k as f32).sin() * 0.12,
                    a.sin() * radius,
                ];
                instances.push(
                    Transform3D::translation(position)
                        * Transform3D::rotation_y(angle * 2. + k as f32)
                        * Transform3D::scale([0.36; 3]),
                );
            }
            let camera = Camera {
                distance: 6.5,
                pitch_degrees: 24. + 6. * (angle * 0.5).sin(),
            };
            if !paused {
                window.request_frame()?;
            }
            let view = camera.view();
            renderer.present(&Composition {
                clear: CLEAR,
                camera,
                layers: [
                    Layer::Flat(&background),
                    Layer::WorldView(&grid, &view),
                    Layer::IndexedWorld(&mesh, &instances, None),
                ],
            })?;
        }
        Ok(())
    })
}
