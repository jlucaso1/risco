use super::{
    Session,
    sim::{GATE, RADIUS, ROCKS, SHARDS},
};
use risco::{Batch, Color, DrawResult, Mesh, Point, Transform3D as Matrix, Vertex};
use std::f32::consts::{PI, TAU};

type P = [f32; 3];
const DARK: Color = [42, 39, 71, 255];
const GOLD: Color = [255, 187, 71, 255];
const TEAL: Color = [26, 196, 191, 255];
const WHITE: Color = [255, 242, 194, 255];
const INK: Color = [35, 35, 61, 255];
const SUN_AZIMUTH: f32 = 0.41;
const SUN_DIRECTION: [f32; 2] = [0.3986093, -0.9171208];
const BLOCK_NORMALS: [[f32; 2]; 4] = [[0., -1.], [1., 0.], [0., 1.], [-1., 0.]];

const fn shade_amount(normal: [f32; 2]) -> f32 {
    let light = normal[0] * SUN_DIRECTION[0] + normal[1] * SUN_DIRECTION[1];
    0.43 - (if light > 0. { light } else { 0. }) * 0.37
}

const BLOCK_SHADES: [f32; 4] = [
    shade_amount(BLOCK_NORMALS[0]),
    shade_amount(BLOCK_NORMALS[1]),
    shade_amount(BLOCK_NORMALS[2]),
    shade_amount(BLOCK_NORMALS[3]),
];

fn mix(a: Color, b: Color, t: f32) -> Color {
    std::array::from_fn(|i| (a[i] as f32 + (b[i] as f32 - a[i] as f32) * t) as u8)
}

fn shade(c: Color, t: f32) -> Color {
    mix(c, [36, 26, 68, 255], t)
}

fn sun_shade(c: Color, normal: [f32; 2]) -> Color {
    shade(c, shade_amount(normal))
}

fn shadow_offset(distance: f32) -> [f32; 2] {
    [-distance * SUN_DIRECTION[0], -distance * SUN_DIRECTION[1]]
}

fn shadow_center([x, z]: [f32; 2], distance: f32) -> [f32; 2] {
    let [dx, dz] = shadow_offset(distance);
    [x + dx, z + dz]
}

fn face(b: &mut Batch, points: [P; 4], c: Color) -> DrawResult {
    b.quad(points.map(|p| Vertex::new(p, c)))
}
fn tri(b: &mut Batch, points: [P; 3], c: Color) -> DrawResult {
    b.triangle(points.map(|p| Vertex::new(p, c)))
}
fn ring([x, y, z]: P, r: f32, a: f32) -> P {
    [x + r * a.cos(), y, z + r * a.sin()]
}

fn block(b: &mut Batch, [x, y, z]: P, [w, h, d]: P, c: Color) -> DrawResult {
    let (l, r, t, f, k) = (x - w * 0.5, x + w * 0.5, y + h, z + d * 0.5, z - d * 0.5);
    let corners = [[l, y, k], [r, y, k], [r, y, f], [l, y, f]];
    let top = corners.map(|[x, _, z]| [x, t, z]);
    face(b, top, c)?;
    for i in 0..4 {
        let j = (i + 1) % 4;
        face(
            b,
            [corners[i], corners[j], top[j], top[i]],
            shade(c, BLOCK_SHADES[i]),
        )?;
    }
    face(b, corners, shade(c, 0.5))
}

fn frustum(
    b: &mut Batch,
    p: P,
    r: f32,
    cap: f32,
    height: f32,
    n: usize,
    color: Color,
) -> DrawResult {
    let top = [p[0], p[1] + height, p[2]];
    for i in 0..n {
        let a = TAU * i as f32 / n as f32;
        let next = TAU * (i + 1) as f32 / n as f32;
        let (c, d) = (ring(top, cap, next), ring(top, cap, a));
        let angle = (a + next) * 0.5;
        face(
            b,
            [ring(p, r, a), ring(p, r, next), c, d],
            sun_shade(color, [angle.cos(), angle.sin()]),
        )?;
        if cap > 0. {
            tri(b, [top, d, c], color)?;
        }
    }
    Ok(())
}

// The closing entry avoids a wraparound branch. Discs use every other direction.
struct Rings {
    dirs: [(f32, f32); 33],
}

impl Rings {
    fn new() -> Self {
        Self {
            dirs: std::array::from_fn(|i| {
                let a = TAU * i as f32 / 32.;
                (a.cos(), a.sin())
            }),
        }
    }

    fn disc(&self, b: &mut Batch, [x, y, z]: P, rx: f32, rz: f32, color: Color) -> DrawResult {
        let edge = |i: usize| {
            let dir = self.dirs[2 * i];
            [x + rx * dir.0, y, z + rz * dir.1]
        };
        for i in 0..16 {
            tri(b, [[x, y, z], edge(i), edge(i + 1)], color)?;
        }
        Ok(())
    }

    fn hoop(&self, b: &mut Batch, center: P, r: f32, width: f32, c: Color) -> DrawResult {
        let point = |dir: (f32, f32), rad: f32| {
            [center[0] + rad * dir.0, center[1], center[2] + rad * dir.1]
        };
        for i in 0..32 {
            face(
                b,
                [
                    point(self.dirs[i], r),
                    point(self.dirs[i + 1], r),
                    point(self.dirs[i + 1], r - width),
                    point(self.dirs[i], r - width),
                ],
                c,
            )?;
        }
        Ok(())
    }
}

fn sky(batch: &mut Batch, [w, h]: [f32; 2], _yaw: f32, pitch: f32) -> DrawResult {
    batch.clear();
    let horizon = (0.5 - pitch.tan()) * h;
    let gradient = |y, color| {
        [
            Vertex::new([0., y, 0.], color),
            Vertex::new([w, y, 0.], color),
        ]
    };
    let [a, b] = gradient(horizon - 0.55 * h, [52, 56, 129, 255]);
    let [c, d] = gradient(horizon - 0.14 * h, [233, 116, 116, 255]);
    let [e, f] = gradient(horizon + 0.08 * h, [255, 204, 137, 255]);
    batch.quad([a, b, d, c])?;
    batch.quad([c, d, f, e])?;
    batch.rect(0., horizon + 0.08 * h, w, h * 2.5, [255, 204, 137, 255])?;
    batch.retain();
    Ok(())
}

fn sky_fx(batch: &mut Batch, [w, h]: [f32; 2], yaw: f32, pitch: f32) -> DrawResult {
    batch.clear();
    let horizon = (0.5 - pitch.tan()) * h;
    let angle = yaw + SUN_AZIMUTH;
    if angle.cos() > 0. {
        let center = Point {
            x: w * 0.5 + angle.tan() * h,
            y: horizon - 0.082 * h,
        };
        if center.x > -h * 0.25 && center.x < w + h * 0.25 && center.y > -h * 0.25 {
            for (radius, alpha) in [(0.212, 20), (0.163, 28), (0.115, 47), (0.083, 255)] {
                batch
                    .canvas()
                    .fill_circle(center, radius * h, [255, 239, 165, alpha])?;
            }
        }
    }
    for i in 0..59 {
        let a = TAU * i as f32 / 59. + yaw;
        if a.cos() <= 0. {
            continue;
        }
        let x = w * 0.5 + a.tan() * h;
        let y = horizon - (0.03 + ((i * 73) % 29) as f32 * 0.008) * h;
        let length = (0.035 + ((i * 7) % 13) as f32 * 0.017) * h;
        let v = |x, y| Vertex::new([x, y, 0.], [255, 213, 175, 98]);
        batch.triangle([
            v(x, y),
            v(x + length, y),
            v(x + length * 0.35, y - 0.006 * h),
        ])?;
    }
    batch.retain();
    Ok(())
}

fn landscape(rings: &Rings) -> DrawResult<Batch> {
    let mut b = Batch::default();
    b.reserve_triangles(4700)?;
    let mut seed = 1543u32;
    let mut noise = || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        (seed >> 8) as f32 / 16777216.
    };
    for i in 0..68 {
        let a = TAU * i as f32 / 68.;
        let dist = 32. + noise() * 7.;
        let base = ring([0., -11., 0.], dist, a);
        let peak = 9. + noise() * 7.;
        let r = 1. + noise() * 4.;
        let color = mix([157, 91, 123, 255], [230, 142, 125, 255], noise());
        frustum(&mut b, base, r * 1.5, r * 0.71, peak, 6, color)?;
        if i % 3 == 0 {
            frustum(
                &mut b,
                [base[0], base[1] + peak, base[2]],
                r * 0.65,
                r * 0.42,
                2. + noise() * 3.,
                6,
                color,
            )?;
        }
    }
    let sand = [255, 192, 116, 255];
    for i in 0..48 {
        let a = TAU * i as f32 / 48.;
        let d = TAU * (i + 1) as f32 / 48.;
        for k in 0..6 {
            let inner = k as f32 * RADIUS / 6.;
            let outer = (k + 1) as f32 * RADIUS / 6.;
            let p = |r, angle| ring([0.; 3], r, angle);
            let corners = [p(inner, a), p(inner, d), p(outer, d), p(outer, a)];
            let color = mix(
                sand,
                [220, 115, 91, 255],
                0.17 + noise() * 0.22 + k as f32 * 0.055,
            );
            tri(&mut b, [corners[0], corners[1], corners[2]], color)?;
            tri(
                &mut b,
                [corners[0], corners[2], corners[3]],
                mix(color, sand, noise() * 0.3),
            )?;
        }
        let [x, _, z] = ring([0.; 3], RADIUS + 0.36, a);
        frustum(
            &mut b,
            [x, -8., z],
            1.7,
            1.18,
            8.16 + noise() * 0.28,
            6,
            [200, 109, 84, 255],
        )?;
        if i % 4 == 0 {
            block(&mut b, [x, 0., z], [0.54, 1.27, 0.54], DARK)?;
            block(&mut b, [x, 1.27, z], [0.59, 0.15, 0.59], GOLD)?;
        }
    }
    rings.hoop(&mut b, [0., 0.01, 0.], 16.7, 0.1, [255, 217, 139, 255])?;
    for i in 0..170 {
        let [x, _, z] = ring([0.; 3], noise().sqrt() * 16., noise() * TAU);
        let r = 0.035 + noise() * 0.12;
        if i % 5 == 0 {
            for j in 0..6 {
                let a = j as f32 * TAU / 6.;
                let tip = ring([x, 0.18 + noise() * 0.35, z], r * 2.25, a);
                let c = if j % 2 == 0 {
                    [50, 133, 122, 255]
                } else {
                    [82, 169, 129, 255]
                };
                tri(&mut b, [[x - r, 0., z - r], [x + r, 0., z + r], tip], c)?;
            }
        } else {
            tri(
                &mut b,
                [[x, 0.009, z], [x + r * 3., 0.009, z], [x + r, 0.009, z + r]],
                if i % 3 == 0 {
                    [255, 213, 148, 255]
                } else {
                    [202, 121, 92, 255]
                },
            )?;
        }
    }
    for &([x, z], r) in &ROCKS {
        let [sx, sz] = shadow_center([x, z], 0.455);
        rings.disc(
            &mut b,
            [sx, 0.016, sz],
            r * 1.34,
            r * 1.16,
            [169, 90, 87, 255],
        )?;
    }
    let [x, z] = GATE;
    rings.disc(&mut b, [x, 0.02, z], 2.1, 2.1, [139, 81, 80, 255])?;
    rings.hoop(&mut b, [x, 0.032, z], 2., 0.13, GOLD)?;
    for side in [-1., 1.] {
        let x = x + side * 1.86;
        block(&mut b, [x, 0., z], [0.78, 4.4, 0.82], DARK)?;
        for y in [0.15, 3.15, 4.22] {
            block(&mut b, [x, y, z], [0.93, 0.22, 0.95], GOLD)?;
        }
    }
    block(&mut b, [x, 3.62, z], [5.28, 0.58, 0.86], DARK)?;
    block(&mut b, [x, 4.2, z], [5.7, 0.13, 1.13], GOLD)?;
    Ok(b)
}

// Models share face corners. The per-face colors keep hard edges at the seams.
fn model(make: impl FnOnce(&mut Batch) -> DrawResult) -> DrawResult<Mesh> {
    let mut b = Batch::default();
    make(&mut b)?;
    indexed(&b)
}

type VertexKey = ([u32; 3], Color);
type SeenEntry = Option<(VertexKey, u32)>;

fn key_hash(key: &VertexKey) -> u64 {
    // FxHash-style mix over the position bits and color. Only the low
    // bits select the slot, so the final xor folds the high bits in.
    let mut hash = 0u64;
    for word in key.0 {
        hash = (hash.rotate_left(5) ^ u64::from(word)).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    hash = (hash.rotate_left(5) ^ u64::from(u32::from_le_bytes(key.1)))
        .wrapping_mul(0x517c_c1b7_2722_0a95);
    hash ^ (hash >> 32)
}

fn grow_seen(seen: &mut Vec<SeenEntry>) {
    let capacity = if seen.is_empty() { 64 } else { seen.len() * 2 };
    let mut next: Vec<SeenEntry> = vec![None; capacity];
    let mask = capacity - 1;
    for entry in seen.iter().flatten() {
        let mut slot = key_hash(&entry.0) as usize & mask;
        while next[slot].is_some() {
            slot = (slot + 1) & mask;
        }
        next[slot] = Some(*entry);
    }
    *seen = next;
}

fn indexed(b: &Batch) -> DrawResult<Mesh> {
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    // Open addressing over the unique vertices seen so far. Vertices
    // and indices keep first-seen and input order, exactly as the
    // sorted map did, without a tree node per vertex.
    let mut seen: Vec<SeenEntry> = Vec::new();
    for &v in b.vertices() {
        let key = (v.position.map(f32::to_bits), v.color);
        if seen.is_empty() || (vertices.len() + 1) * 10 > seen.len() * 7 {
            grow_seen(&mut seen);
        }
        let mask = seen.len() - 1;
        let mut slot = key_hash(&key) as usize & mask;
        let index = loop {
            match seen[slot] {
                Some((seen_key, found)) if seen_key == key => break found,
                Some(_) => slot = (slot + 1) & mask,
                None => {
                    let found = vertices.len() as u32;
                    vertices.push(v);
                    seen[slot] = Some((key, found));
                    break found;
                }
            }
        };
        indices.push(index);
    }
    Mesh::new(&vertices, &indices)
}

fn crystal(b: &mut Batch) -> DrawResult {
    for i in 0..5 {
        let a = TAU * i as f32 / 5.;
        let d = TAU * (i + 1) as f32 / 5.;
        let (p, q) = (ring([0., 0.08, 0.], 0.34, a), ring([0., 0.08, 0.], 0.34, d));
        let c = [
            [75, 255, 225, 255],
            [207, 255, 243, 255],
            [45, 203, 220, 255],
            WHITE,
            TEAL,
        ][i];
        tri(b, [p, q, [0., 0.67, 0.]], c)?;
        tri(b, [p, q, [0., -0.63, 0.]], mix(c, [0, 94, 154, 255], 0.44))?;
    }
    Ok(())
}

fn sentry(b: &mut Batch) -> DrawResult {
    let red = [255, 55, 53, 255];
    frustum(b, [0., -0.36, 0.], 0.24, 0.55, 0.32, 8, INK)?;
    frustum(b, [0., -0.04, 0.], 0.56, 0.36, 0.41, 8, red)?;
    for sign in [-1., 1.] {
        block(b, [sign * 0.58, -0.11, 0.], [0.52, 0.15, 0.39], INK)?;
        block(b, [sign * 0.82, -0.21, 0.], [0.19, 0.57, 0.52], red)?;
        block(b, [sign * 0.82, -0.25, 0.], [0.15, 0.08, 0.32], GOLD)?;
    }
    block(b, [0., -0.16, 0.41], [0.84, 0.32, 0.29], INK)?;
    block(
        b,
        [0., -0.075, 0.566],
        [0.5, 0.15, 0.04],
        [255, 84, 52, 255],
    )?;
    block(b, [0., -0.05, 0.601], [0.22, 0.10, 0.04], WHITE)
}

fn pillar(b: &mut Batch) -> DrawResult {
    let stone = [124, 74, 88, 255];
    frustum(b, [0.; 3], 1.07, 0.83, 0.58, 7, stone)?;
    frustum(b, [0., 0.58, 0.], 0.81, 0.72, 1.05, 7, [159, 85, 78, 255])?;
    frustum(b, [0., 1.63, 0.], 0.72, 0.75, 0.1, 7, GOLD)?;
    frustum(b, [0., 1.73, 0.], 0.82, 0.73, 0.31, 7, [251, 167, 98, 255])?;
    for i in 0..7 {
        let a = i as f32 * TAU / 7.;
        let [x, _, z] = ring([0.; 3], 0.7, a);
        frustum(
            b,
            [x, 0., z],
            0.39,
            0.23,
            0.67 + 0.13 * ((i * 5) % 7) as f32,
            5,
            stone,
        )?;
    }
    Ok(())
}

fn scout(b: &mut Batch) -> DrawResult {
    let coat = [45, 91, 158, 255];
    block(b, [0., 0.36, 0.], [0.54, 0.53, 0.43], coat)?;
    for side in [-1., 1.] {
        block(b, [side * 0.345, 0.52, 0.], [0.16, 0.34, 0.29], WHITE)?;
        block(b, [side * 0.345, 0.39, -0.035], [0.17, 0.16, 0.23], INK)?;
    }
    block(b, [0., 0.45, 0.28], [0.38, 0.48, 0.21], INK)?;
    block(b, [0., 0.625, 0.4], [0.24, 0.16, 0.045], TEAL)?;
    block(b, [0., 0.79, 0.], [0.73, 0.19, 0.63], [255, 87, 35, 255])?;
    frustum(b, [0., 0.94, 0.], 0.42, 0.48, 0.33, 10, WHITE)?;
    frustum(
        b,
        [0., 1.27, 0.],
        0.48,
        0.28,
        0.25,
        10,
        [255, 249, 207, 255],
    )?;
    block(b, [0., 1., -0.34], [0.72, 0.31, 0.28], INK)?;
    block(
        b,
        [0., 1.14, -0.49],
        [0.48, 0.072, 0.03],
        [80, 231, 235, 255],
    )?;
    for sign in [-1., 1.] {
        block(b, [sign * 0.43, 1.05, 0.], [0.12, 0.25, 0.28], GOLD)?;
    }
    block(b, [0.31, 1.36, 0.08], [0.029, 0.38, 0.029], INK)?;
    block(b, [0.31, 1.72, 0.08], [0.074, 0.08, 0.074], TEAL)
}

pub struct World {
    pub sky: Batch,
    pub sky_fx: Batch,
    pub land: Mesh,
    pub actors: Batch,
    pub rock: Mesh,
    pub rocks: [Matrix; ROCKS.len()],
    pub crystal: Mesh,
    pub crystals: [Matrix; SHARDS.len()],
    pub count: usize,
    pub drone: Mesh,
    pub drones: [Matrix; 4],
    body: Mesh,
    boot: Mesh,
    sky_key: [f32; 4],
    rings: Rings,
}

impl World {
    pub fn new() -> DrawResult<Self> {
        let mut actors = Batch::default();
        // Exact frame maximum: six shard rings (480), gate block (12),
        // four foe rings (320), player disc, body, boots and scarf
        // (328), and the dash hoop (64). The gate hoops and pickup
        // burst replace shard rings, so they never raise the total.
        // Reserving less grows the batch mid-frame and keeps the
        // larger power-of-two capacity for the rest of the session.
        actors.reserve_triangles(1204)?;
        let rings = Rings::new();
        Ok(Self {
            sky: Batch::default(),
            sky_fx: Batch::default(),
            land: indexed(&landscape(&rings)?)?,
            actors,
            rock: model(pillar)?,
            rocks: [Matrix::IDENTITY; ROCKS.len()],
            crystal: model(crystal)?,
            crystals: [Matrix::IDENTITY; SHARDS.len()],
            count: 0,
            drone: model(sentry)?,
            drones: [Matrix::IDENTITY; 4],
            body: model(scout)?,
            boot: model(|b| {
                block(b, [0., 0.12, 0.], [0.2, 0.29, 0.23], INK)?;
                block(b, [0., 0., -0.045], [0.24, 0.145, 0.36], DARK)?;
                block(b, [0., 0.04, 0.14], [0.18, 0.06, 0.04], GOLD)
            })?,
            sky_key: [0.; 4],
            rings,
        })
    }

    pub fn draw(&mut self, session: &Session, [w, h]: [f32; 2]) -> DrawResult {
        let cam = &session.camera;
        let key = [w, h, cam.yaw, cam.pitch];
        if self.sky_key != key {
            sky(&mut self.sky, [w, h], cam.yaw, cam.pitch)?;
            sky_fx(&mut self.sky_fx, [w, h], cam.yaw, cam.pitch)?;
            self.sky_key = key;
        }
        let rings = &self.rings;
        let g = &session.game;
        let [x, z] = g.pos;
        let t = g.time;
        let b = &mut self.actors;
        b.clear();
        let back = cam.world([0., 1.]);
        for (instance, &([rx, rz], r)) in self.rocks.iter_mut().zip(&ROCKS) {
            let along = (rx - x) * back[0] + (rz - z) * back[1];
            let side = (rx - x) * back[1] - (rz - z) * back[0];
            let occludes = along > 0. && along < cam.distance && side.abs() < r + 0.55;
            let height = if occludes { 0.14 } else { r };
            *instance = Matrix::translation([rx, 0., rz]) * Matrix::scale([r, height, r]);
        }
        self.count = 0;
        for (i, &[cx, cz]) in SHARDS.iter().enumerate() {
            if g.collected[i] {
                continue;
            }
            let angle = t * 1.9 + i as f32;
            self.crystals[self.count] = Matrix::translation([cx, 1.07 + angle.sin() * 0.12, cz])
                * Matrix::rotation_y(angle);
            self.count += 1;
            rings.disc(b, [cx, 0.035, cz], 0.4, 0.32, [182, 102, 78, 255])?;
            rings.hoop(b, [cx, 0.043, cz], 0.61, 0.067, [75, 255, 225, 255])?;
        }
        if let Some(([px, pz], at)) = session.pickup {
            let u = (t - at) / 0.48;
            if u < 1. {
                rings.hoop(b, [px, 0.08, pz], 0.55 + u * 1.7, 0.10 * (1. - u), WHITE)?;
                for i in 0..9 {
                    let a = TAU * i as f32 / 9.;
                    let y = 0.55 + 1.52 * (u * PI).sin();
                    let p = ring([px, y, pz], 0.3 + u, a);
                    let tip = [p[0], p[1] + 0.26 * (1. - u), p[2]];
                    tri(b, [p, tip, ring([px, y, pz], 0.3 + u, a + 0.12)], WHITE)?;
                }
            }
        }
        let [gx, gz] = GATE;
        let gate_color = if self.count == 0 {
            [86, 255, 215, 255]
        } else {
            GOLD
        };
        block(b, [gx, 3.74, gz], [4.92, 0.18, 0.92], gate_color)?;
        if self.count == 0 {
            for k in 0..5 {
                let u = (t * 0.6 + k as f32 / 5.).fract();
                rings.hoop(b, [gx, 0.06 + 3.2 * u, gz], 1.37, 0.08, gate_color)?;
            }
        }
        for (i, (&[ex, ez], instance)) in g.foes.iter().zip(&mut self.drones).enumerate() {
            *instance = Matrix::translation([ex, 1.05 + (t * 3.8 + i as f32).sin() * 0.14, ez])
                * Matrix::rotation_y((x - ex).atan2(z - ez));
            let [sx, sz] = shadow_center([ex, ez], 0.24);
            rings.disc(b, [sx, 0.05, sz], 0.64, 0.43, [150, 71, 76, 255])?;
            rings.hoop(b, [ex, 0.055, ez], 0.85, 0.061, [254, 72, 64, 255])?;
        }
        let [sx, sz] = shadow_center([x, z], 0.32);
        rings.disc(b, [sx, 0.061, sz], 0.53, 0.4, [155, 84, 78, 255])?;
        let speed = if g.dash > 0. { 1. } else { 0. };
        let bob = (session.stride.sin() * 0.065).abs() + speed * 0.12;
        let base = Matrix::translation([x, 0.08 + bob, z]) * Matrix::rotation_y(g.facing);
        b.mesh_instance(&self.body, base)?;
        for side in [-1., 1.] {
            let stride = side * session.stride.sin();
            let foot = [side * 0.15, 0.12 * stride.max(0.), 0.19 * stride];
            b.mesh_instance(&self.boot, base * Matrix::translation(foot))?;
        }
        let mut previous: Option<[P; 2]> = None;
        for i in 0..7 {
            let f = i as f32 / 6.;
            let top = 0.96 + f * (0.16 * (7. * t + f * 5.).sin() + speed * 0.31);
            let end = 0.2 + f * (0.88 + speed);
            let edge = [top, top - 0.15].map(|y| base.transform_point([-0.28 - f * 0.18, y, end]));
            if let Some([a, d]) = previous {
                face(
                    b,
                    [a, edge[0], edge[1], d],
                    if i == 5 { GOLD } else { [236, 66, 33, 255] },
                )?;
            }
            previous = Some(edge);
        }
        if g.dash > 0. || g.invulnerable > 0. {
            let c = if g.dash > 0. {
                TEAL
            } else {
                [255, 56, 66, 255]
            };
            rings.hoop(b, [x, 0.1, z], 0.75 + (t * PI * 6.).sin() * 0.13, 0.09, c)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actors_reserve_covers_the_largest_frame() -> DrawResult {
        let mut world = World::new()?;
        let mut session = Session::new();
        session.game.dash = 1.;
        let reserved = world.actors.vertices().as_ptr();
        world.draw(&session, [1152., 720.])?;
        assert_eq!(world.actors.vertices().len(), 1204 * 3);
        assert_eq!(world.actors.vertices().as_ptr(), reserved);
        world.draw(&session, [1152., 720.])?;
        assert_eq!(world.actors.vertices().as_ptr(), reserved);
        Ok(())
    }

    #[test]
    fn shared_table_matches_disc_and_hoop_formulas_bit_for_bit() {
        let rings = Rings::new();
        for (i, dir) in rings.dirs.iter().enumerate() {
            let a = TAU * i as f32 / 32.;
            assert_eq!(dir.0.to_bits(), a.cos().to_bits());
            assert_eq!(dir.1.to_bits(), a.sin().to_bits());
        }
        for i in 0..=16 {
            let a = TAU * i as f32 / 16.;
            assert_eq!(rings.dirs[2 * i].0.to_bits(), a.cos().to_bits());
            assert_eq!(rings.dirs[2 * i].1.to_bits(), a.sin().to_bits());
        }
    }

    #[test]
    fn indexed_keeps_first_seen_order_and_forces_rehash() -> DrawResult {
        // Enough distinct corners to grow the table past its first
        // capacity, plus repeats, so rehashing and probing both run.
        let mut b = Batch::default();
        for i in 0..200u32 {
            let p = [i as f32, (i * 7 % 13) as f32, -(i as f32) * 0.5];
            let c = [i as u8, 3, 5, 255];
            tri(&mut b, [p, p, [9., 9., 9.]], c)?;
            tri(&mut b, [[9., 9., 9.], p, p], c)?;
        }
        let mesh = indexed(&b)?;
        let mut want_vertices: Vec<Vertex> = Vec::new();
        let mut want_indices: Vec<u32> = Vec::new();
        for &v in b.vertices() {
            let found = want_vertices.iter().position(|seen| {
                seen.position.map(f32::to_bits) == v.position.map(f32::to_bits)
                    && seen.color == v.color
            });
            let index = found.unwrap_or_else(|| {
                want_vertices.push(v);
                want_vertices.len() - 1
            });
            want_indices.push(index as u32);
        }
        assert_eq!(mesh.vertices(), want_vertices.as_slice());
        assert_eq!(mesh.indices(), want_indices.as_slice());
        Ok(())
    }

    #[test]
    fn ground_shadows_point_away_from_the_sky_sun() {
        let sun = [SUN_AZIMUTH.sin(), -SUN_AZIMUTH.cos()];
        assert!((sun[0] - SUN_DIRECTION[0]).abs() < f32::EPSILON);
        assert!((sun[1] - SUN_DIRECTION[1]).abs() < f32::EPSILON);
        let shadow = shadow_offset(1.);
        assert!((sun[0] + shadow[0]).abs() < f32::EPSILON);
        assert!((sun[1] + shadow[1]).abs() < f32::EPSILON);
    }
}
