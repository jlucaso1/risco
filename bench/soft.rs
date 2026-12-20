#[path = "alloc_meter.rs"]
mod alloc_meter;
#[allow(dead_code)]
#[path = "profile.rs"]
mod profile;

use std::hint::black_box;
use std::time::Instant;

use risco::{
    Batch, Camera, Color, Composition, DrawResult, Layer, Mesh, Offscreen, Transform3D, Vertex,
};

const MODES: [&str; 8] = [
    "ui",
    "ui-retained",
    "flat",
    "grad",
    "mesh-dynamic",
    "mesh-retained",
    "depth",
    "fallback",
];
const CLEAR: Color = [9, 16, 33, 255];

fn usage() -> ! {
    eprintln!("usage: soft-bench <{}> [frames] [threads]", MODES.join("|"));
    std::process::exit(2);
}

/// The visible rectangle deck from the offscreen bench: 1,024
/// opaque rectangles inside an 800 by 520 target.
fn ui_batch() -> DrawResult<Batch> {
    const PALETTE: [Color; 4] = [
        [38, 54, 78, 255],
        [37, 168, 229, 255],
        [255, 193, 109, 255],
        [255, 134, 120, 255],
    ];
    let mut batch = Batch::default();
    batch.reserve_triangles(2 * 32 * 32)?;
    for row in 0..32 {
        for col in 0..32 {
            batch.rect(
                (col * 25) as f32,
                (row * 16) as f32,
                20.,
                12.,
                PALETTE[(col * 3 + row) % 4],
            )?;
        }
    }
    Ok(batch)
}

/// A grid of vertex-colored triangles, 40 pixel cells. Colors
/// vary per vertex, so no rect span or uniform shortcut applies;
/// the general triangle path draws every cell.
fn flat_batch() -> DrawResult<Batch> {
    let mut batch = Batch::default();
    batch.reserve_triangles(2 * 20 * 13)?;
    for row in 0..13 {
        for col in 0..20 {
            let x = (col * 40) as f32;
            let y = (row * 40) as f32;
            let c = |i: u32| {
                [
                    ((col as u32 * 37 + i * 61) % 256) as u8,
                    ((row as u32 * 53 + i * 29) % 256) as u8,
                    ((col as u32 * 17 + row as u32 * 71 + i * 13) % 256) as u8,
                    255,
                ]
            };
            let v = |dx: f32, dy: f32, color| Vertex::new([x + dx, y + dy, 0.], color);
            batch.triangle([v(0., 0., c(0)), v(40., 0., c(1)), v(40., 40., c(2))])?;
            batch.triangle([v(0., 0., c(0)), v(40., 40., c(2)), v(0., 40., c(3))])?;
        }
    }
    Ok(batch)
}

/// Eight three-stop horizontal gradient bands over the full width,
/// drawn as vertex-colored quads.
fn grad_batch() -> DrawResult<Batch> {
    let stops: [(Color, Color, Color); 4] = [
        ([9, 16, 33, 255], [37, 168, 229, 255], [9, 16, 33, 255]),
        ([38, 54, 78, 255], [255, 193, 109, 255], [38, 54, 78, 255]),
        ([9, 16, 33, 255], [255, 134, 120, 255], [37, 168, 229, 255]),
        ([37, 168, 229, 255], [9, 16, 33, 255], [255, 134, 120, 255]),
    ];
    let mut batch = Batch::default();
    batch.reserve_triangles(32)?;
    for (band, &(left, mid, right)) in stops.iter().enumerate() {
        for rep in 0..2 {
            let y = ((band * 2 + rep) * 65) as f32;
            let bottom = y + 65.;
            let quad = [
                Vertex::new([0., y, 0.], left),
                Vertex::new([400., y, 0.], mid),
                Vertex::new([400., bottom, 0.], mid),
                Vertex::new([0., bottom, 0.], left),
            ];
            batch.triangle([quad[0], quad[1], quad[2]])?;
            batch.triangle([quad[0], quad[2], quad[3]])?;
            let quad = [
                Vertex::new([400., y, 0.], mid),
                Vertex::new([800., y, 0.], right),
                Vertex::new([800., bottom, 0.], right),
                Vertex::new([400., bottom, 0.], mid),
            ];
            batch.triangle([quad[0], quad[1], quad[2]])?;
            batch.triangle([quad[0], quad[2], quad[3]])?;
        }
    }
    Ok(batch)
}

/// A latitude-longitude sphere with per-vertex colors, about a
/// thousand triangles. Radius 2.2 keeps it inside the camera at
/// distance 6 on an 800 by 520 target.
fn sphere_mesh() -> DrawResult<Mesh> {
    const RINGS: usize = 24;
    const SEGS: usize = 36;
    let mut vertices = Vec::with_capacity((RINGS + 1) * SEGS);
    for ring in 0..=RINGS {
        let phi = std::f64::consts::PI * ring as f64 / RINGS as f64;
        let (sin_phi, cos_phi) = phi.sin_cos();
        for seg in 0..SEGS {
            let theta = 2. * std::f64::consts::PI * seg as f64 / SEGS as f64;
            let (sin_theta, cos_theta) = theta.sin_cos();
            let color = [
                (128. + 120. * sin_theta) as u8,
                (128. + 120. * cos_phi) as u8,
                (128. + 120. * cos_theta) as u8,
                255,
            ];
            vertices.push(Vertex::new(
                [
                    (2.2 * sin_phi * cos_theta) as f32,
                    (2.2 * cos_phi) as f32,
                    (2.2 * sin_phi * sin_theta) as f32,
                ],
                color,
            ));
        }
    }
    let mut indices = Vec::with_capacity(RINGS * SEGS * 6);
    for ring in 0..RINGS {
        for seg in 0..SEGS {
            let a = (ring * SEGS + seg) as u32;
            let b = (ring * SEGS + (seg + 1) % SEGS) as u32;
            let c = ((ring + 1) * SEGS + seg) as u32;
            let d = ((ring + 1) * SEGS + (seg + 1) % SEGS) as u32;
            indices.extend_from_slice(&[a, c, b, b, c, d]);
        }
    }
    Mesh::new(&vertices, &indices)
}

/// Eight opaque quads at increasing eye distances, drawn
/// nearest first. Every later fragment fails the depth test at
/// the covered pixels, which is the depth-reject stress case.
fn depth_batch() -> DrawResult<Batch> {
    const COLORS: [[u8; 4]; 8] = [
        [230, 60, 60, 255],
        [230, 140, 60, 255],
        [230, 210, 60, 255],
        [120, 230, 80, 255],
        [60, 220, 180, 255],
        [60, 160, 230, 255],
        [120, 90, 230, 255],
        [200, 70, 200, 255],
    ];
    let mut batch = Batch::default();
    batch.reserve_triangles(16)?;
    for (layer, color) in COLORS.iter().enumerate() {
        let z = 3.5 - layer as f32;
        let v = |x: f32, y: f32| Vertex::new([x, y, z], *color);
        batch.triangle([v(-3., -3.), v(3., -3.), v(3., 3.)])?;
        batch.triangle([v(-3., -3.), v(3., 3.), v(-3., 3.)])?;
    }
    Ok(batch)
}

/// Flat deck built from triangles the plan guards reject or the
/// scalar paths own: shared-color translucent triangles, Z
/// crossings that need clipping, and subpixel-width steep
/// gradients past the per-pixel step bound. Drawing it exercises
/// the f64 fallback paths by construction.
fn fallback_batch() -> DrawResult<Batch> {
    let mut seed = 0x1234_5678_9abc_def0u64;
    let mut next = move || {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 33) as u32
    };
    let v = |x: f32, y: f32, z: f32, color: Color| Vertex::new([x, y, z], color);
    let mut batch = Batch::default();
    batch.reserve_triangles(720)?;
    for _ in 0..120 {
        let (x, y) = ((next() % 200) as f32, (next() % 440) as f32);
        let color = [
            (next() % 256) as u8,
            (next() % 256) as u8,
            (next() % 256) as u8,
            [90, 160, 230][(next() % 3) as usize],
        ];
        batch.triangle([
            v(x, y, 0., color),
            v(x + 500., y + 20., 0., color),
            v(x + 250., y + 60., 0., color),
        ])?;
    }
    for _ in 0..120 {
        let (x, y) = ((next() % 200) as f32, (next() % 380) as f32);
        let color = [
            (next() % 256) as u8,
            (next() % 256) as u8,
            (next() % 256) as u8,
            255,
        ];
        batch.triangle([
            v(x, y, -2., color),
            v(x + 420., y + 30., 2., color),
            v(x + 120., y + 110., 0.5, color),
        ])?;
    }
    for _ in 0..240 {
        let x = (next() % 760) as f32 + 10.25;
        let y = (next() % 100) as f32;
        batch.triangle([
            v(x, y, 0., [0, 0, 0, 255]),
            v(x + 0.5, y + 200., 0., [255, 255, 255, 255]),
            v(x, y + 400., 0., [0, 0, 0, 255]),
        ])?;
    }
    Ok(batch)
}

fn frame_hash(target: &Offscreen, hash: &mut u64) {
    black_box(target.pixels());
    profile::fnv1a_update(hash, target.pixels());
}

fn run_flat(mode: &str, batch: &Batch, frames: usize, threads: usize) -> DrawResult<u64> {
    let mut target = Offscreen::new(800, 520)?;
    target.set_threads(threads);
    let mut hash = 0xcbf2_9ce4_8422_2325;
    for _ in 0..20 {
        target.clear(CLEAR);
        target.draw_batch(batch);
        frame_hash(&target, &mut hash);
    }
    alloc_meter::reset_cost();
    let start = Instant::now();
    let mut draw_time = std::time::Duration::ZERO;
    for _ in 0..frames {
        let draw_start = Instant::now();
        target.clear(CLEAR);
        target.draw_batch(batch);
        draw_time += draw_start.elapsed();
        frame_hash(&target, &mut hash);
    }
    let elapsed = start.elapsed();
    report(mode, frames, elapsed, draw_time, hash, target.threads());
    Ok(hash)
}

fn run_mesh(mode: &str, frames: usize, threads: usize) -> DrawResult<u64> {
    let mesh = sphere_mesh()?;
    let retained = mode == "mesh-retained";
    let mut batch = Batch::default();
    if retained {
        batch.mesh_instance(&mesh, Transform3D::IDENTITY)?;
        batch.retain();
    }
    let mut target = Offscreen::new(800, 520)?;
    target.set_threads(threads);
    let mut hash = 0xcbf2_9ce4_8422_2325;
    let draw = |target: &mut Offscreen, batch: &Batch| -> DrawResult {
        target.draw_composition(&Composition {
            clear: CLEAR,
            camera: Camera::default(),
            layers: [Layer::World(batch)],
        })
    };
    for frame in 0..20 {
        if !retained {
            batch.clear();
            let angle = frame as f32 * 0.02;
            batch.mesh_instance(&mesh, Transform3D::rotation_y(angle))?;
        }
        draw(&mut target, &batch)?;
        frame_hash(&target, &mut hash);
    }
    alloc_meter::reset_cost();
    let start = Instant::now();
    let mut draw_time = std::time::Duration::ZERO;
    for frame in 0..frames {
        let draw_start = Instant::now();
        if !retained {
            batch.clear();
            let angle = (20 + frame) as f32 * 0.02;
            batch.mesh_instance(&mesh, Transform3D::rotation_y(angle))?;
        }
        draw(&mut target, &batch)?;
        draw_time += draw_start.elapsed();
        frame_hash(&target, &mut hash);
    }
    let elapsed = start.elapsed();
    report(mode, frames, elapsed, draw_time, hash, target.threads());
    Ok(hash)
}

fn run_depth(frames: usize, threads: usize) -> DrawResult<u64> {
    let mut batch = depth_batch()?;
    batch.retain();
    let mut target = Offscreen::new(800, 520)?;
    target.set_threads(threads);
    let mut hash = 0xcbf2_9ce4_8422_2325;
    for _ in 0..20 {
        target.draw_composition(&Composition {
            clear: CLEAR,
            camera: Camera::default(),
            layers: [Layer::World(&batch)],
        })?;
        frame_hash(&target, &mut hash);
    }
    alloc_meter::reset_cost();
    let start = Instant::now();
    let mut draw_time = std::time::Duration::ZERO;
    for _ in 0..frames {
        let draw_start = Instant::now();
        target.draw_composition(&Composition {
            clear: CLEAR,
            camera: Camera::default(),
            layers: [Layer::World(&batch)],
        })?;
        draw_time += draw_start.elapsed();
        frame_hash(&target, &mut hash);
    }
    let elapsed = start.elapsed();
    report("depth", frames, elapsed, draw_time, hash, target.threads());
    Ok(hash)
}

fn report(
    mode: &str,
    frames: usize,
    elapsed: std::time::Duration,
    draw_elapsed: std::time::Duration,
    hash: u64,
    threads: usize,
) {
    let (calls, bytes) = alloc_meter::cost();
    let per_frame_ms = elapsed.as_secs_f64() * 1000. / frames as f64;
    let draw_ms = draw_elapsed.as_secs_f64() * 1000. / frames as f64;
    println!(
        "mode={mode} frames={frames} threads={threads} fnv={hash:016x} ms_per_frame={per_frame_ms:.3} draw_ms_per_frame={draw_ms:.3} alloc_calls={calls} alloc_bytes={bytes}"
    );
}

fn main() -> DrawResult {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (mode, frames, threads) = match args.as_slice() {
        [] => ("ui", 200, 1usize),
        [mode] if MODES.contains(&mode.as_str()) => (mode.as_str(), 200, 1),
        [mode, count] if MODES.contains(&mode.as_str()) => {
            let frames = count.parse::<usize>().unwrap_or(0);
            if frames == 0 {
                usage();
            }
            (mode.as_str(), frames, 1)
        }
        [mode, count, threads] if MODES.contains(&mode.as_str()) => {
            let frames = count.parse::<usize>().unwrap_or(0);
            let threads = threads.parse::<usize>().unwrap_or(0);
            if frames == 0 {
                usage();
            }
            (mode.as_str(), frames, threads)
        }
        _ => usage(),
    };
    match mode {
        "ui" => run_flat(mode, &ui_batch()?, frames, threads)?,
        "ui-retained" => {
            let mut batch = ui_batch()?;
            batch.retain();
            run_flat(mode, &batch, frames, threads)?
        }
        "flat" => run_flat(mode, &flat_batch()?, frames, threads)?,
        "grad" => run_flat(mode, &grad_batch()?, frames, threads)?,
        "mesh-dynamic" | "mesh-retained" => run_mesh(mode, frames, threads)?,
        "depth" => run_depth(frames, threads)?,
        "fallback" => run_flat(mode, &fallback_batch()?, frames, threads)?,
        _ => unreachable!("mode checked in main"),
    };
    Ok(())
}
