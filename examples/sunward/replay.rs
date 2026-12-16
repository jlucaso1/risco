//! Deterministic replay, kept apart from the interactive loop in
//! main.rs. Everything here runs only under `--replay`.

use super::sim::{Game, Phase};
use super::{LAYERS, Painter, Session, profile};
use risco::{DrawResult, Event};
use std::time::Instant;

pub(super) const REPLAY_WARMUP: usize = 30;
const REPLAY_MAX_FRAMES: usize = 1800;
// The fixed demo route. A win of any other length or shape is a
// different route and must not pass as this replay.
const EXPECTED_TOTAL: usize = 744;
// Total minus the cold frame minus warmup.
const EXPECTED_MEASURED: usize = EXPECTED_TOTAL - 1 - REPLAY_WARMUP;
const EXPECTED_HEARTS: u8 = 2;

fn route_complete(
    game: &Game,
    warmup_presented: usize,
    presented: usize,
    total: usize,
    resized: bool,
    early_close: bool,
    software: bool,
) -> bool {
    let outcome_met = game.phase == Phase::Won
        && game.hearts == EXPECTED_HEARTS
        && game.collected.iter().all(|&taken| taken)
        && total == EXPECTED_TOTAL;
    profile::is_complete(
        REPLAY_WARMUP,
        warmup_presented,
        EXPECTED_MEASURED,
        presented,
        resized || early_close || software,
        outcome_met,
    )
}

/// FNV-1a over the final simulation state. Identical route, backend or
/// revision must end in an identical state.
fn state_checksum(game: &Game) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    let mut mix = |bytes: &[u8]| {
        for &byte in bytes {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    mix(&[phase_parts(game.phase).0]);
    for value in game
        .pos
        .into_iter()
        .chain(game.foes.into_iter().flatten())
        .chain([
            game.facing,
            game.time,
            game.cooldown,
            game.dash,
            game.invulnerable,
        ])
    {
        mix(&value.to_bits().to_le_bytes());
    }
    for &taken in &game.collected {
        mix(&[u8::from(taken)]);
    }
    mix(&[game.hearts]);
    hash
}

fn phase_parts(phase: Phase) -> (u8, &'static str) {
    match phase {
        Phase::Ready => (0, "ready"),
        Phase::Playing => (1, "playing"),
        Phase::Paused => (2, "paused"),
        Phase::Won => (3, "won"),
        Phase::Lost => (4, "lost"),
    }
}

/// The first presented frame is the cold frame, outside warmup and
/// measured totals. Measured frames run to a terminal phase or the
/// frame cap. Buckets are simulation, scene build and present. A
/// frame sample is build plus present, so compositor pacing stays
/// outside it under `wait`. Returns whether the exact expected route
/// completed.
pub(super) fn replay(
    window: &mut risco::Window<'_>,
    renderer: &mut risco::Renderer<'_, LAYERS>,
    painter: &mut Painter,
) -> DrawResult<bool> {
    let mut session = Session::new();
    session.toggle();
    let renderer_name = profile::sanitize_renderer(renderer.name().to_str().unwrap_or("unknown"));
    let software = profile::is_software_renderer(&renderer_name);
    // Buckets in row order: sim, scene, build, present, frame, wait.
    let mut buckets: [profile::Samples; 6] =
        std::array::from_fn(|_| profile::Samples::with_capacity(REPLAY_MAX_FRAMES));
    let mut next = 0;
    let mut first_size = [0, 0];
    let mut resized = false;
    let mut early_close = false;
    let (mut cold_build_ns, mut cold_present_ns) = (0u128, 0u128);
    // Totals over every presented frame for the legacy summary line.
    let (mut build_total_ns, mut present_total_ns) = (0u128, 0u128);
    let (mut warmup_presented, mut presented, mut total) = (0usize, 0usize, 0usize);
    loop {
        let wait_start = Instant::now();
        let size = match window.wait()? {
            Event::Redraw { size, .. } => size,
            Event::Close => {
                early_close = true;
                break;
            }
            Event::Idle => continue,
        };
        let wait_ns = wait_start.elapsed().as_nanos();
        if total == 0 {
            first_size = size;
        } else if first_size != size {
            resized = true;
            break;
        }
        if total >= REPLAY_MAX_FRAMES {
            break;
        }
        let start = Instant::now();
        session.demo_frame(&mut next);
        let sim_ns = start.elapsed().as_nanos();
        let start = Instant::now();
        let scene_frame = painter.render(&session, size.map(|n| n as f32))?;
        let scene_ns = start.elapsed().as_nanos();
        let build_ns = sim_ns + scene_ns;
        let finished = session.game.phase != Phase::Playing;
        if !finished {
            window.request_frame()?;
        }
        let start = Instant::now();
        renderer.present(&scene_frame)?;
        let present_ns = start.elapsed().as_nanos();
        total += 1;
        build_total_ns += build_ns;
        present_total_ns += present_ns;
        if total == 1 {
            cold_build_ns = build_ns;
            cold_present_ns = present_ns;
        } else if warmup_presented < REPLAY_WARMUP {
            warmup_presented += 1;
        } else {
            presented += 1;
            for (bucket, value) in buckets.iter_mut().zip([
                sim_ns,
                scene_ns,
                build_ns,
                present_ns,
                build_ns + present_ns,
                wait_ns,
            ]) {
                bucket.push(value);
            }
        }
        if finished || total >= REPLAY_MAX_FRAMES {
            break;
        }
    }
    let game = session.game;
    let complete = route_complete(
        &game,
        warmup_presented,
        presented,
        total,
        resized,
        early_close,
        software,
    );
    let outcome = if complete {
        "won"
    } else if early_close {
        "early_close"
    } else if resized {
        "resized"
    } else if software {
        "software_rendering"
    } else if total >= REPLAY_MAX_FRAMES {
        "frame_cap"
    } else {
        "wrong_outcome"
    };
    let backend = if cfg!(feature = "vulkan") {
        "vulkan"
    } else {
        "opengl"
    };
    let mut row = format!(
        "sunward-replay-v1 renderer={backend} renderer_name={renderer_name} commit={} outcome={outcome} complete={} resized={} early_close={} software={} width={} height={} phase={} hearts={} shards={} warmup={REPLAY_WARMUP} warmup_presented={warmup_presented} presented={presented} frames_total={total} cold_build_ns={cold_build_ns} cold_present_ns={cold_present_ns}",
        profile::commit_id(),
        u8::from(complete),
        u8::from(resized),
        u8::from(early_close),
        u8::from(software),
        first_size[0],
        first_size[1],
        phase_parts(game.phase).1,
        game.hearts,
        game.collected.iter().filter(|&&taken| taken).count(),
    );
    for (prefix, samples) in ["sim", "scene", "build", "present", "frame", "wait"]
        .into_iter()
        .zip(&mut buckets)
    {
        profile::push_stats(&mut row, prefix, samples.stats());
    }
    let (rss_kib, hwm_kib) = profile::self_memory_kib().unwrap_or((0, 0));
    row.push_str(&format!(
        " rss_kib={rss_kib} hwm_kib={hwm_kib} mem_source={} state_checksum={:016x}",
        if rss_kib > 0 || hwm_kib > 0 {
            "proc_self_status"
        } else {
            "unavailable"
        },
        state_checksum(&game),
    ));
    if total > 0 {
        // Integer hundredths of a microsecond, same printed shape as
        // the original {:.2} means without linking float formatting.
        let hundredths = |ns_total: u128| (ns_total + (total as u128) * 5) / ((total as u128) * 10);
        println!(
            "Sunward {:?} {:?} frames={} hearts={} build_us={}.{:02} present_us={}.{:02}",
            renderer.name(),
            game.phase,
            total,
            game.hearts,
            hundredths(build_total_ns) / 100,
            hundredths(build_total_ns) % 100,
            hundredths(present_total_ns) / 100,
            hundredths(present_total_ns) % 100,
        );
    }
    println!("{row}");
    Ok(complete)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn won_game() -> Game {
        let mut game = Game::new();
        game.phase = Phase::Won;
        game.hearts = EXPECTED_HEARTS;
        game.collected = [true; 6];
        game
    }

    #[test]
    fn only_the_known_route_completes() {
        let game = won_game();
        let (w, m, t) = (REPLAY_WARMUP, EXPECTED_MEASURED, EXPECTED_TOTAL);
        assert!(route_complete(&game, w, m, t, false, false, false));
        // A win of the wrong length is a different route.
        for args in [
            (w, m - 1, t - 1, false, false, false),
            (w, m + 1, t + 1, false, false, false),
            (w - 1, m, t, false, false, false),
            (w, m, t, true, false, false),
            (w, m, t, false, true, false),
            (w, m, t, false, false, true),
        ] {
            let (warmup, presented, total, resized, close, software) = args;
            assert!(
                !route_complete(&game, warmup, presented, total, resized, close, software),
                "{args:?}"
            );
        }
        let mut variant = won_game();
        variant.hearts = 3;
        assert!(!route_complete(&variant, w, m, t, false, false, false));
        let mut variant = won_game();
        variant.collected[0] = false;
        assert!(!route_complete(&variant, w, m, t, false, false, false));
        let mut variant = won_game();
        variant.phase = Phase::Lost;
        assert!(!route_complete(&variant, w, m, t, false, false, false));
    }

    #[test]
    fn fixed_route_ends_in_the_expected_state() {
        let run = || {
            let mut session = Session::new();
            session.toggle();
            let mut next = 0;
            let mut total = 0;
            loop {
                session.demo_frame(&mut next);
                total += 1;
                if session.game.phase != Phase::Playing || total >= REPLAY_MAX_FRAMES {
                    break;
                }
            }
            (session.game, total)
        };
        let (game, total) = run();
        assert_eq!(total, EXPECTED_TOTAL);
        assert_eq!(game.hearts, EXPECTED_HEARTS);
        assert!(game.collected.iter().all(|&taken| taken));
        assert!(route_complete(
            &game,
            REPLAY_WARMUP,
            EXPECTED_MEASURED,
            total,
            false,
            false,
            false
        ));
        let (again, _) = run();
        assert_eq!(state_checksum(&game), state_checksum(&again));
        for changed in [
            Game {
                cooldown: game.cooldown + 1.,
                ..game
            },
            Game {
                dash: game.dash + 1.,
                ..game
            },
            Game {
                invulnerable: game.invulnerable + 1.,
                ..game
            },
        ] {
            assert_ne!(state_checksum(&game), state_checksum(&changed));
        }
    }
}
