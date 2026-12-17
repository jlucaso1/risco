use super::{
    Upload,
    tests::{assert_matches, blank_dst},
};
use crate::{Batch, Vertex};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    mem::MaybeUninit,
    ops::Range,
    time::Instant,
};

const IMAGES: usize = 5;
const EQUAL_TOTAL: usize = 49_152;
const OBJECT_VERTICES: usize = 48;
const EQUAL_COUNTS: [usize; 8] = [1, 2, 4, 8, 16, 64, 256, 1024];
const OBJECT_COUNTS: [usize; 6] = [16, 64, 256, 1024, 4096, 8192];

// All allocations made during setup live until the end of the scenario.
// Reject a change to that invariant before treating the sum as the peak.
#[derive(Clone, Copy, Default)]
struct Setup {
    calls: usize,
    bytes: usize,
    released: bool,
}

thread_local! {
    static SETUP: Cell<Option<Setup>> = const { Cell::new(None) };
}

fn count(allocation: Option<usize>) {
    if let Some(mut setup) = SETUP.get() {
        if let Some(bytes) = allocation {
            setup.calls = setup.calls.saturating_add(1);
            setup.bytes = setup.bytes.saturating_add(bytes);
        } else {
            setup.released = true;
        }
        SETUP.set(Some(setup));
    }
}

struct Counting;

#[global_allocator]
static METER: Counting = Counting;

// SAFETY: System owns every block. The thread-local counter has a constant
// initializer, no destructor and never allocates or unwinds.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            count(Some(layout.size()));
        }
        ptr
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        count(None);
        unsafe { System.realloc(ptr, layout, size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        count(None);
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[derive(Clone, Copy)]
enum Pattern {
    Idle,
    Moving,
    Distant2,
    Distant3,
    Clustered3,
    Overlapping,
    ThreeRects,
    FullMark,
}

impl Pattern {
    const ALL: [Self; 8] = [
        Self::Idle,
        Self::Moving,
        Self::Distant2,
        Self::Distant3,
        Self::Clustered3,
        Self::Overlapping,
        Self::ThreeRects,
        Self::FullMark,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Moving => "moving",
            Self::Distant2 => "distant2",
            Self::Distant3 => "distant3",
            Self::Clustered3 => "clustered3",
            Self::Overlapping => "overlapping",
            Self::ThreeRects => "three_rects",
            Self::FullMark => "fullmark",
        }
    }

    fn paint(batch: &mut Batch, range: Range<usize>, frame: u32) {
        for v in batch.edit(range).unwrap() {
            v.color = [
                (frame & 0xff) as u8,
                ((frame >> 8) & 0xff) as u8,
                v.color[2].wrapping_add(1),
                255,
            ];
        }
    }

    fn paint_global(batches: &mut [Batch], per_batch: usize, range: Range<usize>, frame: u32) {
        let (mut start, end) = (range.start, range.end);
        while start < end {
            let batch = start / per_batch;
            let local = start % per_batch;
            let take = (end - start).min(per_batch - local);
            Self::paint(&mut batches[batch], local..local + take, frame);
            start += take;
        }
    }

    fn apply(self, batches: &mut [Batch], per_batch: usize, frame: u32) {
        let total = batches.len() * per_batch;
        let last = per_batch - 3;
        let mid = per_batch / 2 - 1;
        let cluster = per_batch / 2 - 9;
        let edit = |batch: &mut Batch| match self {
            Self::Idle => {}
            Self::Moving => Self::paint(batch, 0..6, frame),
            Self::Distant2 => {
                Self::paint(batch, 0..3, frame);
                Self::paint(batch, last..last + 3, frame);
            }
            Self::Distant3 => {
                Self::paint(batch, 0..3, frame);
                Self::paint(batch, mid..mid + 3, frame);
                Self::paint(batch, last..last + 3, frame);
            }
            Self::Clustered3 => {
                Self::paint(batch, cluster..cluster + 6, frame);
                Self::paint(batch, cluster + 9..cluster + 15, frame);
                Self::paint(batch, cluster + 18..cluster + 24, frame);
            }
            Self::Overlapping => {
                Self::paint(batch, 0..9, frame);
                Self::paint(batch, 6..15, frame);
            }
            Self::ThreeRects => unreachable!("three_rects edits global ranges"),
            Self::FullMark => batch.vertices_mut()[0].color = [(frame & 0xff) as u8, 9, 9, 255],
        };
        match self {
            // The same three 6-vertex rectangles at fixed global positions,
            // whatever the partition. Edit volume stays constant while the
            // ranges land in one batch or in separate batches.
            Self::ThreeRects => {
                for range in [0..6, total / 2..total / 2 + 6, total - 6..total] {
                    Self::paint_global(batches, per_batch, range, frame);
                }
            }
            _ => batches.iter_mut().for_each(edit),
        }
    }
}

fn median(mut values: [u128; 5]) -> u128 {
    values.sort_unstable();
    values[2]
}

// Simulated work only. Writes land in heap destinations through the same
// Upload::write code as Frame::prepare. No fence wait, mapped-memory write,
// command recording or queue submission runs here. Every upload, the initial
// ones included, is checked against a full copy outside the timed windows and
// on the same live buffers.
fn scale_row(sweep: &'static str, count: usize, per_batch: usize, pattern: Pattern) {
    use crate::platform::checks::take_upload;
    let total = count * per_batch;
    SETUP.set(Some(Setup::default()));
    let mut batches: Vec<Batch> = Vec::with_capacity(count);
    for b in 0..count {
        let mut batch = Batch::default();
        batch.reserve_triangles(per_batch / 3).unwrap();
        for t in 0..per_batch / 3 {
            let mut face = [Vertex::default(); 3];
            for (slot, v) in face.iter_mut().enumerate() {
                let n = (b * per_batch + t * 3 + slot) as u32;
                *v = Vertex::new([n as f32, 0., 0.], [n as u8, (n >> 8) as u8, 1, 255]);
            }
            batch.triangle(face).unwrap();
        }
        batch.retain();
        batches.push(batch);
    }
    let mut slots: Vec<Upload> = Vec::with_capacity(IMAGES * count);
    slots.resize_with(IMAGES * count, Upload::default);
    let mut dsts: [Vec<MaybeUninit<Vertex>>; IMAGES] = std::array::from_fn(|_| blank_dst(total));
    let Setup {
        calls: setup_allocations,
        bytes: peak_live_bytes,
        released,
    } = SETUP.take().unwrap();
    assert!(!released, "setup released or reallocated storage");
    let destination_bytes = IMAGES * total * size_of::<Vertex>();
    let workload_bytes_calculated = total * size_of::<Vertex>() + destination_bytes;
    for (image, dst) in dsts.iter_mut().enumerate() {
        for (i, batch) in batches.iter().enumerate() {
            slots[image * count + i].write(dst, i * per_batch, batch);
            assert_matches(dst, i * per_batch, batch, 0, image as u32);
        }
    }
    take_upload();
    let reps = (65_536 / count.max(1))
        .min(4_194_304 / total.max(1))
        .clamp(8, 65_536);
    let (mut builds, mut uploads) = ([0u128; 5], [0u128; 5]);
    let (mut bytes_rounds, mut full_rounds, mut copy_rounds) =
        ([0usize; 5], [0usize; 5], [0usize; 5]);
    for round in 0..6usize {
        let (mut build_ns, mut upload_ns, mut bytes, mut full, mut copies) =
            (0u128, 0u128, 0usize, 0usize, 0usize);
        for rep in 0..reps {
            let frame = round as u32 * reps as u32 + rep as u32 + 1;
            let started = Instant::now();
            pattern.apply(&mut batches, per_batch, frame);
            build_ns += started.elapsed().as_nanos();
            let image = (round * reps + rep) % IMAGES;
            let started = Instant::now();
            for (i, batch) in batches.iter().enumerate() {
                slots[image * count + i].write(&mut dsts[image], i * per_batch, batch);
                let copied = take_upload();
                bytes += copied;
                copies += usize::from(copied > 0);
                full += usize::from(copied == per_batch * 16);
            }
            upload_ns += started.elapsed().as_nanos();
            for (i, batch) in batches.iter().enumerate() {
                assert_matches(&dsts[image], i * per_batch, batch, frame, image as u32);
            }
        }
        std::hint::black_box(&batches);
        if let Some(slot) = round.checked_sub(1) {
            builds[slot] = build_ns;
            uploads[slot] = upload_ns;
            bytes_rounds[slot] = bytes / reps;
            full_rounds[slot] = full / reps;
            copy_rounds[slot] = copies / reps;
        }
    }
    println!(
        "{sweep},{},{count},{per_batch},{total},{IMAGES},{reps},{},{},{},{},{},{peak_live_bytes},{setup_allocations},{workload_bytes_calculated},{destination_bytes}",
        pattern.name(),
        median(builds) / reps as u128,
        median(uploads) / reps as u128,
        median(bytes_rounds.map(|b| b as u128)),
        median(full_rounds.map(|b| b as u128)),
        median(copy_rounds.map(|b| b as u128)),
    );
}

#[test]
#[ignore = "opt-in scale benchmark. Set RISCO_SCALE_BENCH=1 and run with --ignored --nocapture"]
fn scale_benchmark() {
    let mode = std::env::var("RISCO_SCALE_BENCH").unwrap_or_default();
    if mode != "1" && mode != "budget" {
        return;
    }
    println!(
        "\nsweep,pattern,batches,vertices_per_batch,total_vertices,images,reps_per_round,build_ns_per_frame,upload_ns_per_frame,bytes_per_frame,full_uploads_per_frame,copy_writes_per_frame,peak_live_bytes_measured,setup_allocations_measured,workload_bytes_calculated,destination_bytes"
    );
    // The budget rows are the upload rows gated by tools/budgets.json.
    // Keep the row set and the budget file in sync.
    const BUDGET_ROWS: [(&str, Pattern, usize); 11] = [
        ("equal", Pattern::Idle, 64),
        ("equal", Pattern::Idle, 1024),
        ("equal", Pattern::Moving, 64),
        ("equal", Pattern::Moving, 1024),
        ("objects", Pattern::Moving, 8192),
        ("equal", Pattern::Distant2, 64),
        ("equal", Pattern::Distant3, 64),
        ("equal", Pattern::Clustered3, 1024),
        ("equal", Pattern::ThreeRects, 1),
        ("equal", Pattern::ThreeRects, 64),
        ("equal", Pattern::ThreeRects, 1024),
    ];
    let mut specs: Vec<(&str, Pattern, usize, usize)> = Vec::new();
    if mode == "budget" {
        for &(sweep, pattern, count) in &BUDGET_ROWS {
            let per_batch = if sweep == "equal" {
                EQUAL_TOTAL / count
            } else {
                OBJECT_VERTICES
            };
            specs.push((sweep, pattern, count, per_batch));
        }
    } else {
        for pattern in Pattern::ALL {
            for count in EQUAL_COUNTS {
                assert!(EQUAL_TOTAL.is_multiple_of(count));
                let per_batch = EQUAL_TOTAL / count;
                assert!(per_batch >= 48 && per_batch.is_multiple_of(3));
                specs.push(("equal", pattern, count, per_batch));
            }
            for count in OBJECT_COUNTS {
                specs.push(("objects", pattern, count, OBJECT_VERTICES));
            }
        }
    }
    let expected = if mode == "budget" {
        BUDGET_ROWS.len()
    } else {
        Pattern::ALL.len() * (EQUAL_COUNTS.len() + OBJECT_COUNTS.len())
    };
    let mut rows = 0usize;
    for (sweep, pattern, count, per_batch) in specs {
        scale_row(sweep, count, per_batch, pattern);
        rows += 1;
    }
    assert_eq!(rows, expected);
    eprintln!(
        "simulated heap copies through Upload::write. No fence wait, mapped upload or queue submission is measured. Timers are medians over five rounds after one warmup round and exclude the full-copy checks that run between cycles. Setup allocations and peak live bytes come from a counting allocator that is active only during setup. Workload bytes calculated is total vertex bytes plus destination bytes."
    );
}
