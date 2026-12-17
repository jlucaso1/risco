//! Deterministic gameplay for Sunward.
//!
//! Coordinates are `[x, z]` in world units. Ground is `y = 0` and the
//! arena is the circle of radius [`RADIUS`] around the origin.
//! `step` is one fixed `1 / 120` second tick. It does nothing unless the
//! phase is [`Phase::Playing`], so a ready or paused game never drifts.
//!
//! Timers are seconds remaining. `dash` counts down an active dash.
//! `cooldown` counts down to the next dash and starts when a dash starts.
//! `invulnerable` counts down the protection after a hit.
//! `facing` is a yaw for `Transform3D::rotation_y`, where moving toward
//! `-Z` is yaw 0.

pub const RADIUS: f32 = 17.0;
pub const GATE: [f32; 2] = [0.0, -13.0];
pub const SHARDS: [[f32; 2]; 6] = [
    [0.0, 4.0],
    [-9.0, -1.0],
    [9.0, -1.0],
    [-7.0, -12.0],
    [7.0, -12.0],
    [0.0, -7.0],
];
pub const ROCKS: [([f32; 2], f32); 7] = [
    ([-6.0, 6.0], 1.2),
    ([6.0, 6.0], 1.0),
    ([-13.0, 2.0], 1.0),
    ([13.0, -2.0], 1.3),
    ([-12.0, -8.0], 1.4),
    ([11.0, -7.0], 0.9),
    ([-4.0, -10.0], 0.8),
];

pub const TICK: f32 = 1.0 / 120.0;
pub const COOLDOWN: f32 = 1.6;
pub const DASH_TIME: f32 = 0.18;
pub const SPEED: f32 = 6.0;
pub const DASH_SPEED: f32 = 15.0;
pub const PLAYER_RADIUS: f32 = 0.45;
pub const FOE_RADIUS: f32 = 0.5;

const INVULNERABLE_TIME: f32 = 1.25;
const COLLECT_DIST: f32 = 1.15;
const GATE_DIST: f32 = 1.7;
const KNOCKBACK: f32 = 1.5;
const FOE_ANCHORS: [[f32; 2]; 4] = [[-4.0, 1.0], [5.0, -3.0], [-8.0, -5.0], [10.0, 5.0]];
const CHASE_SPEED: [f32; 4] = [3.9, 3.7, 3.2, 3.5];
const DETECT_DIST: [f32; 4] = [8.5, 8.5, 7.5, 7.5];
const PATROL_SPEED: f32 = 2.1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Ready,
    Playing,
    Paused,
    Won,
    Lost,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Game {
    pub phase: Phase,
    pub pos: [f32; 2],
    pub facing: f32,
    pub foes: [[f32; 2]; 4],
    pub collected: [bool; 6],
    pub hearts: u8,
    pub time: f32,
    pub cooldown: f32,
    pub dash: f32,
    pub invulnerable: f32,
}

impl Game {
    pub fn new() -> Self {
        Self {
            phase: Phase::Ready,
            pos: [0.0, 9.0],
            facing: 0.0,
            foes: FOE_ANCHORS,
            collected: [false; 6],
            hearts: 3,
            time: 0.0,
            cooldown: 0.0,
            dash: 0.0,
            invulnerable: 0.0,
        }
    }

    pub fn start(&mut self) {
        match self.phase {
            Phase::Ready | Phase::Paused => self.phase = Phase::Playing,
            Phase::Won | Phase::Lost => {
                *self = Self::new();
                self.phase = Phase::Playing;
            }
            Phase::Playing => {}
        }
    }

    pub fn pause(&mut self) {
        if self.phase == Phase::Playing {
            self.phase = Phase::Paused;
        }
    }

    pub fn step(&mut self, movement: [f32; 2], dash_pressed: bool) {
        if self.phase != Phase::Playing {
            return;
        }
        self.time += TICK;
        self.cooldown = (self.cooldown - TICK).max(0.0);
        self.dash = (self.dash - TICK).max(0.0);
        self.invulnerable = (self.invulnerable - TICK).max(0.0);

        let dir = normalized(movement);
        if dash_pressed && self.cooldown <= 0.0 && self.dash <= 0.0 {
            self.dash = DASH_TIME;
            self.cooldown = COOLDOWN;
        }

        let moving = if dir != [0.0, 0.0] {
            let yaw = (-dir[0]).atan2(-dir[1]);
            self.facing = if yaw == -std::f32::consts::PI {
                std::f32::consts::PI
            } else {
                yaw
            };
            dir
        } else if self.dash > 0.0 {
            [-self.facing.sin(), -self.facing.cos()]
        } else {
            [0.0, 0.0]
        };
        let speed = if self.dash > 0.0 { DASH_SPEED } else { SPEED };
        self.pos[0] += moving[0] * speed * TICK;
        self.pos[1] += moving[1] * speed * TICK;
        resolve(&mut self.pos, PLAYER_RADIUS);

        self.move_foes();

        for (i, shard) in SHARDS.iter().enumerate() {
            if !self.collected[i] && dist2(self.pos, *shard) < COLLECT_DIST * COLLECT_DIST {
                self.collected[i] = true;
            }
        }
        if self.collected.iter().all(|c| *c) && dist2(self.pos, GATE) < GATE_DIST * GATE_DIST {
            self.phase = Phase::Won;
            return;
        }

        if self.invulnerable <= 0.0 {
            for i in 0..self.foes.len() {
                let reach = PLAYER_RADIUS + FOE_RADIUS;
                if dist2(self.pos, self.foes[i]) >= reach * reach {
                    continue;
                }
                self.hearts = self.hearts.saturating_sub(1);
                self.invulnerable = INVULNERABLE_TIME;
                let away = away_dir(self.pos, self.foes[i], self.facing);
                self.pos[0] += away[0] * KNOCKBACK;
                self.pos[1] += away[1] * KNOCKBACK;
                resolve(&mut self.pos, PLAYER_RADIUS);
                self.foes[i][0] -= away[0] * 0.7;
                self.foes[i][1] -= away[1] * 0.7;
                resolve(&mut self.foes[i], FOE_RADIUS);
                if self.hearts == 0 {
                    self.phase = Phase::Lost;
                }
                break;
            }
        }
    }

    #[allow(dead_code)]
    pub fn demo_input(&self, next: &mut usize) -> ([f32; 2], bool) {
        let (target, target_dist) = loop {
            let Some(&shard) = SHARDS.get(*next) else {
                break (GATE, dist(self.pos, GATE));
            };
            let distance = dist(self.pos, shard);
            if distance >= 0.8 {
                break (shard, distance);
            }
            *next += 1;
        };
        (
            Self::steer(self, target),
            self.cooldown <= 0. && target_dist > 4.,
        )
    }

    #[allow(dead_code)]
    fn steer(g: &Game, target: [f32; 2]) -> [f32; 2] {
        let mut v = [target[0] - g.pos[0], target[1] - g.pos[1]];
        for foe in g.foes {
            let d = dist(g.pos, foe);
            if d < 3.0 && d > 1e-6 {
                let away = [(g.pos[0] - foe[0]) / d, (g.pos[1] - foe[1]) / d];
                v[0] += away[0] * 4.5;
                v[1] += away[1] * 4.5;
            }
        }
        for (rock, radius) in ROCKS {
            let d = dist(g.pos, rock);
            let clear = radius + 1.6;
            if d < clear && d > 1e-6 {
                let away = [(g.pos[0] - rock[0]) / d, (g.pos[1] - rock[1]) / d];
                v[0] += away[0] * 3.0;
                v[1] += away[1] * 3.0;
            }
        }
        normalized(v)
    }

    fn move_foes(&mut self) {
        for i in 0..self.foes.len() {
            let (target, speed) = if dist2(self.foes[i], self.pos) < DETECT_DIST[i] * DETECT_DIST[i]
            {
                (self.pos, CHASE_SPEED[i])
            } else {
                (patrol_target(i, self.time), PATROL_SPEED)
            };
            let d = [target[0] - self.foes[i][0], target[1] - self.foes[i][1]];
            let len = (d[0] * d[0] + d[1] * d[1]).sqrt();
            let step = (speed * TICK).min(len);
            if len > 1e-6 {
                self.foes[i][0] += d[0] / len * step;
                self.foes[i][1] += d[1] / len * step;
            }
            resolve(&mut self.foes[i], FOE_RADIUS);
        }
        for i in 0..self.foes.len() {
            for j in (i + 1)..self.foes.len() {
                let min = FOE_RADIUS * 2.0;
                if dist2(self.foes[i], self.foes[j]) >= min * min {
                    continue;
                }
                let away = away_dir(self.foes[i], self.foes[j], 0.0);
                let push = (min - dist(self.foes[i], self.foes[j])) * 0.5;
                self.foes[i][0] += away[0] * push;
                self.foes[i][1] += away[1] * push;
                self.foes[j][0] -= away[0] * push;
                self.foes[j][1] -= away[1] * push;
                resolve(&mut self.foes[i], FOE_RADIUS);
                resolve(&mut self.foes[j], FOE_RADIUS);
            }
        }
    }
}

impl Default for Game {
    fn default() -> Self {
        Self::new()
    }
}

fn normalized(v: [f32; 2]) -> [f32; 2] {
    let len2 = v[0] * v[0] + v[1] * v[1];
    if !len2.is_finite() || len2 <= 1e-12 {
        return [0.0, 0.0];
    }
    let len = len2.sqrt();
    [v[0] / len, v[1] / len]
}

fn dist2(a: [f32; 2], b: [f32; 2]) -> f32 {
    let d = [a[0] - b[0], a[1] - b[1]];
    d[0] * d[0] + d[1] * d[1]
}

fn dist(a: [f32; 2], b: [f32; 2]) -> f32 {
    dist2(a, b).sqrt()
}

fn away_dir(from: [f32; 2], other: [f32; 2], facing: f32) -> [f32; 2] {
    let d = normalized([from[0] - other[0], from[1] - other[1]]);
    if d == [0.0, 0.0] {
        [facing.sin(), facing.cos()]
    } else {
        d
    }
}

fn patrol_target(index: usize, time: f32) -> [f32; 2] {
    let a = time * (0.22 + 0.03 * index as f32) + index as f32 * 1.93;
    [
        FOE_ANCHORS[index][0] + a.cos() * 1.8,
        FOE_ANCHORS[index][1] + a.sin() * 1.4,
    ]
}

fn resolve(pos: &mut [f32; 2], radius: f32) {
    clamp_arena(pos, radius);
    for _ in 0..2 {
        for (rock, rock_radius) in ROCKS {
            let min = rock_radius + radius;
            let d2 = dist2(*pos, rock);
            if d2 >= min * min {
                continue;
            }
            if d2 > 1e-12 {
                let d = d2.sqrt();
                pos[0] = rock[0] + (pos[0] - rock[0]) / d * min;
                pos[1] = rock[1] + (pos[1] - rock[1]) / d * min;
            } else {
                pos[0] = rock[0] + min;
                pos[1] = rock[1];
            }
        }
    }
    clamp_arena(pos, radius);
}

fn clamp_arena(pos: &mut [f32; 2], radius: f32) {
    let max = RADIUS - radius;
    let len2 = pos[0] * pos[0] + pos[1] * pos[1];
    if len2 > max * max {
        let len = len2.sqrt();
        pos[0] = pos[0] / len * max;
        pos[1] = pos[1] / len * max;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn playing() -> Game {
        let mut g = Game::new();
        g.start();
        g
    }

    fn run(g: &mut Game, ticks: u32, movement: [f32; 2]) {
        for _ in 0..ticks {
            g.step(movement, false);
        }
    }

    #[test]
    fn new_game_starts_ready_at_spawn() {
        let g = Game::new();
        assert_eq!(g.phase, Phase::Ready);
        assert_eq!(g.pos, [0.0, 9.0]);
        assert_eq!(g.facing, 0.0);
        assert_eq!(g.hearts, 3);
        assert_eq!(g.foes[0], [-4.0, 1.0]);
        assert_eq!(g.foes[1], [5.0, -3.0]);
        assert!(g.collected.iter().all(|c| !c));
        assert_eq!(
            (g.time, g.cooldown, g.dash, g.invulnerable),
            (0.0, 0.0, 0.0, 0.0)
        );
    }

    #[test]
    fn map_places_shards_and_rocks_away_from_spawn_and_sightline() {
        assert_eq!(SHARDS[0], [0.0, 4.0]);
        assert_eq!(GATE, [0.0, -13.0]);
        assert_eq!(ROCKS.len(), 7);
        for shard in SHARDS {
            assert!(dist(shard, [0.0, 0.0]) < RADIUS);
        }
        for (rock, radius) in ROCKS {
            assert!((0.8..=1.4).contains(&radius));
            assert!(dist(rock, [0.0, 0.0]) + radius < RADIUS);
            assert!(dist(rock, [0.0, 9.0]) > 3.0, "spawn clear");
            assert!(rock[0].abs() >= 4.0, "off centre line");
            for shard in SHARDS {
                assert!(dist(rock, shard) > radius + 2.0, "shard clear");
            }
            assert!(dist(rock, GATE) > radius + 2.0);
        }
    }

    #[test]
    fn idle_phases_do_not_update() {
        let mut g = Game::new();
        let before = g;
        run(&mut g, 120, [0.0, -1.0]);
        assert_eq!(g, before);

        g.start();
        run(&mut g, 30, [1.0, 0.0]);
        g.pause();
        let before = g;
        run(&mut g, 120, [0.0, -1.0]);
        assert_eq!(g, before);
        assert_eq!(g.phase, Phase::Paused);

        g.start();
        assert_eq!(g.phase, Phase::Playing);
        assert_eq!(g.pos, before.pos);
    }

    #[test]
    fn movement_is_normalized_and_facing_is_yaw() {
        let cases = [
            ([0.0, -1.0], 0.0),
            ([1.0, 0.0], -std::f32::consts::FRAC_PI_2),
            ([0.0, 1.0], std::f32::consts::PI),
            ([-1.0, 0.0], std::f32::consts::FRAC_PI_2),
        ];
        for (movement, yaw) in cases {
            let mut g = playing();
            g.step(movement, false);
            assert!((g.facing - yaw).abs() < 1e-6, "{movement:?} {}", g.facing);
        }

        let mut g = playing();
        run(&mut g, 120, [1.0, 1.0]);
        let travelled = dist(g.pos, [0.0, 9.0]);
        assert!((travelled - SPEED).abs() < 0.05, "{travelled}");
    }

    #[test]
    fn dash_is_fast_limited_and_recharges() {
        let mut g = playing();
        let start = g.pos;
        g.step([0.0, -1.0], true);
        assert!(g.dash > 0.0 && g.dash <= DASH_TIME);
        assert!((g.cooldown - COOLDOWN).abs() < TICK);
        let dash_step = dist(g.pos, start);
        assert!((dash_step - DASH_SPEED * TICK).abs() < 1e-4);

        let dashing_from = g.pos;
        run(&mut g, 20, [0.0, -1.0]);
        assert!(dist(g.pos, dashing_from) > SPEED * 20.0 * TICK);

        g.step([0.0, -1.0], true);
        assert!(g.dash < TICK * 2.0, "no second dash during cooldown");
        assert!(g.cooldown > 1.0);

        run(&mut g, 220, [0.0, 0.0]);
        assert_eq!(g.cooldown, 0.0);
        g.step([0.0, -1.0], true);
        assert!(g.dash > 0.0);
    }

    #[test]
    fn dash_with_no_input_follows_facing() {
        let mut g = playing();
        g.step([0.0, 0.0], true);
        assert!(g.pos[1] < 9.0);
        assert_eq!(g.pos[0], 0.0);
    }

    #[test]
    fn hit_costs_a_heart_knocks_back_and_grants_invulnerability() {
        let mut g = playing();
        g.foes[0] = [0.0, 8.2];
        g.step([0.0, 0.0], false);
        assert_eq!(g.hearts, 2);
        assert!(g.invulnerable > 1.0);
        assert!(g.pos[1] > 9.0, "knocked away from the foe at z=8.2");

        g.foes[0] = g.pos;
        run(&mut g, 60, [0.0, 0.0]);
        assert_eq!(g.hearts, 2, "invulnerability absorbs contact");

        g.invulnerable = 0.0;
        g.foes[1] = g.pos;
        g.step([0.0, 0.0], false);
        assert_eq!(g.hearts, 1);
    }

    #[test]
    fn third_hit_loses_and_lost_game_stops() {
        let mut g = playing();
        g.hearts = 1;
        g.foes[2] = g.pos;
        g.step([0.0, 0.0], false);
        assert_eq!(g.hearts, 0);
        assert_eq!(g.phase, Phase::Lost);
        let before = g;
        run(&mut g, 60, [0.0, -1.0]);
        assert_eq!(g, before);
    }

    #[test]
    fn player_collides_with_arena_and_rocks() {
        let mut g = playing();
        g.pos = [0.0, 16.0];
        run(&mut g, 120, [0.0, 1.0]);
        assert!(dist(g.pos, [0.0, 0.0]) <= RADIUS - PLAYER_RADIUS + 1e-4);

        let mut g = playing();
        g.pos = [-8.0, 6.0];
        run(&mut g, 120, [1.0, 0.0]);
        let (rock, radius) = ROCKS[0];
        assert!(dist(g.pos, rock) >= radius + PLAYER_RADIUS - 1e-4);
        assert!(g.pos[0] < rock[0]);
    }

    #[test]
    fn foes_patrol_far_away_and_chase_slowly_when_close() {
        let mut far = playing();
        let foe3 = far.foes[3];
        run(&mut far, 240, [0.0, 0.0]);
        assert!(dist(far.foes[3], foe3) > 0.5, "patrol moves");
        assert!(dist(far.foes[3], far.pos) > DETECT_DIST[3]);

        let mut close = playing();
        close.pos = [-4.0, 6.0];
        let start = close.foes[0];
        run(&mut close, 120, [0.0, 0.0]);
        assert!(dist(close.foes[0], close.pos) < dist(start, close.pos));
        assert!(CHASE_SPEED.iter().all(|s| *s < SPEED));
    }

    #[test]
    fn collecting_every_shard_and_reaching_gate_wins() {
        let mut g = playing();
        g.collected = [true, true, true, true, true, false];
        g.pos = [0.0, -11.5];
        g.step([0.0, -1.0], false);
        assert_eq!(g.phase, Phase::Playing, "gate needs every shard");
        g.collected = [true; 6];
        g.step([0.0, 0.0], false);
        assert_eq!(g.phase, Phase::Won);

        let before = g;
        run(&mut g, 60, [1.0, 0.0]);
        assert_eq!(g, before);
    }

    #[test]
    fn gate_without_all_shards_and_shard_without_gate_do_not_win() {
        let mut g = playing();
        g.pos = GATE;
        g.step([0.0, 0.0], false);
        assert_eq!(g.phase, Phase::Playing);

        let mut g = playing();
        g.collected = [true; 6];
        g.pos = [0.0, 9.0];
        g.step([0.0, 0.0], false);
        assert_eq!(g.phase, Phase::Playing);
    }

    #[test]
    fn start_restarts_from_won_and_lost() {
        for phase in [Phase::Won, Phase::Lost] {
            let mut g = playing();
            run(&mut g, 30, [1.0, 0.0]);
            g.phase = phase;
            g.start();
            assert_eq!(g.phase, Phase::Playing);
            assert_eq!(g.pos, [0.0, 9.0]);
            assert_eq!(g.hearts, 3);
            assert!(g.collected.iter().all(|c| !c));
            assert_eq!(g.time, 0.0);
        }
        let mut g = playing();
        let before = g;
        g.start();
        assert_eq!(g, before, "start while playing is a no-op");
    }

    #[test]
    fn same_inputs_give_same_game() {
        let script = |g: &mut Game| {
            for i in 0..480 {
                let m = [
                    ((i % 90) as f32 / 45.0) - 1.0,
                    if i % 60 < 30 { -1.0 } else { 0.5 },
                ];
                g.step(m, i % 150 == 0);
            }
        };
        let mut a = playing();
        let mut b = playing();
        script(&mut a);
        script(&mut b);
        assert_eq!(a, b);
    }

    #[test]
    fn fixed_input_route_collects_all_shards_and_wins() {
        let mut g = playing();
        let mut next = 0;
        for _ in 0..(90 * 120) {
            if g.phase != Phase::Playing {
                break;
            }
            let (movement, dash) = g.demo_input(&mut next);
            g.step(movement, dash);
        }
        assert!(
            g.collected.iter().all(|c| *c),
            "route missed a shard: {g:?}"
        );
        assert_eq!(g.phase, Phase::Won);
        assert!(g.hearts > 0);
    }
}
