//! Shared session and painter for the sunward and sunward-replay
//! binaries. Each binary runs only the methods its loop needs.

use super::{art, sim, ui};
use risco::{
    Camera, Composition, DrawResult, InputEvent, Key, Layer, PointerAxis, PointerButton,
    Transform3D,
};
use sim::{Game, Phase};

pub const STEP: f64 = 1. / 120.;
pub const LAYERS: usize = 9;

pub struct Orbit {
    pub yaw: f32,
    pub pitch: f32,
    pub distance: f32,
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
    pub fn world(&self, [right, back]: [f32; 2]) -> [f32; 2] {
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

/// Everything `Painter::render` reads from the session and the
/// frame size. The play loop compares a fresh capture against the
/// key of the frame on screen and presents only when they differ,
/// so pointer motion that changes nothing the painter reads costs
/// a wake and a comparison instead of a render and a present. The
/// pointer position enters only through the button hover it
/// produces, which is the one place the HUD changes color under
/// the pointer. While playing the loop presents every redraw
/// regardless, because the simulation advances on its own clock.
#[derive(Debug, PartialEq)]
pub struct VisualKey {
    size: [f32; 2],
    game: Game,
    yaw: f32,
    pitch: f32,
    distance: f32,
    hover: bool,
    pickup: Option<([f32; 2], f32)>,
    stride: f32,
}

impl Session {
    #[allow(dead_code)]
    pub fn visual_key(&self, size: [f32; 2]) -> VisualKey {
        VisualKey {
            size,
            game: self.game,
            yaw: self.camera.yaw,
            pitch: self.camera.pitch,
            distance: self.camera.distance,
            hover: ui::over_button(size, self.game.phase, self.controls.pointer),
            pickup: self.pickup,
            stride: self.stride,
        }
    }
}

#[derive(Default)]
pub struct Controls {
    pub keys: [bool; 6],
    pub pointer: Option<[f32; 2]>,
    pub dragging: bool,
    pub dash: bool,
}

pub struct Session {
    pub game: Game,
    pub camera: Orbit,
    pub controls: Controls,
    pub elapsed: f64,
    pub stride: f32,
    pub pickup: Option<([f32; 2], f32)>,
}

impl Session {
    pub fn new() -> Self {
        Self {
            game: Game::new(),
            camera: Orbit::default(),
            controls: Controls::default(),
            elapsed: 0.,
            stride: 0.,
            pickup: None,
        }
    }

    pub fn toggle(&mut self) {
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

    #[allow(dead_code)]
    pub fn input(&mut self, event: InputEvent, size: [f32; 2]) {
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

    #[allow(dead_code)]
    pub fn advance(&mut self, seconds: f64) {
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

    #[allow(dead_code)]
    pub fn demo_frame(&mut self, next: &mut usize) {
        for _ in 0..2 {
            let (movement, dash) = self.game.demo_input(next);
            self.tick(movement, dash);
        }
        self.camera.yaw = 0.7 * (self.game.time * 0.52).sin();
        self.camera.pitch = 0.38 - 0.14 * (self.game.time * 0.8).cos();
    }
}

pub struct Painter {
    pub world: art::World,
    pub hud: ui::Hud,
    pub view: Transform3D,
}

impl Painter {
    pub fn new() -> DrawResult<Self> {
        Ok(Self {
            world: art::World::new()?,
            hud: ui::Hud::new()?,
            view: Transform3D::IDENTITY,
        })
    }

    pub fn render(
        &mut self,
        session: &Session,
        size: [f32; 2],
    ) -> DrawResult<Composition<'_, LAYERS>> {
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
