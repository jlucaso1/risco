#![cfg_attr(windows, windows_subsystem = "windows")]

mod art;
mod session;
mod sim;
mod ui;

use risco::{
    Composition, DrawResult, Event, INPUT_QUEUE_CAPACITY, InputEvent, Pacing, Window,
    WindowOptions, with_window_options,
};
#[cfg(all(feature = "soft", feature = "soft-present"))]
use risco::{Offscreen, SoftState, SurfaceMut, with_cpu_window_options};
use session::{LAYERS, Painter, Session, VisualKey};
use sim::Phase;
use std::time::Instant;

/// Shared play loop for both presentation routes. The presenter
/// is generic so each route monomorphizes its own copy and the
/// scene and input code exists once.
fn play<P>(window: &mut Window<'_>, mut present: P) -> DrawResult<()>
where
    P: FnMut(&mut Window<'_>, &Composition<'_, LAYERS>, [f32; 2]) -> DrawResult<()>,
{
    let mut session = Session::new();
    let mut painter = Painter::new()?;
    let mut events = [InputEvent::Reset; INPUT_QUEUE_CAPACITY];
    let mut last = Instant::now();
    let mut presented: Option<VisualKey> = None;
    while let Event::Redraw { size, .. } = window.wait()? {
        let size = size.map(|d| d as f32);
        let now = Instant::now();
        let dt = now.duration_since(last).as_secs_f64();
        last = now;
        let was_playing = session.game.phase == Phase::Playing;
        for &event in window.drain_input(&mut events) {
            session.input(event, size);
        }
        if was_playing {
            session.advance(dt);
        }
        // Pointer motion wakes the loop on every batch, paused or
        // not. Present only when the capture differs from the frame
        // on screen, or while playing, where the simulation moves
        // on its own and the frame callback paces the loop. A
        // skipped redraw requests nothing, so the next wait blocks
        // until input, a resize or another wake.
        let key = session.visual_key(size);
        let playing = session.game.phase == Phase::Playing;
        if playing || presented.as_ref() != Some(&key) {
            let frame = painter.render(&session, size)?;
            if playing {
                window.request_frame()?;
            }
            present(window, &frame, size)?;
            presented = Some(key);
        }
    }
    Ok(())
}

fn run(pacing: Pacing) -> DrawResult<()> {
    let mut options = WindowOptions::new(c"Sunward | Risco", [1152, 720]);
    options.pacing = pacing;
    with_window_options::<LAYERS, _>(options, |window, renderer| {
        play(window, |_window, frame, _size| renderer.present(frame))
    })
}

/// CPU presentation route. No Vulkan device is created. When
/// the window system advertises a presentation buffer in the
/// rasterizer byte order, each frame renders straight into that
/// buffer through a borrowed surface over one kept drawing
/// state, and presents it with no copy at all. Otherwise the
/// fallback renders into an `Offscreen` and presents its stored
/// premultiplied pixels through the copied route. Both routes
/// split draws over row strips on the available cores (at most
/// sixteen), and the output bytes are the same either way.
/// Stats print every 300 frames so a terminal run reports fps
/// and a frame hash.
#[cfg(all(feature = "soft", feature = "soft-present"))]
fn run_soft(pacing: Pacing) -> DrawResult<()> {
    let mut options = WindowOptions::new(c"Sunward | Risco (soft)", [1152, 720]);
    options.pacing = pacing;
    with_cpu_window_options(options, |window| {
        // Split soft draws over row strips on every available
        // core, capped at sixteen. Past the physical cores the
        // extra strips still measured faster on this scene
        // (dynamic chunks settle dense bands on whoever frees
        // up first), while the full logical count measured
        // slower, so sixteen is the measured-balanced cap. The
        // output bytes are the same as the single-thread path.
        #[cfg(feature = "std")]
        let threads = std::thread::available_parallelism().map_or(1, |count| count.get().min(16));
        let mut state = SoftState::new();
        #[cfg(feature = "std")]
        state.set_threads(threads);
        let mut target: Option<Offscreen> = None;
        let mut frames = 0u64;
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        let mut marked = Instant::now();
        play(window, |window, frame, size| {
            let (width, height) = (size[0].max(1.) as u32, size[1].max(1.) as u32);
            // Hash only the reported frame. Hashing every frame
            // would tax the presenter the stats are meant to
            // measure.
            let reported = (frames + 1) % 300 == 0;
            match window.begin_cpu_frame(width, height)? {
                Some(mut cpu) => {
                    {
                        let stride = cpu.stride();
                        let mut surface = SurfaceMut::new_with_state(
                            &mut state,
                            cpu.pixels(),
                            width,
                            height,
                            stride,
                        )?;
                        surface.draw_composition(frame)?;
                    }
                    if reported {
                        hash = 0xcbf2_9ce4_8422_2325;
                        for &byte in cpu.pixels().iter() {
                            hash ^= u64::from(byte);
                            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
                        }
                    }
                    cpu.present()?;
                }
                None => {
                    let target = match target.as_mut() {
                        Some(target) => target,
                        None => {
                            let mut created = Offscreen::new(width, height)?;
                            #[cfg(feature = "std")]
                            created.set_threads(threads);
                            target.insert(created)
                        }
                    };
                    if target.width() != width || target.height() != height {
                        target.resize(width, height)?;
                    }
                    target.draw_composition(frame)?;
                    // The offscreen stores premultiplied bytes
                    // already, so presenting needs no straight
                    // conversion pass.
                    window.present_premultiplied(target.pixels(), width, height)?;
                    if reported {
                        hash = 0xcbf2_9ce4_8422_2325;
                        for &byte in target.pixels() {
                            hash ^= u64::from(byte);
                            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
                        }
                    }
                }
            }
            frames += 1;
            if reported {
                let secs = marked.elapsed().as_secs_f64();
                eprintln!(
                    "sunward soft frames={frames} fps={:.1} fnv={hash:016x}",
                    300. / secs
                );
                marked = Instant::now();
            }
            Ok(())
        })
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Options {
    soft: bool,
    pacing: Pacing,
}

fn parse_args(args: impl Iterator<Item = String>) -> Result<Options, String> {
    let usage = || "Usage: sunward [--soft] [--unlocked]".to_string();
    let mut options = Options {
        soft: false,
        pacing: Pacing::Compositor,
    };
    for arg in args {
        match arg.as_str() {
            "--soft" => options.soft = true,
            "--unlocked" => options.pacing = Pacing::Unlocked,
            _ => return Err(usage()),
        }
    }
    Ok(options)
}

fn main() -> DrawResult {
    let options = match parse_args(std::env::args().skip(1)) {
        Ok(options) => options,
        Err(message) => {
            eprintln!("{message}");
            std::process::exit(2);
        }
    };
    if options.soft {
        #[cfg(all(feature = "soft", feature = "soft-present"))]
        return run_soft(options.pacing);
        #[cfg(not(all(feature = "soft", feature = "soft-present")))]
        {
            eprintln!(
                "--soft needs the soft and soft-present features (build with --features soft,soft-present)"
            );
            std::process::exit(2);
        }
    }
    run(options.pacing)
}

#[cfg(test)]
#[path = "../../bench/alloc_meter.rs"]
mod alloc_meter;
#[cfg(test)]
mod tests {
    use super::*;
    use risco::{Key, Layer, PointerAxis, PointerButton};
    use sim::Game;
    const SIZE: [f32; 2] = [1152., 720.];

    include!("../shared/events.rs");

    #[test]
    fn arguments_default_to_the_gpu_compositor_paced_route() {
        let none = parse_args([].into_iter()).unwrap();
        assert_eq!(
            none,
            Options {
                soft: false,
                pacing: Pacing::Compositor
            }
        );
        let unlocked = parse_args(["--unlocked"].into_iter().map(String::from)).unwrap();
        assert_eq!(unlocked.pacing, Pacing::Unlocked);
        assert!(!unlocked.soft);
        let both = parse_args(["--soft", "--unlocked"].into_iter().map(String::from)).unwrap();
        assert_eq!(
            both,
            Options {
                soft: true,
                pacing: Pacing::Unlocked
            }
        );
        for bad in [&["--bogus"][..], &["--soft", "--bogus"][..], &["-h"][..]] {
            assert!(
                parse_args(bad.iter().map(|arg| arg.to_string())).is_err(),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn pointer_camera_and_focus_follow_the_window() {
        let mut s = Session::new();
        s.input(enter([576., 599.]), SIZE);
        s.input(button(PointerButton::LEFT, true), SIZE);
        assert_eq!(s.game.phase, Phase::Playing);
        s.input(button(PointerButton::RIGHT, true), SIZE);
        s.input(motion([726., 699.]), SIZE);
        assert!(s.camera.yaw < 0. && s.camera.pitch > 0.25);
        let yaw = s.camera.yaw;
        s.input(InputEvent::PointerLeave, SIZE);
        s.input(enter([800., 600.]), SIZE);
        s.input(motion([810., 603.]), SIZE);
        assert_eq!(s.camera.yaw, yaw);
        s.input(axis(PointerAxis::VERTICAL, -999.), SIZE);
        assert_eq!(s.camera.distance, 4.8);
        s.input(key(Key::W, true), SIZE);
        s.input(button(PointerButton::LEFT, true), SIZE);
        s.advance(1. / 60.);
        assert!(s.game.pos[0] > 0. && s.game.dash > 0.);
        s.input(InputEvent::KeyboardLeave, SIZE);
        let paused = s.game;
        assert_eq!(paused.phase, Phase::Paused);
        s.advance(10.);
        assert_eq!(s.game, paused);
        s.input(key(Key::P, true), SIZE);
        assert_eq!(s.controls.keys, [false; 6]);
        s.input(InputEvent::Reset, SIZE);
        assert_eq!(s.game.phase, Phase::Paused);
    }

    #[test]
    fn fixed_ticks_do_not_depend_on_redraw_frequency() {
        let run = |hz| {
            let mut s = Session::new();
            s.toggle();
            s.input(key(Key::W, true), SIZE);
            for _ in 0..hz {
                s.advance(1. / hz as f64);
            }
            s.game
        };
        assert_eq!(run(30), run(60));
        assert_eq!(run(60), run(120));
        let mut s = Session::new();
        s.toggle();
        s.advance(200.);
        assert!(s.game.time < 0.101);
    }

    fn paused() -> Session {
        let mut s = Session::new();
        s.toggle();
        s.toggle();
        s
    }

    #[test]
    fn paused_motion_away_from_the_button_needs_no_frame() {
        let mut s = paused();
        s.input(enter([100., 100.]), SIZE);
        let shown = s.visual_key(SIZE);
        for batch in 0..5 {
            for i in 0..20 {
                let x = 120. + (batch * 20 + i) as f32 * 2.;
                s.input(motion([x, 100.]), SIZE);
            }
            assert_eq!(s.visual_key(SIZE), shown, "batch {batch}");
        }
    }

    #[test]
    fn paused_motion_over_the_button_needs_a_frame() {
        let mut s = paused();
        s.input(enter([100., 100.]), SIZE);
        let shown = s.visual_key(SIZE);
        s.input(motion([576., 595.]), SIZE);
        let hovered = s.visual_key(SIZE);
        assert_ne!(hovered, shown);
        // Moving inside the button keeps the same hover color.
        for position in [[550., 590.], [600., 600.], [500., 580.]] {
            s.input(motion(position), SIZE);
            assert_eq!(s.visual_key(SIZE), hovered, "{position:?}");
        }
        s.input(motion([100., 100.]), SIZE);
        assert_eq!(s.visual_key(SIZE), shown);
        s.input(InputEvent::PointerLeave, SIZE);
        assert_eq!(s.visual_key(SIZE), shown);
        // Leaving while over the button restores the plain color.
        s.input(enter([576., 595.]), SIZE);
        assert_eq!(s.visual_key(SIZE), hovered);
        s.input(InputEvent::PointerLeave, SIZE);
        assert_eq!(s.visual_key(SIZE), shown);
    }

    #[test]
    fn paused_wheel_needs_no_frame_but_resume_and_resize_do() {
        let mut s = paused();
        s.input(enter([100., 100.]), SIZE);
        let shown = s.visual_key(SIZE);
        s.input(axis(PointerAxis::VERTICAL, 5.), SIZE);
        assert_eq!(s.visual_key(SIZE), shown);
        assert_ne!(s.visual_key([800., 600.]), shown);
        s.input(key(Key::P, true), SIZE);
        assert_eq!(s.game.phase, Phase::Playing);
        assert_ne!(s.visual_key(SIZE), shown);
    }

    #[test]
    fn playing_drag_look_and_advance_need_frames() {
        let mut s = Session::new();
        s.toggle();
        s.input(enter([576., 360.]), SIZE);
        s.input(button(PointerButton::RIGHT, true), SIZE);
        let mut last = s.visual_key(SIZE);
        for i in 0..10 {
            let x = 576. + (i % 2) as f32 * 40. + 40.;
            s.input(motion([x, 360.]), SIZE);
            let key = s.visual_key(SIZE);
            assert_ne!(key, last, "drag motion {i}");
            last = key;
        }
        for cycle in 0..5 {
            s.advance(1. / 60.);
            let key = s.visual_key(SIZE);
            assert_ne!(key, last, "advance cycle {cycle}");
            last = key;
        }
    }

    #[test]
    fn one_batch_of_motions_decides_on_the_last_position() {
        let mut s = paused();
        s.input(enter([100., 100.]), SIZE);
        let shown = s.visual_key(SIZE);
        // Crossing the button and ending outside it nets to the
        // frame already on screen, however many motions the batch
        // carried.
        for i in 0..1000 {
            s.input(motion([i as f32 * 1.152, 595.]), SIZE);
        }
        assert_eq!(s.visual_key(SIZE), shown);
        for i in 0..1000 {
            s.input(motion([i as f32 * 0.576, 595.]), SIZE);
        }
        assert_ne!(s.visual_key(SIZE), shown);
    }

    #[test]
    fn sky_is_a_backdrop_behind_actors_and_hud() -> DrawResult {
        // The backdrop only skips covered pixels while it sits
        // after the opaque world layers, and actors and HUD only
        // stay over the sky while they follow it.
        let mut painter = Painter::new()?;
        let session = Session::new();
        let frame = painter.render(&session, SIZE)?;
        assert!(matches!(frame.layers[0], Layer::IndexedWorld(..)));
        assert!(matches!(frame.layers[4], Layer::Backdrop(_)));
        assert!(matches!(frame.layers[5], Layer::Backdrop(_)));
        assert!(matches!(frame.layers[6], Layer::WorldView(..)));
        assert!(matches!(frame.layers[7], Layer::Flat(_)));
        assert!(matches!(frame.layers[8], Layer::Flat(_)));
        Ok(())
    }

    #[test]
    fn replay_reuses_geometry_after_warmup() -> DrawResult {
        let mut painter = Painter::new()?;
        let route = |painter: &mut Painter| -> DrawResult<Game> {
            let mut session = Session::new();
            let mut next = 0;
            session.toggle();
            for _ in 0..1800 {
                session.demo_frame(&mut next);
                std::hint::black_box(painter.render(&session, SIZE)?);
                if session.game.phase != Phase::Playing {
                    break;
                }
            }
            Ok(session.game)
        };
        let first = route(&mut painter)?;
        assert_eq!(first.phase, Phase::Won);
        alloc_meter::reset_cost();
        let second = route(&mut painter)?;
        let cost = alloc_meter::cost();
        assert_eq!(cost, (0, 0));
        assert_eq!(first, second);
        Ok(())
    }

    #[test]
    fn hud_and_camera_survive_small_windows_and_menu_changes() -> DrawResult {
        let mut s = Session::new();
        let mut painter = Painter::new()?;
        for size in [[1., 1.], [147., 450.], [1024., 280.], SIZE] {
            for phase in [
                Phase::Ready,
                Phase::Playing,
                Phase::Paused,
                Phase::Won,
                Phase::Lost,
            ] {
                s.game.phase = phase;
                painter.render(&s, size)?;
                assert!(!painter.hud.panel.vertices().is_empty());
                assert!(
                    painter
                        .hud
                        .panel
                        .vertices()
                        .iter()
                        .all(|v| v.position.iter().all(|x| x.is_finite()))
                );
            }
        }
        Ok(())
    }

    #[cfg(feature = "soft")]
    #[test]
    fn soft_frame_renders_the_scene() -> DrawResult {
        // The composition the GPU presents also draws through the
        // soft CPU renderer, world layers and backdrop included.
        // Two renders of the same session match byte for byte.
        let mut painter = Painter::new()?;
        let session = Session::new();
        let mut target = risco::Offscreen::new(SIZE[0] as u32, SIZE[1] as u32)?;
        for _ in 0..2 {
            let frame = painter.render(&session, SIZE)?;
            target.draw_composition(&frame)?;
            if target.pixel(0, 0).is_none() {
                return Err(risco::Error::InvalidSize);
            }
        }
        let first = target.pixels().to_vec();
        let frame = painter.render(&session, SIZE)?;
        target.draw_composition(&frame)?;
        assert_eq!(target.pixels(), first.as_slice());
        assert_eq!(target.pixel(0, 0).map(|p| p[3]), Some(255));
        assert!(
            target
                .pixels()
                .as_chunks::<4>()
                .0
                .iter()
                .any(|p| p != &[246, 165, 122, 255]),
            "soft frame is only the clear color"
        );
        Ok(())
    }
}
