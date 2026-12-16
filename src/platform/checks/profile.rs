use super::{
    ALLOCATED, BINDS, Connection, DRAWS, Gpu, MeasuringGuard, requested_by_heap, take_upload_stats,
};
use crate::{Batch, Camera, Composition, DrawResult, Event, Layer, Rect};
use std::cell::RefCell;

#[allow(dead_code)]
#[path = "../../../bench/profile.rs"]
mod bench_profile;
use bench_profile::Samples;

const GRID: usize = 128;
const RETAINED_FRAMES: usize = 24;
const EDIT_FRAMES: usize = 12;
const RERECORD_FRAMES: usize = 12;
const GPU_FRAMES: usize = 16;
const READBACK_FRAMES: usize = 3;
const MAX_TRACK_FRAMES: usize = 40;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Phase {
    Acquire,
    Fence,
    Prepare,
    Record,
    Submit,
    Present,
    Readback,
}

const PHASES: [(Phase, &str); 7] = [
    (Phase::Acquire, "acquire"),
    (Phase::Fence, "fence"),
    (Phase::Prepare, "prepare"),
    (Phase::Record, "record"),
    (Phase::Submit, "submit"),
    (Phase::Present, "present"),
    (Phase::Readback, "readback"),
];

// One valid sample per phase per frame. A second end for a phase
// already sampled marks overflow instead of overwriting.
#[derive(Clone, Copy)]
pub(crate) struct Snapshot {
    samples: [Option<u64>; 7],
    overflow: bool,
}

struct Sampler {
    enabled: bool,
    starts: [Option<std::time::Instant>; 7],
    samples: [Option<u64>; 7],
    overflow: bool,
}

impl Sampler {
    const fn new() -> Self {
        Self {
            enabled: false,
            starts: [None; 7],
            samples: [None; 7],
            overflow: false,
        }
    }
}

thread_local! {
    static SAMPLER: RefCell<Sampler> = const { RefCell::new(Sampler::new()) };
}

pub(crate) fn profile_begin_frame() {
    SAMPLER.with(|sampler| {
        let mut sampler = sampler.borrow_mut();
        sampler.enabled = true;
        sampler.starts = [None; 7];
        sampler.samples = [None; 7];
        sampler.overflow = false;
    });
}

pub(crate) fn profile_end_frame() -> Snapshot {
    SAMPLER.with(|sampler| {
        let mut sampler = sampler.borrow_mut();
        sampler.enabled = false;
        sampler.starts = [None; 7];
        let snapshot = Snapshot {
            samples: sampler.samples,
            overflow: sampler.overflow,
        };
        sampler.samples = [None; 7];
        sampler.overflow = false;
        snapshot
    })
}

pub(crate) fn profile_begin(phase: Phase) {
    SAMPLER.with(|sampler| {
        let mut sampler = sampler.borrow_mut();
        if sampler.enabled {
            sampler.starts[phase as usize] = Some(std::time::Instant::now());
        }
    });
}

pub(crate) fn profile_end(phase: Phase) {
    SAMPLER.with(|sampler| {
        let mut sampler = sampler.borrow_mut();
        if sampler.enabled
            && let Some(start) = sampler.starts[phase as usize].take()
        {
            let index = phase as usize;
            if sampler.samples[index].is_some() {
                sampler.overflow = true;
            } else {
                let ns = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);
                sampler.samples[index] = Some(ns);
            }
        }
    });
}

struct Bucket {
    frames: usize,
    phases: [Samples; 7],
    counts: [usize; 7],
    draw_calls: usize,
    draw_vertices: usize,
    binds: [usize; 3],
    upload_bytes: usize,
    upload_copies: usize,
    allocated: usize,
    heap_delta: [u64; 16],
}

impl Bucket {
    fn new(capacity: usize) -> Self {
        Self {
            frames: 0,
            phases: std::array::from_fn(|_| Samples::with_capacity(capacity)),
            counts: [0; 7],
            draw_calls: 0,
            draw_vertices: 0,
            binds: [0; 3],
            upload_bytes: 0,
            upload_copies: 0,
            allocated: 0,
            heap_delta: [0; 16],
        }
    }

    fn records(&self) -> usize {
        self.counts[Phase::Record as usize]
    }

    fn heap_delta_total(&self) -> u64 {
        self.heap_delta.iter().sum()
    }
}

#[derive(Clone, Copy, Default)]
struct ImageState {
    seen: bool,
    cold_done: bool,
    settled: bool,
}

fn search_complete(
    available: usize,
    states: &[ImageState],
    done: impl Fn(&ImageState) -> bool,
) -> bool {
    available > 0 && states.len() == available && states.iter().all(|s| s.seen && done(s))
}

struct FrameMeters {
    draw_calls: usize,
    draw_vertices: usize,
    upload_bytes: usize,
    upload_copies: usize,
    records: usize,
}

fn drain_meters(heap_prev: &mut [u64; 16]) {
    DRAWS.take();
    BINDS.take();
    ALLOCATED.take();
    take_upload_stats();
    *heap_prev = requested_by_heap();
}

fn record_frame(
    bucket: &mut Bucket,
    snapshot: &Snapshot,
    heap_prev: &mut [u64; 16],
) -> FrameMeters {
    assert!(!snapshot.overflow, "duplicate phase sample in one frame");
    for (phase, _) in PHASES {
        let sample = snapshot.samples[phase as usize];
        if matches!(
            phase,
            Phase::Acquire | Phase::Fence | Phase::Prepare | Phase::Submit | Phase::Present
        ) {
            assert!(
                sample.is_some(),
                "phase {phase:?} must sample once per frame"
            );
        }
        if let Some(ns) = sample {
            let index = phase as usize;
            bucket.counts[index] += 1;
            bucket.phases[index].push(u128::from(ns));
        }
    }
    bucket.frames += 1;
    let draws = DRAWS.take();
    bucket.draw_calls += draws.0;
    bucket.draw_vertices += draws.1;
    let binds = BINDS.take();
    for (dst, src) in bucket.binds.iter_mut().zip(binds) {
        *dst += src;
    }
    let (upload_bytes, upload_copies) = take_upload_stats();
    bucket.upload_bytes += upload_bytes;
    bucket.upload_copies += upload_copies;
    bucket.allocated += ALLOCATED.take();
    let heap_now = requested_by_heap();
    for (dst, (&now, &prev)) in bucket
        .heap_delta
        .iter_mut()
        .zip(heap_now.iter().zip(heap_prev.iter()))
    {
        *dst += now.saturating_sub(prev);
    }
    *heap_prev = heap_now;
    FrameMeters {
        draw_calls: draws.0,
        draw_vertices: draws.1,
        upload_bytes,
        upload_copies,
        records: usize::from(snapshot.samples[Phase::Record as usize].is_some()),
    }
}

fn flat_scene<'a>(batch: &'a Batch, camera: Camera) -> Composition<'a, 3> {
    Composition {
        clear: [0, 0, 0, 255],
        camera,
        layers: [Layer::Flat(batch), Layer::Empty, Layer::Empty],
    }
}

fn push_bucket(row: &mut String, name: &str, bucket: &mut Bucket) {
    row.push_str(&format!(
        " {name}_frames={} {name}_records={} {name}_draw_calls={} {name}_draw_vertices={} {name}_bind_vertex={} {name}_bind_pipeline={} {name}_push_matrix={} {name}_upload_bytes={} {name}_upload_copies={} {name}_allocated_bytes={} {name}_heap_delta_bytes={}",
        bucket.frames,
        bucket.records(),
        bucket.draw_calls,
        bucket.draw_vertices,
        bucket.binds[0],
        bucket.binds[1],
        bucket.binds[2],
        bucket.upload_bytes,
        bucket.upload_copies,
        bucket.allocated,
        bucket.heap_delta_total(),
    ));
    for (phase, label) in PHASES {
        let stats = bucket.phases[phase as usize].stats();
        row.push_str(&format!(" {name}_{label}_n={}", stats.n));
        bench_profile::push_stats(row, &format!("{name}_{label}"), stats);
    }
}

#[test]
fn incomplete_search_needs_every_available_image() {
    let mut states = vec![ImageState::default(); 5];
    states[2].seen = true;
    states[2].cold_done = true;
    assert!(!search_complete(5, &states, |s| s.cold_done));
    assert!(!search_complete(0, &[], |s| s.cold_done));
    for state in &mut states {
        state.seen = true;
        state.cold_done = true;
    }
    assert!(search_complete(5, &states, |s| s.cold_done));
}

#[test]
fn duplicate_phase_sample_marks_overflow() {
    profile_begin_frame();
    for _ in 0..2 {
        profile_begin(Phase::Acquire);
        profile_end(Phase::Acquire);
    }
    let snapshot = profile_end_frame();
    assert!(snapshot.overflow);
    assert!(snapshot.samples[Phase::Acquire as usize].is_some());
    assert!(snapshot.samples[Phase::Record as usize].is_none());
}

#[test]
#[ignore = "requires RISCO_FRAME_PROFILE=1, a Wayland compositor and GPU readback"]
fn vulkan_frame_profile() -> DrawResult {
    if std::env::var("RISCO_FRAME_PROFILE").ok().as_deref() != Some("1") {
        eprintln!("RISCO_FRAME_PROFILE_SKIPPED opt_in=RISCO_FRAME_PROFILE=1");
        return Ok(());
    }
    let _guard = MeasuringGuard::new();
    Connection::with_window(c"Risco frame profile", [320, 240], |window| {
        let mut gpu = Gpu::open(window)?;
        let mut batch = Batch::default();
        batch.reserve_triangles(GRID * GRID * 2)?;
        for row in 0..GRID {
            for col in 0..GRID {
                batch.canvas().rect(
                    Rect::new(col as f32 * 2., row as f32 * 2., 2., 2.),
                    [col as u8, row as u8, 128, 255],
                )?;
            }
        }
        batch.retain();
        let vertices = batch.vertices().len();
        let full_bytes = size_of_val(batch.vertices());
        let renderer = gpu.renderer().to_string_lossy().into_owned();
        let software = ["llvmpipe", "softpipe", "swrast", "software"]
            .iter()
            .any(|needle| renderer.to_ascii_lowercase().contains(needle));
        assert!(!software, "software renderer would invalidate the profile");
        let (valid_bits, period_ns) = gpu.timestamp_support();
        let available = gpu.image_count();
        let extent0 = gpu.framebuffer_extent();
        let size0 = window.size();
        let mut heap_prev = requested_by_heap();
        drain_meters(&mut heap_prev);
        let heap_start = heap_prev;
        let mut cold = Bucket::new(available.max(1));
        let mut scratch = Bucket::new(MAX_TRACK_FRAMES);
        let mut retained = Bucket::new(RETAINED_FRAMES);
        let mut edited = Bucket::new(EDIT_FRAMES);
        let mut rerecord = Bucket::new(RERECORD_FRAMES);
        let mut states = vec![ImageState::default(); available];
        let mut observed = 0usize;

        macro_rules! frame {
            ($scene:expr) => {{
                window.request_frame()?;
                profile_begin_frame();
                gpu.render($scene)?;
                let snapshot = profile_end_frame();
                assert!(matches!(window.wait()?, Event::Redraw { .. }));
                assert_eq!(gpu.framebuffer_extent(), extent0, "framebuffer resized");
                assert_eq!(window.size(), size0, "window resized");
                assert!(
                    snapshot.samples[Phase::Readback as usize].is_none(),
                    "readback stays in its own pass"
                );
                let image = gpu.image_index();
                assert!(image < available, "image index outside tracked range");
                (image, snapshot)
            }};
        }

        // Cold pass. A first frame for an image must upload in full
        // and record once. Repeats must do neither. If the bounded
        // search ends before every available image is cold, stop
        // with an incomplete status and emit no profile row.
        for _ in 0..MAX_TRACK_FRAMES {
            let scene = flat_scene(&batch, Camera::default());
            let (image, snapshot) = frame!(&scene);
            let first = !states[image].seen;
            if first {
                states[image].seen = true;
                observed += 1;
            }
            let meters = if first {
                record_frame(&mut cold, &snapshot, &mut heap_prev)
            } else {
                record_frame(&mut scratch, &snapshot, &mut heap_prev)
            };
            if first {
                assert_eq!(meters.records, 1, "cold image must record");
                assert_eq!(meters.draw_calls, 1);
                assert_eq!(meters.draw_vertices, vertices);
                assert_eq!(meters.upload_bytes, full_bytes);
                assert_eq!(meters.upload_copies, 1);
                states[image].cold_done = true;
            } else {
                assert_eq!(meters.records, 0, "warm image must reuse recording");
                assert_eq!(meters.upload_bytes, 0, "warm image must not upload");
            }
            if search_complete(available, &states, |s| s.cold_done) {
                break;
            }
        }
        if !search_complete(available, &states, |s| s.cold_done) {
            eprintln!(
                "RISCO_FRAME_PROFILE_INCOMPLETE reason=cold images_observed={observed} images_available={available} framebuffer_width={} framebuffer_height={}",
                extent0[0], extent0[1]
            );
            return Ok(());
        }

        for _ in 0..RETAINED_FRAMES {
            let scene = flat_scene(&batch, Camera::default());
            let (_, snapshot) = frame!(&scene);
            record_frame(&mut retained, &snapshot, &mut heap_prev);
        }
        for step in 0..EDIT_FRAMES {
            let color = [step as u8, 7, 128, 255];
            for vertex in batch.edit(0..6).expect("retained range") {
                vertex.color = color;
            }
            let scene = flat_scene(&batch, Camera::default());
            let (_, snapshot) = frame!(&scene);
            record_frame(&mut edited, &snapshot, &mut heap_prev);
        }

        // Settle pass. An image is settled only after a post-edit
        // frame for that image uploads nothing and records nothing.
        scratch = Bucket::new(MAX_TRACK_FRAMES);
        for _ in 0..MAX_TRACK_FRAMES {
            let scene = flat_scene(&batch, Camera::default());
            let (image, snapshot) = frame!(&scene);
            let meters = record_frame(&mut scratch, &snapshot, &mut heap_prev);
            states[image].settled = meters.upload_bytes == 0 && meters.records == 0;
            if search_complete(available, &states, |s| s.settled) {
                break;
            }
        }
        if !search_complete(available, &states, |s| s.settled) {
            eprintln!(
                "RISCO_FRAME_PROFILE_INCOMPLETE reason=edit_settle images_observed={observed} images_available={available} framebuffer_width={} framebuffer_height={}",
                extent0[0], extent0[1]
            );
            return Ok(());
        }

        for step in 0..RERECORD_FRAMES {
            let camera = Camera {
                distance: 6. + step as f32 * 0.01,
                pitch_degrees: 0.,
            };
            let scene = Composition {
                clear: [0, 0, 0, 255],
                camera,
                layers: [Layer::World(&batch), Layer::Empty, Layer::Empty],
            };
            let (_, snapshot) = frame!(&scene);
            record_frame(&mut rerecord, &snapshot, &mut heap_prev);
        }

        // GPU pass, serialized by the fence wait inside the query
        // read. Sampling stays off, and meters drain afterwards so
        // this pass cannot leak into the readback bucket.
        let gpu_supported = valid_bits > 0 && period_ns.is_finite() && period_ns > 0.;
        let mut gpu_samples = Samples::with_capacity(GPU_FRAMES);
        if gpu_supported {
            for _ in 0..GPU_FRAMES {
                let scene = flat_scene(&batch, Camera::default());
                window.request_frame()?;
                gpu.render(&scene)?;
                let ns = gpu.gpu_duration_ns()?;
                gpu_samples.push(ns.round().max(0.) as u128);
                assert!(matches!(window.wait()?, Event::Redraw { .. }));
            }
        }
        drain_meters(&mut heap_prev);

        let mut readback = Bucket::new(READBACK_FRAMES);
        let mut readback_walls = Samples::with_capacity(READBACK_FRAMES);
        for _ in 0..READBACK_FRAMES {
            let scene = flat_scene(&batch, Camera::default());
            window.request_frame()?;
            profile_begin_frame();
            let started = std::time::Instant::now();
            let pixels = gpu.render_pixels(&scene)?;
            readback_walls.push(started.elapsed().as_nanos());
            let snapshot = profile_end_frame();
            assert!(matches!(window.wait()?, Event::Redraw { .. }));
            record_frame(&mut readback, &snapshot, &mut heap_prev);
            assert_eq!(
                readback.counts[Phase::Readback as usize],
                readback.frames,
                "readback phase must sample once per readback frame"
            );
            let [w, h] = window.size().map(|n| n as usize);
            assert_eq!(pixels.len(), w * h * 4);
            let top = (h - 1) * w * 4;
            assert!(pixels[top + 2].abs_diff(128) <= 1);
        }

        assert_eq!(gpu.framebuffer_extent(), extent0, "framebuffer resized");
        assert_eq!(cold.frames, observed);
        assert_eq!(observed, available);
        assert_eq!(cold.records(), observed);
        assert_eq!(cold.draw_calls, observed);
        assert_eq!(cold.draw_vertices, observed * vertices);
        assert_eq!(cold.upload_bytes, observed * full_bytes);
        assert_eq!(cold.upload_copies, observed);
        assert!(cold.heap_delta_total() > 0);
        assert_eq!(retained.frames, RETAINED_FRAMES);
        assert_eq!(retained.records(), 0);
        assert_eq!(retained.draw_calls, 0);
        assert_eq!(retained.upload_bytes, 0);
        assert_eq!(retained.allocated, 0);
        assert_eq!(edited.frames, EDIT_FRAMES);
        assert_eq!(edited.records(), 0);
        assert!(edited.upload_bytes > 0 && edited.upload_copies >= EDIT_FRAMES);
        assert!(edited.upload_bytes <= EDIT_FRAMES * 6 * 2 * size_of::<crate::Vertex>());
        assert_eq!(rerecord.frames, RERECORD_FRAMES);
        assert_eq!(rerecord.records(), RERECORD_FRAMES);
        assert_eq!(rerecord.draw_calls, RERECORD_FRAMES);
        assert_eq!(rerecord.upload_bytes, 0, "settled images upload nothing");
        assert_eq!(readback.frames, READBACK_FRAMES);

        let evidence = gpu.memory_evidence();
        let heap_now = requested_by_heap();
        let mut heap_deltas = [0u64; 16];
        for index in 0..16 {
            heap_deltas[index] = heap_now[index].saturating_sub(heap_start[index]);
        }
        let mut row = format!(
            "RISCO_FRAME_PROFILE renderer={renderer:?} valid_bits={valid_bits} period_ns={period_ns} framebuffer_width={} framebuffer_height={} window_width={} window_height={} vertices={vertices} images_observed={observed} images_available={available} gpu_supported={} gpu_serialized=1 readback_separate=1 heap_delta_by_heap={heap_deltas:?} memory_evidence={evidence:?}",
            extent0[0],
            extent0[1],
            size0[0],
            size0[1],
            u8::from(gpu_supported),
        );
        push_bucket(&mut row, "cold", &mut cold);
        push_bucket(&mut row, "retained", &mut retained);
        push_bucket(&mut row, "edited", &mut edited);
        push_bucket(&mut row, "rerecord", &mut rerecord);
        push_bucket(&mut row, "readback", &mut readback);
        let gpu_stats = gpu_samples.stats();
        row.push_str(&format!(" gpu_n={}", gpu_stats.n));
        bench_profile::push_stats(&mut row, "gpu", gpu_stats);
        let wall_stats = readback_walls.stats();
        bench_profile::push_stats(&mut row, "readback_wall", wall_stats);
        eprintln!("{row}");
        Ok(())
    })
}
