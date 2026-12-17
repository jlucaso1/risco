mod art;
mod session;
mod sim;
mod ui;

use risco::{DrawResult, Event, INPUT_QUEUE_CAPACITY, InputEvent, with_window};
use session::{LAYERS, Painter, Session};
use sim::Phase;
use std::time::Instant;

fn run() -> DrawResult<()> {
    with_window::<LAYERS, _>(c"Sunward | Risco", [1152, 720], |window, renderer| {
        let mut session = Session::new();
        let mut painter = Painter::new()?;
        let mut events = [InputEvent::Reset; INPUT_QUEUE_CAPACITY];
        let mut last = Instant::now();
        while let Event::Redraw { size, .. } = window.wait()? {
            let size = size.map(|d| d as f32);
            let now = Instant::now();
            let dt = now.duration_since(last).as_secs_f64();
            last = now;
            let was_playing = session.game.phase == Phase::Playing;
            let count = window.drain_input(&mut events);
            for &event in &events[..count] {
                session.input(event, size);
            }
            if was_playing {
                session.advance(dt);
            }
            let frame = painter.render(&session, size)?;
            if session.game.phase == Phase::Playing {
                window.request_frame()?;
            }
            renderer.present(&frame)?;
        }
        Ok(())
    })
}

fn main() -> DrawResult {
    run()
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
    fn key(key: Key, pressed: bool) -> InputEvent {
        InputEvent::Key { key, pressed }
    }
    fn button(button: PointerButton, pressed: bool) -> InputEvent {
        InputEvent::PointerButton { button, pressed }
    }
    fn enter(position: [f32; 2]) -> InputEvent {
        InputEvent::PointerEnter { position }
    }
    fn motion(position: [f32; 2]) -> InputEvent {
        InputEvent::PointerMotion { position }
    }
    fn axis(value: f32) -> InputEvent {
        InputEvent::PointerAxis {
            axis: PointerAxis::VERTICAL,
            value,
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
        s.input(axis(-999.), SIZE);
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
}
