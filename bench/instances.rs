use risco::{
    Camera, Color, Composition, DrawResult, Event, Layer, Mesh, Transform3D, Vertex, with_window,
};
use std::time::Instant;

#[path = "alloc_meter.rs"]
mod alloc_meter;
#[path = "profile.rs"]
mod profile;

const WIDTH: f32 = 800.;
const HEIGHT: f32 = 520.;
const CLEAR: Color = [9, 16, 33, 255];
const CAMERA: Camera = Camera {
    distance: 12.,
    pitch_degrees: 0.,
};
const ALLOWED_COUNTS: [usize; 7] = [1, 4, 16, 48, 256, 1024, 4096];
const MAX_WARMUP: usize = 600;
const MAX_FRAMES: usize = 3600;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Config {
    count: usize,
    warmup: usize,
    frames: usize,
}

#[derive(Clone, Copy)]
struct Base {
    center: [f32; 3],
    cell: [f32; 2],
    scale: f32,
    phase: [f32; 3],
}

#[derive(Default)]
struct Summary {
    renderer_name: String,
    size: [i32; 2],
    warmup_presented: usize,
    presented: usize,
    resized: bool,
    early_close: bool,
    cold_ns: u128,
    first_present_ns: u128,
    geometry_ns: u128,
    present_ns: u128,
    geometry_stats: profile::Stats,
    present_stats: profile::Stats,
    frame_stats: profile::Stats,
    alloc_calls: usize,
    alloc_bytes: usize,
    alloc_measured: bool,
    rss_kib: u64,
    hwm_kib: u64,
}

fn self_memory() -> (u64, u64) {
    profile::self_memory_kib().unwrap_or((0, 0))
}

fn color_for(p: [f32; 3]) -> Color {
    let ch = |v: f32| ((v * 0.5 + 0.5) * 255.).round() as u8;
    [ch(p[0]), ch(p[1]), ch(p[2]), 255]
}

fn midpoint(vertices: &mut Vec<Vertex>, edges: &mut Vec<(u32, u32, u32)>, a: u32, b: u32) -> u32 {
    let key = (a.min(b), a.max(b));
    if let Some(&(_, _, i)) = edges.iter().find(|&&(lo, hi, _)| (lo, hi) == key) {
        return i;
    }
    let (pa, pb) = (vertices[a as usize].position, vertices[b as usize].position);
    let m = [pa[0] + pb[0], pa[1] + pb[1], pa[2] + pb[2]];
    let len = (m[0] * m[0] + m[1] * m[1] + m[2] * m[2]).sqrt();
    let position = [m[0] / len, m[1] / len, m[2] / len];
    let index = vertices.len() as u32;
    vertices.push(Vertex::new(position, color_for(position)));
    edges.push((key.0, key.1, index));
    index
}

/// One subdivided octahedron: 18 shared vertices, 32 triangles.
fn build_mesh() -> DrawResult<Mesh> {
    let axes: [[f32; 3]; 6] = [
        [1., 0., 0.],
        [-1., 0., 0.],
        [0., 1., 0.],
        [0., -1., 0.],
        [0., 0., 1.],
        [0., 0., -1.],
    ];
    let mut vertices: Vec<Vertex> = axes.iter().map(|&p| Vertex::new(p, color_for(p))).collect();
    let faces: [[u32; 3]; 8] = [
        [4, 0, 2],
        [4, 2, 1],
        [4, 1, 3],
        [4, 3, 0],
        [5, 2, 0],
        [5, 1, 2],
        [5, 3, 1],
        [5, 0, 3],
    ];
    let mut edges: Vec<(u32, u32, u32)> = Vec::new();
    let mut indices = Vec::new();
    for [a, b, c] in faces {
        let (ab, bc, ca) = (
            midpoint(&mut vertices, &mut edges, a, b),
            midpoint(&mut vertices, &mut edges, b, c),
            midpoint(&mut vertices, &mut edges, c, a),
        );
        indices.extend_from_slice(&[a, ab, ca, ab, b, bc, ca, bc, c, ab, bc, ca]);
    }
    Mesh::new(&vertices, &indices)
}

fn layout(count: usize) -> Vec<Base> {
    let cols = ((count as f32 * WIDTH / HEIGHT).sqrt().ceil() as usize).clamp(1, count);
    let rows = count.div_ceil(cols);
    let half_height = 0.5 * CAMERA.distance;
    let cell = [
        2. * half_height * WIDTH / HEIGHT * 0.92 / cols as f32,
        2. * half_height * 0.92 / rows as f32,
    ];
    let scale = cell[0].min(cell[1]) * 0.34;
    (0..count)
        .map(|k| {
            let (row, col) = (k / cols, k % cols);
            let in_row = cols.min(count - row * cols);
            Base {
                center: [
                    (col as f32 - (in_row - 1) as f32 * 0.5) * cell[0],
                    ((rows - 1) as f32 * 0.5 - row as f32) * cell[1],
                    0.,
                ],
                cell,
                scale,
                phase: [k as f32 * 0.37, k as f32 * 0.53, k as f32 * 0.71],
            }
        })
        .collect()
}

/// Animation depends only on the frame number, never on wall time.
fn update_instances(instances: &mut [Transform3D], bases: &[Base], frame: usize) {
    let angle = frame as f32 * 0.045;
    for (slot, base) in instances.iter_mut().zip(bases) {
        let position = [
            base.center[0] + (angle * 1.3 + base.phase[0]).sin() * 0.07 * base.cell[0],
            base.center[1] + (angle * 1.1 + base.phase[1]).cos() * 0.07 * base.cell[1],
            base.center[2] + (angle * 0.9 + base.phase[2]).sin() * 0.18 * base.scale,
        ];
        *slot = Transform3D::translation(position)
            * Transform3D::rotation_y(angle * 2. + base.phase[0])
            * Transform3D::rotation_x(angle * 1.4 + base.phase[1])
            * Transform3D::scale([base.scale; 3]);
    }
}

fn mix(hash: &mut u64, bytes: &[u8]) {
    for &byte in bytes {
        *hash ^= u64::from(byte);
        *hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
}

/// Absolute frames sampled for the signature: first, middle and last
/// measured frames. Frame 0 is the uncounted preamble present, so
/// measured frames run from `warmup + 1` to `warmup + frames`.
fn signature_frames(config: &Config) -> [usize; 3] {
    let (first, last) = (config.warmup + 1, config.warmup + config.frames);
    [first, (first + last) / 2, last]
}

/// Bounded FNV-1a signature. Covers the magic string, config, camera,
/// mesh and the matrices of the sampled frames only. Cost is a few
/// frames worth of transforms, never the whole run. See the guide.
fn scene_signature(mesh: &Mesh, bases: &[Base], config: &Config) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    mix(&mut hash, b"risco-instances-v1");
    for value in [config.count, config.warmup, config.frames] {
        mix(&mut hash, &(value as u64).to_le_bytes());
    }
    for value in [CAMERA.distance, CAMERA.pitch_degrees] {
        mix(&mut hash, &value.to_bits().to_le_bytes());
    }
    for vertex in mesh.vertices() {
        for value in vertex.position {
            mix(&mut hash, &value.to_bits().to_le_bytes());
        }
        mix(&mut hash, &vertex.color);
    }
    for &index in mesh.indices() {
        mix(&mut hash, &(u64::from(index)).to_le_bytes());
    }
    let mut scratch = vec![Transform3D::IDENTITY; bases.len()];
    let mut previous = usize::MAX;
    for frame in signature_frames(config) {
        if frame == previous {
            continue;
        }
        previous = frame;
        mix(&mut hash, &(frame as u64).to_le_bytes());
        update_instances(&mut scratch, bases, frame);
        for transform in &scratch {
            for value in transform.to_array() {
                mix(&mut hash, &value.to_bits().to_le_bytes());
            }
        }
    }
    hash
}

fn parse_args(args: &[String]) -> Result<Config, ()> {
    let mut config = Config {
        count: 256,
        warmup: 20,
        frames: 120,
    };
    let mut i = 0;
    while i < args.len() {
        let slot = match args[i].as_str() {
            "--count" => &mut config.count,
            "--warmup" => &mut config.warmup,
            "--frames" => &mut config.frames,
            _ => return Err(()),
        };
        *slot = args.get(i + 1).ok_or(())?.parse().map_err(|_| ())?;
        i += 2;
    }
    if ALLOWED_COUNTS.contains(&config.count)
        && config.warmup <= MAX_WARMUP
        && (1..=MAX_FRAMES).contains(&config.frames)
    {
        Ok(config)
    } else {
        Err(())
    }
}

fn usage_text() -> String {
    format!(
        "usage: instances [--count <1|4|16|48|256|1024|4096>] [--warmup <0..={MAX_WARMUP}>] [--frames <1..={MAX_FRAMES}>]"
    )
}

fn composition<'a>(mesh: &'a Mesh, instances: &'a [Transform3D]) -> Composition<'a, 1> {
    Composition {
        clear: CLEAR,
        camera: CAMERA,
        layers: [Layer::IndexedWorld(mesh, instances, None)],
    }
}

fn main() -> DrawResult {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{}", usage_text());
        return Ok(());
    }
    let config = match parse_args(&args) {
        Ok(config) => config,
        Err(()) => {
            eprintln!("{}", usage_text());
            std::process::exit(2);
        }
    };
    let prep_start = Instant::now();
    let mesh = build_mesh()?;
    let bases = layout(config.count);
    let checksum = scene_signature(&mesh, &bases, &config);
    let prep_ns = prep_start.elapsed().as_nanos();
    let cold_start = Instant::now();
    let summary = with_window::<1, _>(c"Risco | Instances", [800, 520], |window, renderer| {
        let mut instances = vec![Transform3D::IDENTITY; config.count];
        let renderer_name =
            profile::sanitize_renderer(renderer.name().to_str().unwrap_or("unknown"));
        // Block for the first usable size instead of polling for it.
        let mut size = [0, 0];
        loop {
            match window.wait()? {
                Event::Close => {
                    let (rss_kib, hwm_kib) = self_memory();
                    return Ok(Summary {
                        renderer_name,
                        size,
                        early_close: true,
                        rss_kib,
                        hwm_kib,
                        ..Default::default()
                    });
                }
                Event::Redraw { size: seen, .. } if seen[0] > 0 && seen[1] > 0 => {
                    size = seen;
                    break;
                }
                Event::Redraw { .. } | Event::Idle => {}
            }
        }
        // One uncounted preamble present measures cold setup and the
        // first present. It sits outside warmup and measured totals
        // even when warmup is zero.
        update_instances(&mut instances, &bases, 0);
        let present_start = Instant::now();
        renderer.present(&composition(&mesh, &instances))?;
        let first_present_ns = present_start.elapsed().as_nanos();
        let cold_ns = cold_start.elapsed().as_nanos();
        let (mut warmup_presented, mut presented, mut resized, mut early_close) =
            (0, 0, false, false);
        let (mut geometry_ns, mut present_ns) = (0u128, 0u128);
        // Sample storage is reserved before the timed loop so pushing a
        // measured sample cannot allocate inside it.
        let mut geometry_samples = profile::Samples::with_capacity(config.frames);
        let mut present_samples = profile::Samples::with_capacity(config.frames);
        let mut frame_samples = profile::Samples::with_capacity(config.frames);
        let mut alloc_measured = false;
        for i in 0..config.warmup + config.frames {
            match window.poll()? {
                Event::Close => {
                    early_close = true;
                    break;
                }
                Event::Redraw { size: seen, .. } if seen != size => {
                    resized = true;
                    break;
                }
                _ => {}
            }
            if i == config.warmup {
                // Bracket only the measured frames for the counting
                // allocator. This binary is benchmark-only, so the
                // meter may live here. It charges the calling thread.
                alloc_meter::reset_cost();
                alloc_measured = true;
            }
            let geometry_start = Instant::now();
            update_instances(&mut instances, &bases, i + 1);
            let geometry = geometry_start.elapsed().as_nanos();
            let present_start = Instant::now();
            renderer.present(&composition(&mesh, &instances))?;
            let present = present_start.elapsed().as_nanos();
            if i < config.warmup {
                warmup_presented += 1;
            } else {
                presented += 1;
                geometry_ns += geometry;
                present_ns += present;
                geometry_samples.push(geometry);
                present_samples.push(present);
                frame_samples.push(geometry + present);
            }
        }
        let (alloc_calls, alloc_bytes) = if alloc_measured {
            alloc_meter::cost()
        } else {
            (0, 0)
        };
        let (rss_kib, hwm_kib) = self_memory();
        Ok(Summary {
            renderer_name,
            size,
            warmup_presented,
            presented,
            resized,
            early_close,
            cold_ns,
            first_present_ns,
            geometry_ns,
            present_ns,
            geometry_stats: geometry_samples.stats(),
            present_stats: present_samples.stats(),
            frame_stats: frame_samples.stats(),
            alloc_calls,
            alloc_bytes,
            alloc_measured,
            rss_kib,
            hwm_kib,
        })
    })?;
    let software = profile::is_software_renderer(&summary.renderer_name);
    let complete = profile::is_complete(
        config.warmup,
        summary.warmup_presented,
        config.frames,
        summary.presented,
        summary.resized || summary.early_close || software,
        true,
    );
    let outcome = if complete {
        "complete"
    } else if summary.early_close {
        "early_close"
    } else if summary.resized {
        "resized"
    } else if software {
        "software_rendering"
    } else {
        "incomplete"
    };
    let backend = if cfg!(feature = "vulkan") {
        "vulkan"
    } else {
        "opengl"
    };
    let mut row = format!(
        "instances-v1 renderer={backend} renderer_name={} commit={} count={} warmup={} frames={} presented={} warmup_presented={} complete={} outcome={outcome} resized={} early_close={} software={} width={} height={} vertices={} indices={} prep_ns={prep_ns} cold_ns={} first_present_ns={} geometry_ns={} present_ns={} geometry_ns_per_frame={} present_ns_per_frame={}",
        summary.renderer_name,
        profile::commit_id(),
        config.count,
        config.warmup,
        config.frames,
        summary.presented,
        summary.warmup_presented,
        u8::from(complete),
        u8::from(summary.resized),
        u8::from(summary.early_close),
        u8::from(software),
        summary.size[0],
        summary.size[1],
        mesh.vertices().len(),
        mesh.indices().len(),
        summary.cold_ns,
        summary.first_present_ns,
        summary.geometry_ns,
        summary.present_ns,
        summary.geometry_ns / summary.presented.max(1) as u128,
        summary.present_ns / summary.presented.max(1) as u128,
    );
    for (prefix, stats) in [
        ("geometry", summary.geometry_stats),
        ("present", summary.present_stats),
        ("frame", summary.frame_stats),
    ] {
        profile::push_stats(&mut row, prefix, stats);
    }
    row.push_str(&format!(
        " alloc_calls={} alloc_bytes={} alloc_measured={} rss_kib={} hwm_kib={} mem_source={} checksum={checksum:016x}",
        summary.alloc_calls,
        summary.alloc_bytes,
        u8::from(summary.alloc_measured),
        summary.rss_kib,
        summary.hwm_kib,
        if summary.rss_kib > 0 || summary.hwm_kib > 0 {
            "proc_self_status"
        } else {
            "unavailable"
        },
    ));
    println!("{row}");
    if !complete {
        eprintln!("instances run incomplete: outcome={outcome}");
        std::process::exit(1);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|v| (*v).to_owned()).collect()
    }

    fn cfg(count: usize, warmup: usize, frames: usize) -> Config {
        Config {
            count,
            warmup,
            frames,
        }
    }

    #[test]
    fn mesh_is_deterministic_shared_and_unit_sized() {
        let mesh = build_mesh().unwrap();
        let again = build_mesh().unwrap();
        assert_eq!(mesh.vertices().len(), 18);
        assert_eq!(mesh.indices().len(), 96);
        assert_eq!(mesh.indices().iter().max(), Some(&17));
        assert_eq!(again.indices(), mesh.indices());
        assert_eq!(again.vertices(), mesh.vertices());
        for vertex in mesh.vertices() {
            let len = vertex.position.iter().map(|v| v * v).sum::<f32>().sqrt();
            assert!((len - 1.).abs() < 1e-6 && vertex.position.iter().all(|v| v.is_finite()));
            assert_eq!(vertex.color, color_for(vertex.position));
        }
        for (i, a) in mesh.vertices().iter().enumerate() {
            for b in &mesh.vertices()[i + 1..] {
                assert_ne!(a.position.map(f32::to_bits), b.position.map(f32::to_bits));
            }
        }
        for face in mesh.indices().as_chunks::<3>().0 {
            assert!(face[0] != face[1] && face[1] != face[2] && face[2] != face[0]);
        }
    }

    #[test]
    fn layout_animation_and_grid_stay_in_the_frustum() {
        let half_height = 0.5 * CAMERA.distance;
        let halves = [half_height * WIDTH / HEIGHT, half_height];
        let mesh = build_mesh().unwrap();
        for &count in &ALLOWED_COUNTS {
            let bases = layout(count);
            assert_eq!(bases.len(), count);
            let mut instances = vec![Transform3D::IDENTITY; count];
            let mut repeat = vec![Transform3D::IDENTITY; count];
            for frame in [0usize, 1, 7, 123] {
                update_instances(&mut instances, &bases, frame);
                update_instances(&mut repeat, &bases, frame);
                for (base, transform) in bases.iter().zip(&instances) {
                    transform.validate().unwrap();
                    assert!(base.center[0].abs() + base.scale <= halves[0] + 1e-4);
                    assert!(base.center[1].abs() + base.scale <= halves[1] + 1e-4);
                    for vertex in mesh.vertices() {
                        let p = transform.transform_point(vertex.position);
                        assert!(p.iter().all(|v| v.is_finite()));
                        assert!(p[0].abs() <= halves[0] + 1e-3 && p[1].abs() <= halves[1] + 1e-3);
                    }
                }
            }
            assert!(
                instances
                    .iter()
                    .zip(&repeat)
                    .all(|(a, b)| a.to_array() == b.to_array())
            );
            update_instances(&mut repeat, &bases, 124);
            assert!(
                instances
                    .iter()
                    .zip(&repeat)
                    .any(|(a, b)| a.to_array() != b.to_array())
            );
        }
    }

    #[test]
    fn signature_samples_first_middle_and_last_measured_frames() {
        let mesh = build_mesh().unwrap();
        let config = cfg(48, 2, 3);
        assert_eq!(signature_frames(&config), [3, 4, 5]);
        assert_eq!(signature_frames(&cfg(48, 0, 1)), [1, 1, 1]);
        assert_eq!(signature_frames(&cfg(48, 5, 20)), [6, 15, 25]);
        let bases = layout(config.count);
        let first = scene_signature(&mesh, &bases, &config);
        assert_eq!(first, scene_signature(&mesh, &bases, &config));
        for changed in [cfg(48, 3, 3), cfg(48, 2, 4), cfg(16, 2, 3)] {
            assert_ne!(
                first,
                scene_signature(&mesh, &layout(changed.count), &changed)
            );
        }
    }

    #[test]
    fn arguments_are_bounded() {
        assert_eq!(parse_args(&[]).unwrap(), cfg(256, 20, 120));
        let full = args(&["--count", "4096", "--warmup", "0", "--frames", "1"]);
        assert_eq!(parse_args(&full).unwrap(), cfg(4096, 0, 1));
        for bad in [
            args(&["--count", "0"]),
            args(&["--count", "2"]),
            args(&["--count", "4097"]),
            args(&["--count", "abc"]),
            args(&["--count"]),
            args(&["256"]),
            args(&["--unknown", "1"]),
            args(&["--warmup", "601"]),
            args(&["--frames", "0"]),
            args(&["--frames", "3601"]),
            args(&["--frames", "-1"]),
        ] {
            assert_eq!(parse_args(&bad), Err(()), "{bad:?}");
        }
        assert_eq!(
            profile::sanitize_renderer("llvmpipe (LLVM 17)"),
            "llvmpipe__LLVM_17_"
        );
        assert_eq!(profile::sanitize_renderer(""), "unknown");
    }
}
