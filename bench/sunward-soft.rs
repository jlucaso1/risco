#[path = "../examples/sunward/art.rs"]
mod art;
#[path = "../examples/sunward/session.rs"]
mod session;
#[path = "../examples/sunward/sim.rs"]
mod sim;
#[path = "../examples/sunward/ui.rs"]
mod ui;

#[path = "alloc_meter.rs"]
mod alloc_meter;
#[allow(dead_code)]
#[path = "profile.rs"]
mod profile;

use session::{Painter, Session};
use sim::Phase;
use std::hint::black_box;
use std::time::Instant;

const SIZE: [f32; 2] = [1152., 720.];
const MAX_ROUTE: usize = 1800;

fn usage() -> ! {
    eprintln!("usage: sunward-soft-bench [threads] [cycles] [max_frames] [only_layer]");
    std::process::exit(2);
}

/// One full demo route on a fresh session. Frame phases time the
/// simulation step, the scene build (`Painter::render`) and the
/// draw (`draw_composition`) apart. The pixel hash folds only
/// sampled frames (every 60th and the last), so it never hides
/// inside the draw numbers.
fn route(
    painter: &mut Painter,
    target: &mut risco::Offscreen,
    max_frames: usize,
    only: Option<usize>,
    hash: &mut u64,
) -> (usize, u128, u128, u128) {
    let mut session = Session::new();
    session.toggle();
    let mut next = 0usize;
    let (mut sim_ns, mut scene_ns, mut draw_ns) = (0u128, 0u128, 0u128);
    let mut frames = 0usize;
    loop {
        let start = Instant::now();
        session.demo_frame(&mut next);
        sim_ns += start.elapsed().as_nanos();
        let start = Instant::now();
        let frame = painter.render(&session, SIZE).unwrap();
        scene_ns += start.elapsed().as_nanos();
        let start = Instant::now();
        match only {
            Some(index) => {
                let mut layers = frame.layers;
                for (slot, layer) in layers.iter_mut().enumerate() {
                    if slot != index {
                        *layer = risco::Layer::Empty;
                    }
                }
                target
                    .draw_composition(&risco::Composition {
                        clear: frame.clear,
                        camera: frame.camera,
                        layers,
                    })
                    .unwrap();
            }
            None => target.draw_composition(&frame).unwrap(),
        }
        draw_ns += start.elapsed().as_nanos();
        frames += 1;
        let done = session.game.phase != Phase::Playing;
        if done || frames % 60 == 0 || frames >= max_frames {
            let hs = Instant::now();
            black_box(target.pixels());
            profile::fnv1a_update(hash, target.pixels());
            let _ = hs.elapsed();
        }
        if done || frames >= max_frames {
            break;
        }
    }
    (frames, sim_ns, scene_ns, draw_ns)
}

fn main() -> risco::DrawResult {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (threads, cycles, max_frames, only) = match args.as_slice() {
        [] => (8usize, 3usize, MAX_ROUTE, None),
        [t] => (t.parse().unwrap_or(0), 3, MAX_ROUTE, None),
        [t, c] => (
            t.parse().unwrap_or(0),
            c.parse().unwrap_or(0),
            MAX_ROUTE,
            None,
        ),
        [t, c, m] => (
            t.parse().unwrap_or(0),
            c.parse().unwrap_or(0),
            m.parse().unwrap_or(0),
            None,
        ),
        [t, c, m, o] => (
            t.parse().unwrap_or(0),
            c.parse().unwrap_or(0),
            m.parse().unwrap_or(0),
            o.parse::<usize>().ok(),
        ),
        _ => usage(),
    };
    if threads == 0 || cycles == 0 || max_frames == 0 {
        usage();
    }
    let mut painter = Painter::new()?;
    {
        let session = Session::new();
        let _ = painter.render(&session, SIZE)?;
        println!(
            "tris land={} rock={}x{} drone={}x{} crystal={}x{} sky={} sky_fx={} actors={} hud_panel={} hud_dynamic={}",
            painter.world.land.indices().len() / 3,
            painter.world.rock.indices().len() / 3,
            painter.world.rocks.len(),
            painter.world.drone.indices().len() / 3,
            painter.world.drones.len(),
            painter.world.crystal.indices().len() / 3,
            painter.world.crystals.len(),
            painter.world.sky.vertices().len() / 3,
            painter.world.sky_fx.vertices().len() / 3,
            painter.world.actors.vertices().len() / 3,
            painter.hud.panel.vertices().len() / 3,
            painter.hud.dynamic.vertices().len() / 3,
        );
    }
    let mut target = risco::Offscreen::new(SIZE[0] as u32, SIZE[1] as u32)?;
    target.set_threads(threads);
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    // Cold route warms retained plans, scratch capacity and the pool.
    let (cold, _, _, _) = route(&mut painter, &mut target, max_frames, only, &mut hash);
    alloc_meter::reset_cost();
    let (mut frames, mut sim_ns, mut scene_ns, mut draw_ns) = (0usize, 0u128, 0u128, 0u128);
    for _ in 0..cycles {
        let (n, s, b, d) = route(&mut painter, &mut target, max_frames, only, &mut hash);
        frames += n;
        sim_ns += s;
        scene_ns += b;
        draw_ns += d;
    }
    let (calls, bytes) = alloc_meter::cost();
    let ms = |ns: u128| ns as f64 / frames as f64 / 1e6;
    println!(
        "mode=sunward-soft threads={} cycles={} only={} cold_frames={cold} frames={frames} fnv={hash:016x} sim_ms={:.3} scene_ms={:.3} draw_ms={:.3} frame_ms={:.3} alloc_calls={calls} alloc_bytes={bytes}",
        target.threads(),
        cycles,
        only.map_or_else(|| "-".to_owned(), |index| index.to_string()),
        ms(sim_ns),
        ms(scene_ns),
        ms(draw_ns),
        ms(sim_ns + scene_ns + draw_ns),
    );
    Ok(())
}
