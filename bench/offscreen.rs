#[path = "alloc_meter.rs"]
mod alloc_meter;
#[allow(dead_code)]
#[path = "profile.rs"]
mod profile;

use std::hint::black_box;

use risco::{Batch, Color, DrawResult, Offscreen, Vertex};

const PALETTE: [Color; 4] = [
    [38, 54, 78, 255],
    [37, 168, 229, 255],
    [255, 193, 109, 255],
    [255, 134, 120, 255],
];
const CLEAR: Color = [9, 16, 33, 255];
const MODES: [&str; 15] = [
    "many",
    "visible",
    "tiny",
    "mixed",
    "resize",
    "many-direct",
    "visible-direct",
    "tiny-direct",
    "clipped",
    "clipped-direct",
    "dots",
    "dots-direct",
    "gradient",
    "circles",
    "gradient-y",
];
const SIZES: [(u32, u32); 5] = [(64, 48), (48, 64), (1, 1), (64, 48), (8, 8)];

type RgbRect = (i32, i32, u32, u32, [u8; 3]);

fn rgb(color: Color) -> [u8; 3] {
    [color[0], color[1], color[2]]
}

fn grid(
    rows: usize,
    cols: usize,
    step_x: i32,
    step_y: i32,
    width: u32,
    height: u32,
    color: impl Fn(usize, usize) -> [u8; 3],
) -> Vec<RgbRect> {
    let mut rects = Vec::with_capacity(rows * cols);
    for row in 0..rows {
        for col in 0..cols {
            rects.push((
                col as i32 * step_x,
                row as i32 * step_y,
                width,
                height,
                color(col, row),
            ));
        }
    }
    rects
}

/// A retained 8,192 rectangle grid spread far past the target, in the
/// shape a scrolling many-cell view hands to one flat batch.
fn spread_rects() -> Vec<RgbRect> {
    grid(64, 128, 36, 36, 28, 28, |col, row| {
        rgb(PALETTE[(col + row) % 4])
    })
}

fn visible_rects() -> Vec<RgbRect> {
    grid(32, 32, 25, 16, 20, 12, |col, row| {
        rgb(PALETTE[(col * 3 + row) % 4])
    })
}

fn clipped_rects() -> Vec<RgbRect> {
    let mut seed = 13u64;
    let mut next = || {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        (seed >> 32) as u32
    };
    (0..2048)
        .map(|_| {
            (
                (next() % 1100) as i32 - 150,
                (next() % 850) as i32 - 160,
                next() % 40,
                next() % 40,
                [next() as u8, next() as u8, next() as u8],
            )
        })
        .collect()
}

fn dots_rects() -> Vec<RgbRect> {
    (0..1024)
        .map(|i| (i % 512, i / 2, 2, 2, [1, 3, 5]))
        .collect()
}

fn batch_from_rects(rects: &[RgbRect]) -> DrawResult<Batch> {
    let mut batch = Batch::default();
    batch.reserve_triangles(2 * rects.len())?;
    for &(x, y, width, height, color) in rects {
        batch.rect(
            x as f32,
            y as f32,
            width as f32,
            height as f32,
            [color[0], color[1], color[2], 255],
        )?;
    }
    Ok(batch)
}

enum Draw {
    Batch(Batch),
    Rects(Vec<RgbRect>),
}

fn draw_frame(target: &mut Offscreen, draw: &Draw, hash: &mut u64) {
    target.clear(CLEAR);
    match draw {
        Draw::Batch(batch) => target.draw_batch(batch),
        Draw::Rects(rects) => {
            for &(x, y, width, height, color) in rects {
                target.fill_rgb_rect(x, y, width, height, color);
            }
        }
    }
    black_box(target.pixels());
    profile::fnv1a_update(hash, target.pixels());
}

/// The rectangle deck named by a base mode. Batch and direct runs
/// draw the same deck in the same order into the same target size.
fn deck(base: &str) -> Vec<RgbRect> {
    match base {
        "many" | "tiny" => spread_rects(),
        "visible" => visible_rects(),
        "clipped" => clipped_rects(),
        "dots" => dots_rects(),
        _ => unreachable!("mode checked in main"),
    }
}

fn workload(base: &str, direct: bool) -> DrawResult<Draw> {
    if direct {
        Ok(Draw::Rects(deck(base)))
    } else {
        match base {
            "gradient" => gradient_batch().map(Draw::Batch),
            "gradient-y" => gradient_y_batch().map(Draw::Batch),
            "circles" => circles_batch().map(Draw::Batch),
            _ => batch_from_rects(&deck(base)).map(Draw::Batch),
        }
    }
}

/// Eight full-width bands, each a three-stop horizontal gradient
/// drawn as two vertex-colored quads. Vertices follow the order
/// `Batch::rect` emits so the rect-span path sees the same pairs.
fn gradient_batch() -> DrawResult<Batch> {
    const STOPS: [(Color, Color, Color); 8] = [
        ([9, 16, 33, 255], [37, 168, 229, 255], [9, 16, 33, 255]),
        ([38, 54, 78, 255], [255, 193, 109, 255], [38, 54, 78, 255]),
        ([9, 16, 33, 255], [255, 134, 120, 255], [37, 168, 229, 255]),
        ([255, 193, 109, 255], [38, 54, 78, 255], [9, 16, 33, 255]),
        ([37, 168, 229, 255], [9, 16, 33, 255], [255, 134, 120, 255]),
        ([9, 16, 33, 255], [38, 54, 78, 255], [255, 193, 109, 255]),
        ([255, 134, 120, 255], [37, 168, 229, 255], [9, 16, 33, 255]),
        ([38, 54, 78, 255], [9, 16, 33, 255], [255, 193, 109, 255]),
    ];
    let vertex = |x, y, color| Vertex::new([x, y, 0.], color);
    let mut batch = Batch::default();
    batch.reserve_triangles(32)?;
    for (band, &(left, mid, right)) in STOPS.iter().enumerate() {
        let y = (band * 65) as f32;
        let bottom = y + 65.;
        for (x0, x1, c0, c1) in [(0., 400., left, mid), (400., 800., mid, right)] {
            let a = vertex(x0, y, c0);
            let b = vertex(x1, y, c1);
            let c = vertex(x1, bottom, c1);
            let d = vertex(x0, bottom, c0);
            batch.triangle([a, b, c])?;
            batch.triangle([a, c, d])?;
        }
    }
    Ok(batch)
}

/// Eight full-height stripes, each a three-stop vertical gradient
/// drawn as two vertex-colored quads stacked along the stripe.
/// Vertices follow the order `Batch::rect` emits so the rect-span
/// path sees the same pairs.
fn gradient_y_batch() -> DrawResult<Batch> {
    const STOPS: [(Color, Color, Color); 8] = [
        ([9, 16, 33, 255], [37, 168, 229, 255], [9, 16, 33, 255]),
        ([38, 54, 78, 255], [255, 193, 109, 255], [38, 54, 78, 255]),
        ([9, 16, 33, 255], [255, 134, 120, 255], [37, 168, 229, 255]),
        ([255, 193, 109, 255], [38, 54, 78, 255], [9, 16, 33, 255]),
        ([37, 168, 229, 255], [9, 16, 33, 255], [255, 134, 120, 255]),
        ([9, 16, 33, 255], [38, 54, 78, 255], [255, 193, 109, 255]),
        ([255, 134, 120, 255], [37, 168, 229, 255], [9, 16, 33, 255]),
        ([38, 54, 78, 255], [9, 16, 33, 255], [255, 193, 109, 255]),
    ];
    let vertex = |x, y, color| Vertex::new([x, y, 0.], color);
    let mut batch = Batch::default();
    batch.reserve_triangles(32)?;
    for (stripe, &(top, mid, bottom)) in STOPS.iter().enumerate() {
        let x0 = (stripe * 100) as f32;
        let x1 = x0 + 100.;
        for (y0, y1, c0, c1) in [(0., 260., top, mid), (260., 520., mid, bottom)] {
            let a = vertex(x0, y0, c0);
            let b = vertex(x1, y0, c0);
            let c = vertex(x1, y1, c1);
            let d = vertex(x0, y1, c1);
            batch.triangle([a, b, c])?;
            batch.triangle([a, c, d])?;
        }
    }
    Ok(batch)
}

/// A 32 by 32 grid of radius 6 circles, each a 24-segment fan in
/// one opaque color. This is the small-triangle end of the
/// rasterizer, where per-triangle setup dominates per-pixel work.
fn circles_batch() -> DrawResult<Batch> {
    let vertex = |x, y, color| Vertex::new([x, y, 0.], color);
    let mut batch = Batch::default();
    batch.reserve_triangles(32 * 32 * 24)?;
    for row in 0..32 {
        for col in 0..32 {
            let cx = 12.5 + col as f32 * 25.;
            let cy = 8.125 + row as f32 * 16.25;
            let color = PALETTE[(col + row) % PALETTE.len()];
            let center = vertex(cx, cy, color);
            let rim = |i: usize| {
                let angle = (i as f64 * core::f64::consts::TAU / 24.) as f32;
                vertex(cx + 6. * angle.cos(), cy + 6. * angle.sin(), color)
            };
            for i in 0..24 {
                batch.triangle([center, rim(i), rim(i + 1)])?;
            }
        }
    }
    Ok(batch)
}

fn target_size(base: &str) -> (u32, u32) {
    match base {
        "tiny" => (8, 8),
        "mixed" => (64, 48),
        _ => (800, 520),
    }
}

/// Split a mode name into its base workload and its draw path.
fn parse_mode(mode: &str) -> (&str, bool) {
    match mode.strip_suffix("-direct") {
        Some(base) => (base, true),
        None => (mode, false),
    }
}

fn mixed_batch() -> DrawResult<Batch> {
    let mut batch = Batch::default();
    batch.reserve_triangles(64)?;
    let red: Color = [255, 0, 0, 255];
    for rect in [
        risco::Rect::new(-2., -1., 1.5, 50.),
        risco::Rect::new(-1., -1., 1.25, 50.),
        risco::Rect::new(63.6, -1., 4., 50.),
        risco::Rect::new(0.5, 0., 9., 48.),
        risco::Rect::new(59.5, 0., 9., 48.),
        risco::Rect::new(-1., 47.6, 66., 4.),
        risco::Rect::new(-1., -1., 66., 0.75),
    ] {
        batch.rect(
            rect.origin.x,
            rect.origin.y,
            rect.size.width,
            rect.size.height,
            [200, 40, 90, 128],
        )?;
    }
    let vertex = |x, y, z, color| Vertex::new([x, y, z], color);
    // Hostile extents, a non-finite vertex, Z crossings and full Z misses.
    batch.triangle([
        vertex(-1e30, -1e30, 0., [0, 255, 0, 255]),
        vertex(1e30, -1e30, 0., [0, 255, 0, 255]),
        vertex(0., 1e30, 0., [0, 255, 0, 255]),
    ])?;
    batch.triangle([
        vertex(f32::NAN, 0., 0., red),
        vertex(64., 0., 0., red),
        vertex(0., 48., 0., red),
    ])?;
    batch.triangle([
        vertex(0., 0., 0., red),
        vertex(64., 0., 2., red),
        vertex(0., 48., 0., red),
    ])?;
    batch.triangle([
        vertex(0., 0., 2., red),
        vertex(64., 0., 2., red),
        vertex(0., 48., 2., red),
    ])?;
    batch.triangle([
        vertex(0., 0., -2., red),
        vertex(64., 0., -2., red),
        vertex(0., 48., -2., red),
    ])?;
    batch.triangle([
        vertex(19., -7., 1.5, [26, 51, 18, 255]),
        vertex(10., 24., -1.5, [26, 51, 18, 255]),
        vertex(14.5, 8.5, 1.5, [26, 51, 18, 255]),
    ])?;
    Ok(batch)
}

fn run(mode: &str, iterations: usize) -> DrawResult<u64> {
    let mut hash = 0xcbf2_9ce4_8422_2325;
    let (base, direct) = parse_mode(mode);
    if base == "resize" {
        let draw = Draw::Batch(batch_from_rects(&spread_rects())?);
        let mut target = Offscreen::new(SIZES[0].0, SIZES[0].1)?;
        for &(width, height) in &SIZES {
            target.resize(width, height)?;
            draw_frame(&mut target, &draw, &mut hash);
        }
        alloc_meter::reset_cost();
        for i in 0..iterations {
            let (width, height) = SIZES[i % SIZES.len()];
            target.resize(width, height)?;
            draw_frame(&mut target, &draw, &mut hash);
        }
        return Ok(hash);
    }
    let draw = if base == "mixed" {
        Draw::Batch(mixed_batch()?)
    } else {
        workload(base, direct)?
    };
    let (width, height) = target_size(base);
    let mut target = Offscreen::new(width, height)?;
    for _ in 0..(iterations / 20).max(1) {
        draw_frame(&mut target, &draw, &mut hash);
    }
    alloc_meter::reset_cost();
    let repeat = if base == "tiny" {
        iterations
            .checked_mul(10)
            .ok_or(risco::Error::CapacityOverflow)?
    } else {
        iterations
    };
    for _ in 0..repeat {
        draw_frame(&mut target, &draw, &mut hash);
    }
    Ok(hash)
}

fn usage() -> ! {
    eprintln!("usage: offscreen-bench <{}> [iterations]", MODES.join("|"));
    std::process::exit(2);
}

fn main() -> DrawResult {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (mode, iterations) = match args.as_slice() {
        [] => (MODES[0], 200),
        [mode] if MODES.contains(&mode.as_str()) => (mode.as_str(), 200),
        [mode, count] if MODES.contains(&mode.as_str()) => {
            let iterations = count.parse::<usize>().unwrap_or(0);
            if iterations == 0
                || (parse_mode(mode).0 == "tiny" && iterations.checked_mul(10).is_none())
            {
                usage();
            }
            (mode.as_str(), iterations)
        }
        _ => usage(),
    };
    let hash = run(mode, iterations)?;
    let (calls, bytes) = alloc_meter::cost();
    println!(
        "mode={mode} iters={iterations} fnv={hash:016x} alloc_calls={calls} alloc_bytes={bytes}"
    );
    Ok(())
}
