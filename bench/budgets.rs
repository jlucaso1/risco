use super::*;
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    hint::black_box,
};

#[global_allocator]
static ALLOCATOR: Meter = Meter;

struct Meter;

thread_local! {
    static FAIL_NEXT: Cell<bool> = const { Cell::new(false) };
    static COST: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
}

fn charge(size: usize) -> bool {
    if FAIL_NEXT.replace(false) {
        return false;
    }
    let (calls, bytes) = COST.get();
    COST.set((calls.saturating_add(1), bytes.saturating_add(size)));
    true
}

// SAFETY: The counter has no destructor and never allocates. System owns every block.
unsafe impl GlobalAlloc for Meter {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if !charge(layout.size()) {
            return std::ptr::null_mut();
        }
        unsafe { System.alloc(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        if !charge(size) {
            return std::ptr::null_mut();
        }
        unsafe { System.realloc(ptr, layout, size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

fn budget<T>(calls: usize, bytes: usize, work: impl FnOnce() -> T) -> T {
    COST.set((0, 0));
    let result = work();
    let cost = COST.get();
    assert!(
        cost.0 <= calls && cost.1 <= bytes,
        "allocation count and bytes {cost:?} exceed ({calls}, {bytes})"
    );
    result
}

// Stable symbols let Callgrind count only the work inside each function.
#[unsafe(no_mangle)]
#[inline(never)]
fn risco_rects(batch: &mut Batch) {
    for i in 0..64 {
        batch.clear();
        for x in 0..500 {
            batch
                .rect(black_box(x) as f32, 34., 3., 2., [42, i, 158, 255])
                .unwrap();
        }
        black_box(batch.vertices());
    }
}

#[unsafe(no_mangle)]
#[inline(never)]
fn risco_rotate(vertices: &mut [Vertex]) {
    let rot = RotationY::from_sin_cos(0.6, 0.8);
    for _ in 0..64 {
        rot.apply(black_box(vertices));
    }
}

#[unsafe(no_mangle)]
#[inline(never)]
fn risco_frames(scene: &mut Scene, dial: &mut Dial) {
    for i in 0..256 {
        scene.reset();
        draw(scene, [800., 520.], black_box(i as f32 * 0.02), false, dial).unwrap();
        black_box(&*scene);
    }
}

#[unsafe(no_mangle)]
#[inline(never)]
fn risco_pause(scene: &mut Scene, dial: &mut Dial) {
    for i in 0..64 {
        scene.reset();
        draw(scene, [800., 520.], 0., i % 2 == 0, dial).unwrap();
        black_box(&*scene);
    }
}

#[test]
fn failed_growth_preserves_the_retained_batch() {
    let mut scene = Scene::default();
    let b = &mut scene.background;
    FAIL_NEXT.set(true);
    let reserved = b.reserve_triangles(1);
    assert!(!FAIL_NEXT.replace(false) && reserved == Err(risco::Error::OutOfMemory));
    let tri = [Vertex::default(); 3];
    b.triangle(tri).unwrap();
    b.retain();
    FAIL_NEXT.set(true);
    let appended = b.rect(0., 0., 10., 10., [255; 4]);
    assert!(!FAIL_NEXT.replace(false) && appended == Err(risco::Error::OutOfMemory));
    scene.reset();
    assert_eq!(scene.background.vertices(), &tri);
}

#[test]
fn clipped_draw_out_of_memory_preserves_the_whole_batch() {
    let mut scene = Scene::default();
    let tri = [Vertex::default(); 3];
    scene.overlay.triangle(tri).unwrap();
    scene.overlay.retain();
    FAIL_NEXT.set(true);
    let track = Rect::new(100., 100., 112., 64.);
    let result = {
        let mut canvas = scene.canvas();
        canvas
            .clipped(track)
            .translated(100., 100.)
            .rect(Rect::new(80., 8., 48., 48.), [255; 4])
    };
    assert!(!FAIL_NEXT.replace(false) && result == Err(risco::Error::OutOfMemory));
    scene.reset();
    assert_eq!(scene.overlay.vertices(), &tri);
}

#[test]
fn clipped_fast_paths_preserve_the_batch_when_growth_fails() {
    use risco::Point;
    let clip = Rect::new(0., 0., 100., 100.);
    // Fully inside geometry grows through one append on each fast path.
    for kind in 0..3 {
        let mut scene = Scene::default();
        let tri = [Vertex::default(); 3];
        scene.overlay.triangle(tri).unwrap();
        scene.overlay.retain();
        FAIL_NEXT.set(true);
        let result = {
            let mut canvas = scene.canvas();
            let mut clipped = canvas.clipped(clip);
            match kind {
                0 => clipped.triangle(
                    [
                        Point { x: 10., y: 10. },
                        Point { x: 30., y: 10. },
                        Point { x: 20., y: 30. },
                    ],
                    [255; 4],
                ),
                1 => clipped.quad(
                    [
                        Point { x: 10., y: 10. },
                        Point { x: 30., y: 10. },
                        Point { x: 30., y: 30. },
                        Point { x: 10., y: 30. },
                    ],
                    [255; 4],
                ),
                _ => clipped.rect(Rect::new(10., 10., 20., 20.), [255; 4]),
            }
        };
        assert!(
            !FAIL_NEXT.replace(false) && result == Err(risco::Error::OutOfMemory),
            "kind {kind}"
        );
        scene.reset();
        assert_eq!(scene.overlay.vertices(), &tri, "kind {kind}");
    }
    // Fully outside geometry appends nothing, so it attempts no allocation.
    let mut scene = Scene::default();
    let tri = [Vertex::default(); 3];
    scene.overlay.triangle(tri).unwrap();
    scene.overlay.retain();
    FAIL_NEXT.set(true);
    let result = {
        let mut canvas = scene.canvas();
        canvas
            .clipped(clip)
            .rect(Rect::new(200., 200., 20., 20.), [255; 4])
    };
    assert!(
        result == Ok(()) && FAIL_NEXT.replace(false),
        "outside draw allocated"
    );
    scene.reset();
    assert_eq!(scene.overlay.vertices(), &tri);
}

#[test]
fn workload() {
    let mut batch = Batch::default();
    budget(1, 48000, || batch.reserve_triangles(1000).unwrap());
    budget(0, 0, || risco_rects(&mut batch));
    assert_eq!(batch.vertices().len(), 3000);
    assert_eq!(
        batch.vertices()[2999],
        Vertex::new([499., 36., 0.], [42, 63, 158, 255])
    );
    budget(0, 0, || risco_rotate(batch.vertices_mut()));
    assert!(batch.vertices()[2999].position[2].abs() > 1.);
    let (mut scene, mut dial) = budget(0, 0, || (Scene::default(), Dial::new()));
    budget(3, 64800, || {
        draw(&mut scene, [800., 520.], 0., false, &mut dial).unwrap()
    });
    budget(0, 0, || risco_frames(&mut scene, &mut dial));
    assert_eq!(
        [
            scene.background.vertices().len(),
            scene.world.vertices().len(),
            scene.overlay.vertices().len()
        ],
        [2862, 72, 1116]
    );
    budget(0, 0, || risco_pause(&mut scene, &mut dial));
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
#[ignore = "requires an unstripped release build and Valgrind with AVX"]
fn instructions() {
    use std::process::Command;
    assert!(!cfg!(debug_assertions) && is_x86_feature_detected!("avx"));
    for (name, limit) in [
        ("risco_rects", 2_180_000),
        ("risco_rotate", 735_000),
        (
            "risco_frames",
            if cfg!(feature = "vulkan") {
                186_000
            } else {
                181_000
            },
        ),
        ("risco_pause", 302_000),
    ] {
        let output = Command::new("valgrind")
            .args([
                "--tool=callgrind",
                "--collect-atstart=no",
                "--callgrind-out-file=/dev/stdout",
            ])
            .arg(format!("--toggle-collect={name}"))
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", "budgets::workload", "--test-threads=1"])
            .output()
            .unwrap();
        let report = String::from_utf8(output.stdout).unwrap();
        assert!(
            output.status.success() && report.contains("1 passed"),
            "{report}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let count = report
            .lines()
            .find_map(|s| s.strip_prefix("totals: "))
            .expect("missing Callgrind totals")
            .parse::<u64>()
            .unwrap();
        println!("{name} {count} instructions, limit {limit}");
        assert!(
            (1..=limit).contains(&count),
            "check the measured code and symbol stripping"
        );
    }
}

#[test]
fn composing_reserved_layers_does_not_allocate() {
    use risco::{Composition, Layer, Point};
    let mut scene = Scene::default();
    scene.overlay.reserve_triangles(5).unwrap();
    budget(0, 0, || {
        let mut canvas = scene.canvas();
        let bar = canvas
            .track_rect(Rect::new(10., 10., 40., 4.), MINT)
            .unwrap();
        let mark = scene.overlay.mark().unwrap();
        scene
            .canvas()
            .translated(10., 5.)
            .triangle(
                [
                    Point { x: 0., y: 0. },
                    Point { x: 1., y: 0. },
                    Point { x: 0., y: 1. },
                ],
                ICE,
            )
            .unwrap();
        scene.overlay.rewind(mark).unwrap();
        scene.overlay.set_width(bar, 24.).unwrap();
        let layers = Composition {
            clear: CLEAR,
            camera: scene.camera,
            layers: [
                Layer::Flat(&scene.overlay),
                Layer::Empty,
                Layer::World(&scene.world),
                Layer::Flat(&scene.overlay),
            ],
        };
        black_box(layers);
    });
    assert_eq!(scene.overlay.vertices().len(), 6);
}

#[cfg(feature = "text")]
#[test]
fn steady_text_drawing_allocates_nothing() {
    use risco::{BitmapFont, Glyph};
    static GLYPHS: [Glyph<'static>; 3] = [
        Glyph::new('?', 3, &[0b111, 0b001, 0b010]),
        Glyph::new('a', 3, &[0b010, 0b101, 0b111]),
        Glyph::new('b', 3, &[0b110, 0b101, 0b110]),
    ];
    let font = BitmapFont::new(&GLYPHS, Some('?')).unwrap();
    assert_eq!(font.height(), 3);
    let mut batch = Batch::default();
    batch.reserve_triangles(64).unwrap();
    font.draw(&mut batch, "ab\nba", 0., 0., 2., ICE).unwrap();
    batch.clear();
    budget(0, 0, || {
        for _ in 0..64 {
            black_box(font.measure("ab\nba", 2.).unwrap());
            font.draw(&mut batch, "ab\nba", 0., 0., 2., ICE).unwrap();
            black_box(batch.vertices());
            batch.clear();
        }
    });
}
