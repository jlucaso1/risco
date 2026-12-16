#[path = "alloc_meter.rs"]
mod alloc_meter;

use std::hint::black_box;

use risco::{Batch, Color, DrawResult, Offscreen, Vertex};

const PALETTE: [Color; 4] = [
    [38, 54, 78, 255],
    [37, 168, 229, 255],
    [255, 193, 109, 255],
    [255, 134, 120, 255],
];
const CLEAR: Color = [9, 16, 33, 255];
const MODES: [&str; 5] = ["many", "visible", "tiny", "mixed", "resize"];
const SIZES: [(u32, u32); 5] = [(64, 48), (48, 64), (1, 1), (64, 48), (8, 8)];

fn hash_pixels(hash: u64, pixels: &[u8]) -> u64 {
    let mut hash = hash;
    for &byte in pixels {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// A retained 8,192 rectangle grid spread far past the target, in the
/// shape a scrolling many-cell view hands to one flat batch.
fn spread_batch() -> DrawResult<Batch> {
    let mut batch = Batch::default();
    batch.reserve_triangles(2 * 128 * 64)?;
    for row in 0..64 {
        for col in 0..128 {
            batch.rect(
                col as f32 * 36.,
                row as f32 * 36.,
                28.,
                28.,
                PALETTE[(col + row) % 4],
            )?;
        }
    }
    Ok(batch)
}

fn visible_batch() -> DrawResult<Batch> {
    let mut batch = Batch::default();
    batch.reserve_triangles(2 * 32 * 32)?;
    for row in 0..32 {
        for col in 0..32 {
            batch.rect(
                col as f32 * 25.,
                row as f32 * 16.,
                20.,
                12.,
                PALETTE[(col * 3 + row) % 4],
            )?;
        }
    }
    Ok(batch)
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

fn draw(target: &mut Offscreen, batch: &Batch, hash: &mut u64) {
    target.clear(CLEAR);
    target.draw_batch(batch);
    black_box(target.pixels());
    *hash = hash_pixels(*hash, target.pixels());
}

fn scene(mode: &str) -> DrawResult<(Batch, Offscreen)> {
    Ok(match mode {
        "many" => (spread_batch()?, Offscreen::new(800, 520)?),
        "visible" => (visible_batch()?, Offscreen::new(800, 520)?),
        "tiny" => (spread_batch()?, Offscreen::new(8, 8)?),
        "mixed" => (mixed_batch()?, Offscreen::new(64, 48)?),
        _ => unreachable!("mode checked in main"),
    })
}

fn run(mode: &str, iterations: usize) -> DrawResult<u64> {
    let mut hash = 0xcbf2_9ce4_8422_2325;
    if mode == "resize" {
        let batch = spread_batch()?;
        let mut target = Offscreen::new(SIZES[0].0, SIZES[0].1)?;
        for &(width, height) in &SIZES {
            target.resize(width, height)?;
            draw(&mut target, &batch, &mut hash);
        }
        alloc_meter::reset_cost();
        for i in 0..iterations {
            let (width, height) = SIZES[i % SIZES.len()];
            target.resize(width, height)?;
            draw(&mut target, &batch, &mut hash);
        }
        return Ok(hash);
    }
    let (batch, mut target) = scene(mode)?;
    for _ in 0..(iterations / 20).max(1) {
        draw(&mut target, &batch, &mut hash);
    }
    alloc_meter::reset_cost();
    let repeat = if mode == "tiny" {
        iterations
            .checked_mul(10)
            .ok_or(risco::Error::CapacityOverflow)?
    } else {
        iterations
    };
    for _ in 0..repeat {
        draw(&mut target, &batch, &mut hash);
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
            if iterations == 0 || (mode == "tiny" && iterations.checked_mul(10).is_none()) {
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
