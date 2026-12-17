mod art;
mod replay;
mod sim;
mod ui;

#[path = "../../bench/profile.rs"]
mod profile;

use risco::{
    Camera, Composition, DrawResult, Event, INPUT_QUEUE_CAPACITY, InputEvent, Key, Layer,
    PointerAxis, PointerButton, Transform3D, with_window,
};
use sim::{Game, Phase};
use std::time::Instant;

const STEP: f64 = 1. / 120.;
const LAYERS: usize = 9;

struct Orbit {
    yaw: f32,
    pitch: f32,
    distance: f32,
}

impl Default for Orbit {
    fn default() -> Self {
        Self {
            yaw: 0.,
            pitch: 0.245,
            distance: 6.4,
        }
    }
}

impl Orbit {
    fn world(&self, [right, back]: [f32; 2]) -> [f32; 2] {
        let (s, c) = self.yaw.sin_cos();
        [right * c + back * s, back * c - right * s]
    }

    fn view(&self, [x, z]: [f32; 2]) -> DrawResult<Transform3D> {
        let (s, c) = self.pitch.sin_cos();
        let [dx, dz] = self.world([0., self.distance * c]);
        Transform3D::look_at(
            [x + dx, 1.68 + self.distance * s, z + dz],
            [x, 1.68, z],
            [0., 1., 0.],
        )
    }
}

#[derive(Default)]
struct Controls {
    keys: [bool; 6],
    pointer: Option<[f32; 2]>,
    dragging: bool,
    dash: bool,
}

struct Session {
    game: Game,
    camera: Orbit,
    controls: Controls,
    elapsed: f64,
    stride: f32,
    pickup: Option<([f32; 2], f32)>,
}

impl Session {
    fn new() -> Self {
        Self {
            game: Game::new(),
            camera: Orbit::default(),
            controls: Controls::default(),
            elapsed: 0.,
            stride: 0.,
            pickup: None,
        }
    }

    fn toggle(&mut self) {
        if self.game.phase == Phase::Playing {
            self.game.pause();
        } else {
            if self.game.phase != Phase::Paused {
                self.camera = Orbit::default();
                self.stride = 0.;
                self.pickup = None;
            }
            self.game.start();
        }
        self.controls = Controls {
            pointer: self.controls.pointer,
            ..Default::default()
        };
        self.elapsed = 0.;
    }

    fn input(&mut self, event: InputEvent, size: [f32; 2]) {
        let active = self.game.phase == Phase::Playing;
        match event {
            InputEvent::Reset | InputEvent::KeyboardLeave => {
                if active {
                    self.game.pause();
                }
                self.controls = Controls::default();
                self.elapsed = 0.;
            }
            InputEvent::PointerLeave => {
                self.controls.pointer = None;
                self.controls.dragging = false;
            }
            InputEvent::PointerEnter { position } => self.controls.pointer = Some(position),
            InputEvent::PointerMotion { position } => {
                if let Some([x, y]) = self.controls.pointer.replace(position)
                    && active
                    && self.controls.dragging
                {
                    let gain = 4. / size[1].max(1.);
                    self.camera.yaw -= (position[0] - x) * gain;
                    self.camera.pitch =
                        (self.camera.pitch + (position[1] - y) * gain).clamp(0.12, 1.04);
                }
            }
            InputEvent::PointerButton {
                button: PointerButton::RIGHT,
                pressed,
            } => {
                self.controls.dragging = active && pressed;
            }
            InputEvent::PointerButton {
                button: PointerButton::LEFT,
                pressed: true,
            } => {
                if ui::over_button(size, self.game.phase, self.controls.pointer) {
                    self.toggle();
                } else if active {
                    self.controls.dash = true;
                }
            }
            InputEvent::PointerAxis {
                axis: PointerAxis::VERTICAL,
                value,
            } if active => {
                self.camera.distance = (self.camera.distance + value * 0.055).clamp(4.8, 9.);
            }
            InputEvent::Key {
                key: Key::ENTER,
                pressed: true,
            } if !active => self.toggle(),
            InputEvent::Key {
                key: Key::P,
                pressed: true,
            } if active || self.game.phase == Phase::Paused => self.toggle(),
            InputEvent::Key {
                key: Key::SPACE,
                pressed: true,
            } if active => self.controls.dash = true,
            InputEvent::Key { key, pressed } if active => {
                if let Some(index) = [Key::W, Key::S, Key::A, Key::D, Key::Q, Key::E]
                    .iter()
                    .position(|&k| k == key)
                {
                    self.controls.keys[index] = pressed;
                }
            }
            _ => {}
        }
    }

    fn advance(&mut self, seconds: f64) {
        if self.game.phase != Phase::Playing {
            return;
        }
        // Drop excess time after a suspended window instead of simulating a long catch-up.
        self.elapsed += seconds.min(0.1);
        while self.elapsed >= STEP && self.game.phase == Phase::Playing {
            self.elapsed -= STEP;
            let [w, s, a, d, q, e] = self.controls.keys.map(|k| u8::from(k) as f32);
            self.camera.yaw += (q - e) * 2.35 * STEP as f32;
            let movement = self.camera.world([d - a, s - w]);
            self.tick(movement, self.controls.dash);
            self.controls.dash = false;
        }
    }

    fn tick(&mut self, movement: [f32; 2], dash: bool) {
        let [x, z] = self.game.pos;
        let before = self.game.collected;
        self.game.step(movement, dash);
        self.stride += (self.game.pos[0] - x).hypot(self.game.pos[1] - z) * 3.5;
        if let Some(i) = before
            .iter()
            .zip(self.game.collected)
            .position(|(&old, new)| new && !old)
        {
            self.pickup = Some((sim::SHARDS[i], self.game.time));
        }
    }

    fn demo_frame(&mut self, next: &mut usize) {
        for _ in 0..2 {
            let (movement, dash) = self.game.demo_input(next);
            self.tick(movement, dash);
        }
        self.camera.yaw = 0.7 * (self.game.time * 0.52).sin();
        self.camera.pitch = 0.38 - 0.14 * (self.game.time * 0.8).cos();
    }
}

struct Painter {
    world: art::World,
    hud: ui::Hud,
    view: Transform3D,
}

impl Painter {
    fn new() -> DrawResult<Self> {
        Ok(Self {
            world: art::World::new()?,
            hud: ui::Hud::new()?,
            view: Transform3D::IDENTITY,
        })
    }

    fn render(&mut self, session: &Session, size: [f32; 2]) -> DrawResult<Composition<'_, LAYERS>> {
        self.view = session.camera.view(session.game.pos)?;
        self.world.draw(session, size)?;
        self.hud.draw(session, size)?;
        let world = &self.world;
        let view = &self.view;
        Ok(Composition {
            camera: Camera::default(),
            clear: [246, 165, 122, 255],
            layers: [
                Layer::IndexedWorld(&world.land, &[Transform3D::IDENTITY], Some(view)),
                Layer::IndexedWorld(&world.rock, &world.rocks, Some(view)),
                Layer::IndexedWorld(&world.drone, &world.drones, Some(view)),
                Layer::IndexedWorld(&world.crystal, &world.crystals[..world.count], Some(view)),
                // The sky is a backdrop at the far plane, after the
                // opaque world layers: it fills only the pixels they
                // left uncovered instead of shading the full screen
                // under the terrain first. The band batch holds only
                // the opaque gradient strips, so the renderer can
                // prove they cover every pixel the world left and
                // skip the color clear. Actors and HUD still draw
                // over it in array order.
                Layer::Backdrop(&world.sky),
                Layer::Backdrop(&world.sky_fx),
                Layer::WorldView(&world.actors, view),
                Layer::Flat(&self.hud.panel),
                Layer::Flat(&self.hud.dynamic),
            ],
        })
    }
}

fn run() -> DrawResult<bool> {
    with_window::<LAYERS, _>(c"Sunward | Risco", [1152, 720], |window, renderer| {
        let mut session = Session::new();
        let mut painter = Painter::new()?;
        if std::env::args_os().nth(1).is_some_and(|a| a == "--replay") {
            return replay::replay(window, renderer, &mut painter);
        }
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
        Ok(true)
    })
}

fn main() -> DrawResult {
    if !run()? {
        eprintln!("sunward replay incomplete");
        std::process::exit(1);
    }
    Ok(())
}

#[cfg(test)]
#[path = "../../bench/alloc_meter.rs"]
mod alloc_meter;
#[cfg(test)]
mod tests {
    use super::*;
    const SIZE: [f32; 2] = [1152., 720.];
    fn key(key: Key, pressed: bool) -> InputEvent {
        InputEvent::Key { key, pressed }
    }
    fn button(button: PointerButton, pressed: bool) -> InputEvent {
        InputEvent::PointerButton { button, pressed }
    }

    #[test]
    fn pointer_camera_and_focus_follow_the_window() {
        let mut s = Session::new();
        s.input(
            InputEvent::PointerEnter {
                position: [576., 599.],
            },
            SIZE,
        );
        s.input(button(PointerButton::LEFT, true), SIZE);
        assert_eq!(s.game.phase, Phase::Playing);
        s.input(button(PointerButton::RIGHT, true), SIZE);
        s.input(
            InputEvent::PointerMotion {
                position: [726., 699.],
            },
            SIZE,
        );
        assert!(s.camera.yaw < 0. && s.camera.pitch > 0.25);
        let yaw = s.camera.yaw;
        s.input(InputEvent::PointerLeave, SIZE);
        s.input(
            InputEvent::PointerEnter {
                position: [800., 600.],
            },
            SIZE,
        );
        s.input(
            InputEvent::PointerMotion {
                position: [810., 603.],
            },
            SIZE,
        );
        assert_eq!(s.camera.yaw, yaw);
        s.input(
            InputEvent::PointerAxis {
                axis: PointerAxis::VERTICAL,
                value: -999.,
            },
            SIZE,
        );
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
