use super::{Connection, Gpu};
use crate::{DrawResult, Scene, Vertex};
use std::cell::Cell;

/// Damage presents on the Vulkan route: the first frame widens
/// to the whole swapchain, later frames chain the named
/// rectangles where the device offers incremental present and
/// present whole where it does not, and empty or full damage
/// presents the same pixels either way. Readback after the
/// damage sequence must match a plain render of the same scene.
#[cfg(feature = "vulkan-damage")]
#[test]
#[ignore = "requires Wayland and GPU readback"]
fn vulkan_damage_presents_match_plain_pixels() -> DrawResult {
    use crate::{Damage, DamageRect, with_window};
    with_window(c"Vulkan damage", [320, 240], |_window, renderer| {
        let mut scene = Scene {
            clear: [9, 16, 33, 255],
            ..Default::default()
        };
        scene
            .overlay
            .rect(32., 24., 120., 80., [87, 248, 206, 255])?;
        scene.overlay.retain();
        eprintln!(
            "RISCO_VK_DAMAGE device={:?} incremental={}",
            renderer.name(),
            renderer.gpu.incremental_present()
        );
        // First present on the swapchain: named damage widens.
        let rects = [DamageRect::new(32, 24, 120, 80)];
        renderer.present_with_damage(&scene.composition(), Damage::Rects(&rects))?;
        assert_eq!(
            renderer.gpu.last_present_rectangles(),
            None,
            "first present widens to the whole frame"
        );
        // Same frame again with only the rectangle named, then
        // empty damage, then full damage. Capture each presented
        // frame before the next render overwrites it, so the
        // comparison below observes the damage presents
        // themselves, not only a later plain render.
        renderer.present_with_damage(&scene.composition(), Damage::Rects(&rects))?;
        assert_eq!(
            renderer.gpu.last_present_rectangles(),
            renderer.gpu.incremental_present().then_some(1),
            "named damage chains one rectangle where supported"
        );
        let named = renderer.gpu.pixels()?;
        renderer.present_with_damage(&scene.composition(), Damage::Rects(&[]))?;
        assert_eq!(
            renderer.gpu.last_present_rectangles(),
            None,
            "empty damage widens to the whole frame"
        );
        let empty = renderer.gpu.pixels()?;
        renderer.present_with_damage(&scene.composition(), Damage::Full)?;
        assert_eq!(
            renderer.gpu.last_present_rectangles(),
            None,
            "full damage presents the whole frame"
        );
        let full = renderer.gpu.pixels()?;
        let expected = renderer.gpu.render_pixels(&scene.composition())?;
        assert!(expected.iter().any(|byte| *byte != 0));
        assert_eq!(named, expected, "named damage presents plain pixels");
        assert_eq!(empty, expected, "empty damage presents plain pixels");
        assert_eq!(full, expected, "full damage presents plain pixels");
        Ok(())
    })
}

#[cfg(feature = "embed")]
#[test]
#[ignore = "requires Wayland and GPU readback"]
fn borrowed_vulkan_renders_like_the_owner_and_leaves_it_alive() -> DrawResult {
    Connection::with_window(c"Borrowed Vulkan", [320, 240], |window| {
        let mut scene = Scene {
            clear: [9, 16, 33, 255],
            ..Default::default()
        };
        scene
            .overlay
            .rect(32., 24., 120., 80., [87, 248, 206, 255])?;
        scene.overlay.retain();
        // One lender surface, one guest at a time. A second live
        // surface on the same window is refused by the WSI driver,
        // so each guest drops before the next opens.
        let mut expected = None;
        {
            use super::vulkan::lender;
            let lender = lender(window)?;
            let borrowed = lender.borrowed();
            for _ in 0..3 {
                let mut guest = Gpu::open_borrowed(window, &borrowed)?;
                let pixels = guest.render_pixels(&scene.composition())?;
                // Dropping the guest destroys only its own swapchain
                // and pipelines. The next guest on the same borrowed
                // handles renders the same pixels again.
                drop(guest);
                match &expected {
                    None => expected = Some(pixels),
                    Some(previous) => assert_eq!(*previous, pixels),
                }
            }
        }
        let pixels = expected.unwrap();
        // Readback rows run bottom-up, so compare by effect: the
        // rectangle must leave texels unlike the clear corner.
        let corner = &pixels[..4];
        assert!(
            pixels
                .as_chunks::<4>()
                .0
                .iter()
                .any(|texel| texel != corner),
            "borrowed render drew the rectangle"
        );
        // A replacement external renderer over the same window
        // starts damaged again, because its fresh swapchain has
        // presented nothing.
        use crate::{ExternalRenderer, ExternalWindow};
        // SAFETY: The test connection owns these objects on this
        // thread, and the window drops after both renderers.
        let external = unsafe {
            #[cfg(target_os = "linux")]
            {
                ExternalWindow::wayland(window.display, window.surface, window.size())?
            }
            #[cfg(target_os = "windows")]
            {
                ExternalWindow::win32(window.hinstance, window.hwnd, window.size())?
            }
        };
        let mut first: ExternalRenderer<'_, 3> = ExternalRenderer::open(&external)?;
        assert!(first.needs_present());
        first.present(&scene.composition())?;
        assert!(!first.needs_present());
        drop(first);
        let second: ExternalRenderer<'_, 3> = ExternalRenderer::open(&external)?;
        assert!(
            second.needs_present(),
            "replacement renderer re-arms damage"
        );
        drop(second);
        drop(external);
        Ok(())
    })
}

#[cfg(feature = "wake")]
#[test]
#[ignore = "requires an isolated window system"]
fn worker_redraw_wakes_wait_and_poll() -> DrawResult {
    use crate::{Error, Event};
    let stale = Connection::with_window(c"External redraw", [320, 240], |connection| {
        let mut window = super::Window(connection);
        let redraw = window.redraw_handle()?;
        assert!(matches!(window.wait()?, Event::Redraw { .. }));
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let worker = redraw.clone();
        let thread = std::thread::spawn(move || {
            for _ in rx {
                worker.request_redraw().unwrap();
            }
        });
        for _ in 0..32 {
            tx.send(()).unwrap();
            assert!(matches!(window.wait()?, Event::Redraw { .. }));
        }
        drop(tx);
        thread.join().unwrap();
        for _ in 0..1000 {
            redraw.request_redraw()?;
        }
        assert!(matches!(window.poll()?, Event::Redraw { .. }));
        assert_eq!(window.poll()?, Event::Idle);
        Ok(redraw)
    })?;
    assert_eq!(stale.request_redraw(), Err(Error::Disconnected));
    Ok(())
}

/// The README blink loop as an executable workload: scheduled
/// presents request no frame, so the window rests between
/// deadlines instead of waking at refresh rate. One explicit
/// request afterwards delivers exactly one more redraw, and rest
/// resumes once requests stop.
#[test]
#[ignore = "requires an isolated window system"]
fn wait_until_blink_rests_between_deadlines() -> DrawResult {
    use crate::{Event, Rect, with_window};
    use std::time::{Duration, Instant};
    with_window(c"Cursor blink", [320, 240], |window, renderer| {
        let period = Duration::from_millis(250);
        let start = Instant::now();
        let mut next_blink = start + period;
        let mut cursor_on = true;
        let mut scene = Scene::default();
        let (mut presents, mut redraws, mut idles) = (0, 0, 0);
        let mut idle_stamps: Vec<Duration> = Vec::new();
        // Bounded, so a refresh-rate regression fails the counts
        // below instead of hanging: with a request after every
        // present, redraws arrive long before each deadline and
        // the present cap trips first.
        while idles < 4 && presents < 40 && start.elapsed() < Duration::from_secs(5) {
            let deadline = next_blink;
            let scheduled = match window.wait_until(deadline)? {
                Event::Close => break,
                Event::Redraw { size, .. } => {
                    redraws += 1;
                    if size[0] <= 0 || size[1] <= 0 {
                        continue;
                    }
                    false
                }
                Event::Idle => {
                    assert!(
                        Instant::now() + Duration::from_millis(2) >= deadline,
                        "expiry returned before its deadline"
                    );
                    idles += 1;
                    cursor_on = !cursor_on;
                    next_blink += period;
                    let size = window.size();
                    if size[0] <= 0 || size[1] <= 0 {
                        continue;
                    }
                    true
                }
            };
            scene.reset();
            scene.clear = [9, 16, 33, 255];
            let color = if cursor_on {
                [240, 240, 240, 255]
            } else {
                [40, 40, 60, 255]
            };
            scene
                .overlay
                .canvas()
                .rect(Rect::new(20., 20., 8., 40.), color)?;
            // No request_frame: that is what lets the loop rest.
            renderer.present(&scene.composition())?;
            presents += 1;
            if scheduled {
                idle_stamps.push(start.elapsed());
            }
        }
        eprintln!(
            "blink: presents={presents} redraws={redraws} idles={idles} \
             elapsed_ms={} idle_stamps_ms={:?}",
            start.elapsed().as_millis(),
            idle_stamps
                .iter()
                .map(|stamp| stamp.as_millis())
                .collect::<Vec<_>>()
        );
        assert_eq!(idles, 4, "every blink deadline expired as Idle");
        assert!(
            redraws <= 4,
            "only configure-class redraws, not a refresh loop: {redraws}"
        );
        assert!(presents >= idles && presents <= redraws + idles);
        assert!(start.elapsed() >= period * 4 - Duration::from_millis(10));
        for gap in idle_stamps.windows(2).map(|pair| pair[1] - pair[0]) {
            assert!(
                gap >= Duration::from_millis(150),
                "scheduled presents rest between deadlines, gap {gap:?}"
            );
        }
        // One request delivers one more redraw well before a far
        // deadline, and presenting that redraw without a new
        // request restores the rest: the next deadline expires.
        window.request_frame()?;
        renderer.present(&scene.composition())?;
        let requested = Instant::now();
        assert!(matches!(
            window.wait_until(requested + Duration::from_secs(2))?,
            Event::Redraw { .. }
        ));
        let delivered = requested.elapsed();
        assert!(
            delivered < Duration::from_secs(1),
            "requested redraw beat the deadline: {delivered:?}"
        );
        renderer.present(&scene.composition())?;
        assert_eq!(
            window.wait_until(Instant::now() + Duration::from_millis(300))?,
            Event::Idle,
            "no second callback without a second request"
        );
        eprintln!("blink: requested redraw delivered after {delivered:?}, then Idle");
        Ok(())
    })
}

thread_local! {
    static DRAWS: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
    // Draws recorded on a blend-disabled opaque world pipeline.
    static OPAQUE_DRAWS: Cell<usize> = const { Cell::new(0) };
    static UPLOAD: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
    static ALLOCATED: Cell<usize> = const { Cell::new(0) };
    static REQUESTED: Cell<[u64; 16]> = const { Cell::new([0; 16]) };
    // Vertex buffer binds, pipeline binds and matrix pushes per recording.
    static BINDS: Cell<[usize; 3]> = const { Cell::new([0; 3]) };
    static MEASURING: Cell<bool> = const { Cell::new(false) };
    #[cfg(feature = "textures")]
    static TEXTURE_UPLOADS: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
}

#[cfg(feature = "textures")]
pub(super) fn texture_upload(bytes: usize) {
    let (count, total) = TEXTURE_UPLOADS.get();
    TEXTURE_UPLOADS.set((count + 1, total + bytes));
}

#[cfg(feature = "textures")]
pub(super) fn take_texture_uploads() -> usize {
    TEXTURE_UPLOADS.take().0
}

#[cfg(feature = "textures")]
pub(super) fn take_texture_upload_stats() -> (usize, usize) {
    TEXTURE_UPLOADS.take()
}

pub(super) fn opaque_draw(draws: usize) {
    OPAQUE_DRAWS.set(OPAQUE_DRAWS.get() + draws);
}

pub(super) fn take_opaque_draws() -> usize {
    OPAQUE_DRAWS.take()
}

pub(super) fn draw(vertices: usize) {
    let (calls, total) = DRAWS.get();
    DRAWS.set((calls + 1, total + vertices));
}

pub(super) fn upload(vertices: usize) {
    let (bytes, copies) = UPLOAD.get();
    UPLOAD.set((bytes + vertices * size_of::<Vertex>(), copies + 1));
}

pub(super) fn take_upload() -> usize {
    UPLOAD.take().0
}

pub(super) fn take_upload_stats() -> (usize, usize) {
    UPLOAD.take()
}

pub(super) fn allocated(bytes: usize) {
    ALLOCATED.set(ALLOCATED.get() + bytes);
}

pub(super) fn bind_vertex() {
    let [v, p, m] = BINDS.get();
    BINDS.set([v + 1, p, m]);
}

pub(super) fn bind_pipeline() {
    let [v, p, m] = BINDS.get();
    BINDS.set([v, p + 1, m]);
}

pub(super) fn push_matrix() {
    let [v, p, m] = BINDS.get();
    BINDS.set([v, p, m + 1]);
}

pub(super) fn measuring() -> bool {
    MEASURING.get()
}

pub(super) struct MeasuringGuard;

impl MeasuringGuard {
    pub(super) fn new() -> Self {
        assert!(!MEASURING.replace(true));
        REQUESTED.take();
        Self
    }
}

impl Drop for MeasuringGuard {
    fn drop(&mut self) {
        MEASURING.set(false);
    }
}

/// Cumulative exact bytes passed as allocationSize to vkAllocateMemory,
/// summed per heap. This counts every allocation on the thread since it
/// last reset, including test readback buffers. It is not live memory.
pub(super) fn requested(bytes: u64, heap: u32) {
    let mut heaps = REQUESTED.get();
    heaps[heap as usize] += bytes;
    REQUESTED.set(heaps);
}

pub(super) fn requested_by_heap() -> [u64; 16] {
    REQUESTED.get()
}

#[test]
fn requested_bytes_accumulate_per_heap() {
    REQUESTED.take();
    requested(100, 0);
    requested(23, 0);
    requested(7, 2);
    let heaps = requested_by_heap();
    assert_eq!(heaps[0], 123);
    assert_eq!(heaps[2], 7);
    assert_eq!(heaps.iter().sum::<u64>(), 130);
    REQUESTED.take();
    assert_eq!(requested_by_heap(), [0; 16]);
}

#[test]
#[ignore = "requires Wayland and GPU readback"]
fn layer_order_and_frame_cost() -> DrawResult {
    Connection::with_window(c"Risco test", [320, 240], |window| {
        let mut gpu = Gpu::open(window)?;
        let mut images = std::collections::BTreeSet::new();
        let mut scene = Scene::default();
        for i in 0..48 {
            if i == 15 {
                window.resize_for_test([416, 272]);
            }
            if i == 10 {
                gpu.invalidate();
            }
            let [w, h] = window.size();
            let (width, height) = (w as f32, h as f32);
            scene.reset();
            scene.clear = [0, 0, 255, 255];
            scene.camera.distance = if (20..30).contains(&i) { 100. } else { 6. };
            let expected = match i {
                30.. => {
                    if i == 30 {
                        scene
                            .background
                            .rect(0., 0., width, height, [0, 255, 0, 255])?;
                        scene.background.retain();
                        scene.overlay.rect(0., 0., 16., 16., [255; 4])?;
                        scene.overlay.rect(16., 0., 16., 16., [255; 4])?;
                        scene.overlay.retain();
                    }
                    let color = [i * 5, 0, 0, 255];
                    for v in scene.overlay.edit(6..12).unwrap() {
                        v.color = color;
                    }
                    [0, 255, 0]
                }
                _ if i % 5 == 0 => [0, 0, 255],
                _ if i % 5 == 1 => {
                    for (z, color) in [(1., [255, 0, 0, 255]), (-1., [0, 0, 0, 255])] {
                        scene.world.triangle(
                            [[-1., -1., z], [1., -1., z], [0., 1., z]]
                                .map(|p| Vertex::new(p, color)),
                        )?;
                    }
                    if i >= 20 { [0, 0, 255] } else { [255, 0, 0] }
                }
                _ if i % 5 == 2 => {
                    scene
                        .background
                        .rect(0., 0., width, height, [0, 255, 0, 255])?;
                    scene
                        .overlay
                        .rect(0., 0., width, height, [255, 0, 0, 128])?;
                    [128, 127, 0]
                }
                _ => {
                    if i % 5 == 3 {
                        scene.background.rect(0., 0., width, height, [255; 4])?;
                        scene.world.triangle(
                            [[-1., -1., 0.], [1., -1., 0.], [0., 1., 0.]]
                                .map(|p| Vertex::new(p, [255; 4])),
                        )?;
                    }
                    let c = if i % 5 == 3 { [255, 0, 0] } else { [0, 255, 0] };
                    scene
                        .overlay
                        .rect(0., 0., width, height, [c[0], c[1], c[2], 255])?;
                    c
                }
            };
            window.request_frame()?;
            let pixels = gpu.render_pixels(&scene.composition())?;
            let draws = DRAWS.take();
            let cost = (take_upload(), ALLOCATED.take());
            assert_eq!(pixels.len(), w as usize * h as usize * 4);
            if i >= 30 {
                if images.insert(gpu.image_index()) {
                    assert_eq!(draws, (2, 18));
                    assert_eq!(cost, (288, 512));
                } else {
                    assert_eq!(draws, (0, 0));
                    assert_eq!(cost, (96, 0));
                }
            } else {
                let expected = [(0, 0), (1, 6), (2, 12), (3, 15), (1, 6)][i as usize % 5];
                if draws.0 != 0 {
                    assert_eq!(draws, expected);
                }
            }
            for (n, p) in pixels.as_chunks::<4>().0.iter().enumerate() {
                let x = n % w as usize;
                let y = h as usize - 1 - n / w as usize;
                let rgb = match i {
                    30.. if y < 16 && x < 16 => [255; 3],
                    30.. if y < 16 && x < 32 => [i * 5, 0, 0],
                    _ if i < 20 && i % 5 == 1 && (x != w as usize / 2 || y != h as usize / 2) => {
                        continue;
                    }
                    _ => expected,
                };
                assert!(
                    p[..3].iter().zip(rgb).all(|(&a, b)| a.abs_diff(b) <= 1),
                    "frame {i} at ({x},{y}) got {p:?}, expected {rgb:?}"
                );
            }
            assert!(matches!(window.wait()?, super::Event::Redraw { .. }));
        }
        Ok(())
    })
}

#[test]
#[ignore = "requires a Wayland compositor and GPU readback"]
fn manual_loop_and_custom_layers() -> DrawResult {
    use crate::{Batch, Camera, Event, Layer, Rect, with_window};
    with_window::<5, _>(c"Layers", [320, 240], |window, renderer| {
        assert!(matches!(window.wait()?, Event::Redraw { .. }));
        assert!(!renderer.name().to_bytes().is_empty());
        let [w, h] = window.size();
        let mut red = Batch::default();
        let mut green = Batch::default();
        let bounds = Rect::new(0., 0., w as f32, h as f32);
        red.canvas().rect(bounds, [255, 0, 0, 255])?;
        green.canvas().rect(bounds, [0, 255, 0, 255])?;
        red.retain();
        green.retain();
        let mut plan = comp(
            [0, 0, 255, 255],
            Camera {
                distance: 100.,
                ..Camera::default()
            },
            [
                Layer::Flat(&red),
                Layer::Empty,
                Layer::Flat(&green),
                Layer::Flat(&red),
                Layer::Flat(&green),
            ],
        );
        window.request_frame()?;
        window.request_frame()?;
        #[cfg(feature = "wake")]
        {
            window.redraw_handle()?.request_redraw()?;
            // On Wayland the callback cannot fire before the surface commit.
            #[cfg(target_os = "linux")]
            assert_eq!(window.poll()?, Event::Idle);
        }
        renderer.present(&plan)?;
        assert!(matches!(window.wait()?, Event::Redraw { .. }));
        assert_ne!(window.poll()?, Event::Close);
        for i in 0..24 {
            // Only the projection changes. The far plane clips the world rectangle.
            plan.layers[4] = if i % 2 == 0 {
                Layer::World(&green)
            } else {
                Layer::Flat(&green)
            };
            window.request_frame()?;
            let pixels = renderer.gpu.render_pixels(&plan)?;
            let center = ((h / 2 * w + w / 2) * 4) as usize;
            let expected = if i % 2 == 0 { [255, 0, 0] } else { [0, 255, 0] };
            assert_eq!(pixels[center..center + 3], expected);
            assert!(matches!(window.wait()?, Event::Redraw { .. }));
        }
        Ok(())
    })
}

#[test]
#[ignore = "requires a Wayland compositor and GPU readback"]
fn opaque_world_draws_skip_blending() -> DrawResult {
    use crate::{Batch, Event, Layer, with_window};
    with_window::<3, _>(c"Opaque world", [320, 240], |window, renderer| {
        assert!(matches!(window.wait()?, Event::Redraw { .. }));
        let [w, h] = window.size();
        let center = ((h / 2 * w + w / 2) * 4) as usize;
        let mut background = Batch::default();
        background.rect(0., 0., w as f32, h as f32, [255, 0, 0, 128])?;
        background.retain();
        let triangle =
            |color| [[-2., -2., 0.], [2., -2., 0.], [0., 2., 0.]].map(|p| Vertex::new(p, color));
        let mut world = Batch::default();
        world.triangle(triangle([0, 200, 0, 255]))?;
        world.retain();
        // An opaque world triangle over a translucent background
        // writes its color and alpha exactly, on the blend-disabled
        // pipeline. Each swapchain image records once, so later
        // frames of the same composition may record nothing.
        let mut recorded = 0;
        for _ in 0..8 {
            let layers = [Layer::Flat(&background), Layer::World(&world), Layer::Empty];
            let (pixels, opaque) = render_layers(window, renderer, layers)?;
            recorded += opaque;
            assert!(
                pixels[center].abs_diff(0) <= 1,
                "{:?}",
                &pixels[center..center + 4]
            );
            assert!(pixels[center + 1].abs_diff(200) <= 1);
            assert!(pixels[center + 2].abs_diff(0) <= 1);
            assert_eq!(pixels[center + 3], 255);
        }
        assert!(recorded >= 1, "opaque pipeline never recorded");
        // Editing alpha in place keeps every count, so only the
        // opacity in the draw key can force a recording on the
        // blending pipeline.
        for vertex in world.edit(0..3).unwrap() {
            vertex.color = [0, 200, 0, 128];
        }
        for _ in 0..8 {
            let layers = [Layer::Flat(&background), Layer::World(&world), Layer::Empty];
            let (pixels, opaque) = render_layers(window, renderer, layers)?;
            assert_eq!(opaque, 0);
            assert!(pixels[center + 1] < 150, "translucent world did not blend");
            assert!(
                pixels[center] > 20,
                "background lost under translucent world"
            );
        }
        // One translucent vertex makes the whole batch blend.
        world.clear();
        world.triangle(triangle([0, 200, 0, 255]))?;
        world.triangle(triangle([0, 0, 200, 254]))?;
        world.retain();
        let layers = [Layer::Flat(&background), Layer::World(&world), Layer::Empty];
        let (_, opaque) = render_layers(window, renderer, layers)?;
        assert_eq!(opaque, 0);
        // Flat layers keep blending even when fully opaque.
        let (_, opaque) = render_layers(
            window,
            renderer,
            [Layer::Flat(&background), Layer::Empty, Layer::Empty],
        )?;
        assert_eq!(opaque, 0);
        Ok(())
    })
}

#[test]
#[ignore = "requires a Wayland compositor and GPU readback"]
fn backdrop_fills_only_uncovered_pixels() -> DrawResult {
    use crate::{Batch, Event, Layer, with_window};
    with_window::<3, _>(c"Backdrop", [320, 240], |window, renderer| {
        assert!(matches!(window.wait()?, Event::Redraw { .. }));
        let [w, h] = window.size();
        let center = ((h / 2 * w + w / 2) * 4) as usize;
        let corner = 0usize;
        // An opaque world triangle over the center, on the
        // blend-disabled pipeline from the opaque check.
        let mut world = Batch::default();
        world.triangle(
            [[-2., -2., 0.], [2., -2., 0.], [0., 2., 0.]].map(|p| Vertex::new(p, [0, 200, 0, 255])),
        )?;
        world.retain();
        let mut backdrop = Batch::default();
        backdrop.rect(0., 0., w as f32, h as f32, [255, 0, 0, 255])?;
        backdrop.retain();
        let mut veil = Batch::default();
        veil.rect(0., 0., w as f32, h as f32, [0, 0, 255, 128])?;
        veil.retain();
        // Backdrop after the world: the triangle keeps its exact
        // color where it covered the pixel, the backdrop fills the
        // uncovered corner. Alternating the same slot between Flat
        // and Backdrop at equal counts must re-record each time:
        // flat red paints over the triangle, backdrop red does not.
        for i in 0..8 {
            let sky = if i % 2 == 0 {
                Layer::Backdrop(&backdrop)
            } else {
                Layer::Flat(&backdrop)
            };
            let (pixels, _) =
                render_layers(window, renderer, [Layer::World(&world), sky, Layer::Empty])?;
            assert_eq!(pixels[corner..corner + 3], [255, 0, 0], "frame {i}");
            let want_center = if i % 2 == 0 { [0, 200, 0] } else { [255, 0, 0] };
            assert_eq!(pixels[center..center + 3], want_center, "frame {i}");
        }
        // A translucent backdrop blends over the clear color where
        // uncovered and still loses to the world triangle.
        let (pixels, _) = render_layers(
            window,
            renderer,
            [Layer::World(&world), Layer::Backdrop(&veil), Layer::Empty],
        )?;
        assert_eq!(pixels[center..center + 3], [0, 200, 0]);
        assert!(
            pixels[corner + 2] > 200,
            "{:?}",
            &pixels[corner..corner + 4]
        );
        // Backdrops write no depth: a second backdrop at the same
        // far depth still blends over the first instead of failing
        // the depth test against it.
        let (pixels, _) = render_layers(
            window,
            renderer,
            [
                Layer::World(&world),
                Layer::Backdrop(&backdrop),
                Layer::Backdrop(&veil),
            ],
        )?;
        assert_eq!(pixels[center..center + 3], [0, 200, 0]);
        assert!(
            pixels[corner].abs_diff(127) <= 1 && pixels[corner + 2].abs_diff(128) <= 1,
            "{:?}",
            &pixels[corner..corner + 4]
        );
        // Backdrop before the world also works: it writes no depth
        // for the world triangle to fight, and fills the corner.
        let (pixels, _) = render_layers(
            window,
            renderer,
            [
                Layer::Backdrop(&backdrop),
                Layer::World(&world),
                Layer::Empty,
            ],
        )?;
        assert_eq!(pixels[center..center + 3], [0, 200, 0]);
        assert_eq!(pixels[corner..corner + 3], [255, 0, 0]);
        Ok(())
    })
}

#[test]
#[ignore = "requires a Wayland compositor and GPU readback"]
fn full_opaque_flat_rect_paints_over_the_clear() -> DrawResult {
    use crate::{Batch, Camera, Event, Layer, with_window};
    with_window::<1, _>(c"Full flat rect", [64, 48], |window, renderer| {
        assert!(matches!(window.wait()?, Event::Redraw { .. }));
        let [w, h] = window.size();
        let mut flat = Batch::default();
        flat.rect(0., 0., w as f32, h as f32, [255, 0, 0, 255])?;
        flat.retain();
        let scene = comp([0, 255, 0, 255], Camera::default(), [Layer::Flat(&flat)]);
        window.request_frame()?;
        let pixels = renderer.gpu.render_pixels(&scene)?;
        assert!(matches!(window.wait()?, Event::Redraw { .. }));
        assert!(
            pixels
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| p[..3] == [255, 0, 0]),
            "first pixel {:?}",
            &pixels[..4]
        );
        Ok(())
    })
}

/// Blend modes on the GPU: where the device offers coherent
/// advanced blending, every mode lands the CPU reference pixel
/// in flat, backdrop and world layers; where it does not, the
/// declared fallback rejects each layer kind before drawing
/// and the session stays usable. llvmpipe takes the fallback
/// branch, so the pixel branch needs a device with the
/// extension to run.
#[cfg(feature = "blend-gpu")]
#[test]
#[ignore = "requires a Wayland compositor and GPU readback"]
fn blend_modes_draw_on_gpu_or_reject_before_drawing() -> DrawResult {
    use crate::{Batch, BlendMode, Camera, Error, Event, Layer, Vertex, with_window};
    with_window::<3, _>(c"Blend modes", [64, 48], |window, renderer| {
        assert!(matches!(window.wait()?, Event::Redraw { .. }));
        let [w, h] = window.size();
        let mut blended = Batch::default();
        blended.rect(0., 0., w as f32, h as f32, [30, 180, 90, 255])?;
        blended.set_blend_mode(BlendMode::Multiply);
        if !renderer.blend_modes_supported() {
            for layer in [
                Layer::Flat(&blended),
                Layer::Backdrop(&blended),
                Layer::World(&blended),
            ] {
                let scene = comp(
                    [200, 100, 50, 255],
                    Camera::default(),
                    [layer, Layer::Empty, Layer::Empty],
                );
                assert_eq!(renderer.present(&scene), Err(Error::UnsupportedBlend));
            }
            // The session stays usable after the rejection.
            let mut over = Batch::default();
            over.rect(0., 0., w as f32, h as f32, [30, 180, 90, 255])?;
            let scene = comp(
                [200, 100, 50, 255],
                Camera::default(),
                [Layer::Flat(&over), Layer::Empty, Layer::Empty],
            );
            renderer.present(&scene)?;
            eprintln!(
                "blend fallback: {:?} has no coherent advanced blending",
                renderer.name()
            );
            return Ok(());
        }
        let center = |pixels: &[u8]| {
            let index = ((h as usize / 2) * w as usize + w as usize / 2) * 4;
            <[u8; 4]>::try_from(&pixels[index..index + 4]).unwrap()
        };
        let close = |got: [u8; 4], want: [u8; 4], alpha_tolerance: u8, what: &str| {
            assert!(
                got[..3].iter().zip(want).all(|(&a, b)| a.abs_diff(b) <= 2)
                    && got[3].abs_diff(want[3]) <= alpha_tolerance,
                "{what}: got {got:?}, want {want:?}"
            );
        };
        // Support implies an 8-bit alpha swapchain format, so alpha
        // gets the same tolerance as color.
        let alpha_tolerance = 2;
        let mut render = |renderer: &mut crate::Renderer<'_, 3>,
                          clear: crate::Color,
                          layers: [Layer<'_>; 3]|
         -> DrawResult<Vec<u8>> {
            window.request_frame()?;
            let pixels = renderer
                .gpu
                .render_pixels(&comp(clear, Camera::default(), layers))?;
            assert!(matches!(window.wait()?, Event::Redraw { .. }));
            Ok(pixels)
        };
        // Every mode, opaque source over an opaque clear: the
        // CPU reference table from the blend module. The batch
        // is alpha-255 throughout, so this also proves a blended
        // batch never takes the blend-disabled opaque pipeline.
        const OPAQUE: [[u8; 4]; 12] = [
            [30, 180, 90, 255],
            [24, 71, 18, 255],
            [206, 209, 122, 255],
            [158, 141, 35, 255],
            [30, 100, 50, 255],
            [200, 180, 90, 255],
            [227, 255, 77, 255],
            [0, 35, 0, 255],
            [47, 164, 35, 255],
            [167, 125, 38, 255],
            [170, 80, 40, 255],
            [183, 139, 105, 255],
        ];
        for (mode, want) in BlendMode::ALL.into_iter().zip(OPAQUE) {
            blended.set_blend_mode(mode);
            let pixels = render(
                renderer,
                [200, 100, 50, 255],
                [Layer::Flat(&blended), Layer::Empty, Layer::Empty],
            )?;
            close(center(&pixels), want, alpha_tolerance, "flat mode");
        }
        // Translucent source over a translucent clear, the case
        // fixed-function blending cannot express.
        for (mode, want) in [
            (BlendMode::Multiply, [63, 88, 39, 192]),
            (BlendMode::Screen, [110, 123, 66, 192]),
        ] {
            let mut veil = Batch::default();
            veil.rect(0., 0., w as f32, h as f32, [30, 180, 90, 128])?;
            veil.set_blend_mode(mode);
            let pixels = render(
                renderer,
                [200, 100, 50, 128],
                [Layer::Flat(&veil), Layer::Empty, Layer::Empty],
            )?;
            close(center(&pixels), want, alpha_tolerance, "translucent");
        }
        // Backdrop and world layers blend with their own depth
        // state. The world triangle covers the center.
        blended.set_blend_mode(BlendMode::Multiply);
        let pixels = render(
            renderer,
            [200, 100, 50, 255],
            [Layer::Backdrop(&blended), Layer::Empty, Layer::Empty],
        )?;
        close(center(&pixels), OPAQUE[1], alpha_tolerance, "backdrop");
        let mut world = Batch::default();
        world.triangle(
            [[-2., -2., 0.], [2., -2., 0.], [0., 2., 0.]]
                .map(|p| Vertex::new(p, [30, 180, 90, 255])),
        )?;
        world.set_blend_mode(BlendMode::Multiply);
        let pixels = render(
            renderer,
            [200, 100, 50, 255],
            [Layer::World(&world), Layer::Empty, Layer::Empty],
        )?;
        close(center(&pixels), OPAQUE[1], alpha_tolerance, "world");
        // A retained batch switching modes re-records with the
        // new pipeline at the same vertex count.
        blended.retain();
        for (mode, want) in [
            (BlendMode::Multiply, OPAQUE[1]),
            (BlendMode::Screen, OPAQUE[2]),
        ] {
            blended.set_blend_mode(mode);
            for _ in 0..3 {
                let pixels = render(
                    renderer,
                    [200, 100, 50, 255],
                    [Layer::Flat(&blended), Layer::Empty, Layer::Empty],
                )?;
                close(center(&pixels), want, alpha_tolerance, "mode switch");
            }
        }
        // Overlapping blended triangles blend sequentially in
        // primitive order: two multiply passes of half gray over
        // white land near quarter gray, not half.
        let mut twice = Batch::default();
        twice.rect(0., 0., w as f32, h as f32, [128, 128, 128, 255])?;
        twice.rect(0., 0., w as f32, h as f32, [128, 128, 128, 255])?;
        twice.set_blend_mode(BlendMode::Multiply);
        let pixels = render(
            renderer,
            [255, 255, 255, 255],
            [Layer::Flat(&twice), Layer::Empty, Layer::Empty],
        )?;
        close(
            center(&pixels),
            [64, 64, 64, 255],
            alpha_tolerance,
            "overlap",
        );
        Ok(())
    })
}

#[cfg(feature = "textures")]
mod textures;

#[test]
#[ignore = "requires a Wayland compositor and GPU readback"]
fn repeated_resize_and_restart_after_failure() -> DrawResult {
    let mut scene = Scene {
        clear: [0, 0, 255, 255],
        ..Scene::default()
    };
    scene.overlay.rect(0., 0., 16., 16., [255; 4])?;
    scene.overlay.retain();
    for session in 0..2 {
        crate::with_window::<3, _>(c"Resize", [320, 240], |window, renderer| {
            for i in 0..24 {
                assert!(matches!(window.wait()?, super::Event::Redraw { .. }));
                let size = if i % 2 == 0 { [320, 240] } else { [416, 272] };
                window.0.resize_for_test(size);
                if i == 7 {
                    renderer.gpu.invalidate();
                }
                window.request_frame()?;
                let pixels = renderer.gpu.render_pixels(&scene.composition())?;
                let [w, h] = size.map(|n| n as usize);
                assert_eq!(pixels.len(), w * h * 4);
                let corner = (h - 1) * w * 4;
                assert_eq!(&pixels[corner..corner + 3], &[255; 3]);
                let center = (h / 2 * w + w / 2) * 4;
                assert_eq!(&pixels[center..center + 3], &scene.clear[..3]);
            }
            assert!(matches!(window.wait()?, super::Event::Redraw { .. }));
            if session == 0 {
                window.0.resize_for_test([0, 0]);
                assert_eq!(
                    renderer.present(&scene.composition()),
                    Err(crate::Error::InvalidWindow)
                );
                window.0.resize_for_test([320, 240]);
                assert_eq!(
                    renderer.present(&scene.composition()),
                    Err(crate::Error::Presentation)
                );
            } else {
                window.request_frame()?;
                renderer.present(&scene.composition())?;
                assert!(matches!(window.wait()?, super::Event::Redraw { .. }));
            }
            Ok(())
        })?;
        scene.clear = [255, 0, 0, 255];
    }
    Ok(())
}

#[test]
#[ignore = "requires a Wayland compositor"]
fn loss_ends_session_and_restart_recovers() -> DrawResult {
    use crate::{Error, Event, Scene, with_window};
    #[cfg(feature = "textures")]
    use crate::{Image, Texture};
    enum Operation {
        Present,
        #[cfg(feature = "textures")]
        Create,
        #[cfg(feature = "textures")]
        Destroy,
        #[cfg(feature = "textures")]
        Update,
    }
    for (operation, loss) in [
        (Operation::Present, Error::DeviceLost),
        (Operation::Present, Error::SurfaceLost),
        #[cfg(feature = "textures")]
        (Operation::Create, Error::SurfaceLost),
        #[cfg(feature = "textures")]
        (Operation::Destroy, Error::DeviceLost),
        #[cfg(feature = "textures")]
        (Operation::Update, Error::SurfaceLost),
    ] {
        let mut scene = Scene {
            clear: [0, 0, 255, 255],
            ..Scene::default()
        };
        scene.overlay.rect(0., 0., 16., 16., [255; 4])?;
        scene.overlay.retain();
        #[cfg(feature = "textures")]
        let mut image = Image::new(1, 1, &[255; 4])?;
        #[cfg(feature = "textures")]
        let mut saved: Option<Texture> = None;
        with_window::<3, _>(c"Loss", [320, 240], |window, renderer| {
            assert!(matches!(window.wait()?, Event::Redraw { .. }));
            #[cfg(feature = "textures")]
            {
                saved = Some(renderer.create_texture(&image)?);
            }
            window.request_frame()?;
            renderer.present(&scene.composition())?;
            assert!(matches!(window.wait()?, Event::Redraw { .. }));
            renderer.gpu.fail_next(loss);
            match operation {
                Operation::Present => assert_eq!(renderer.present(&scene.composition()), Err(loss)),
                #[cfg(feature = "textures")]
                Operation::Create => assert_eq!(renderer.create_texture(&image), Err(loss)),
                #[cfg(feature = "textures")]
                Operation::Destroy => {
                    let texture = saved.unwrap();
                    assert_eq!(renderer.destroy_texture(texture), Err(loss));
                    renderer.gpu.destroy_texture(texture)?;
                }
                #[cfg(feature = "textures")]
                Operation::Update => {
                    let texture = saved.unwrap();
                    image.pixels_mut()[0] = 0;
                    take_texture_uploads();
                    assert_eq!(renderer.update_texture(texture, &image), Err(loss));
                    assert_eq!(take_texture_uploads(), 0);
                    renderer.gpu.update_texture(texture, &image)?;
                    assert_eq!(take_texture_uploads(), 1);
                }
            }
            assert_eq!(
                renderer.present(&scene.composition()),
                Err(Error::Presentation)
            );
            assert_eq!(renderer.name(), c"unknown");
            #[cfg(feature = "textures")]
            {
                let texture = saved.unwrap();
                assert_eq!(renderer.create_texture(&image), Err(Error::Presentation));
                assert_eq!(
                    renderer.update_texture(texture, &image),
                    Err(Error::Presentation)
                );
                assert_eq!(renderer.destroy_texture(texture), Err(Error::Presentation));
            }
            Ok(())
        })?;
        // Ending the session releases the backend. A fresh session works
        // and handles from the lost session stay invalid there.
        with_window::<3, _>(c"Restart", [320, 240], |window, renderer| {
            assert!(matches!(window.wait()?, Event::Redraw { .. }));
            window.request_frame()?;
            renderer.present(&scene.composition())?;
            #[cfg(feature = "textures")]
            {
                assert_eq!(
                    renderer.update_texture(saved.unwrap(), &image),
                    Err(Error::InvalidTexture)
                );
                assert!(renderer.create_texture(&image).is_ok());
            }
            assert!(matches!(window.wait()?, Event::Redraw { .. }));
            Ok(())
        })?;
    }
    Ok(())
}

#[test]
#[ignore = "requires a Wayland compositor"]
fn invalid_camera_fails_only_with_a_nonempty_world_layer() -> DrawResult {
    use crate::{Batch, Camera, Error, Event, Layer, Rect, with_window};
    with_window::<2, _>(c"Camera", [320, 240], |window, renderer| {
        assert!(matches!(window.wait()?, Event::Redraw { .. }));
        let mut batch = Batch::default();
        batch.canvas().rect(Rect::new(0., 0., 16., 16.), [255; 4])?;
        batch.retain();
        let empty = Batch::default();
        let bad = Camera {
            distance: 0.,
            pitch_degrees: 0.,
        };
        let flat_only = comp([0, 0, 255, 255], bad, [Layer::Flat(&batch), Layer::Empty]);
        renderer.present(&flat_only)?;
        let empty_world = comp(
            [0, 0, 255, 255],
            bad,
            [Layer::Flat(&batch), Layer::World(&empty)],
        );
        window.request_frame()?;
        renderer.present(&empty_world)?;
        assert!(matches!(window.wait()?, Event::Redraw { .. }));
        let world = comp(
            [0, 0, 255, 255],
            bad,
            [Layer::Flat(&batch), Layer::World(&batch)],
        );
        assert_eq!(renderer.present(&world), Err(Error::InvalidCamera));
        // Any failed present ends the session, even a validation error.
        // It can be raised after earlier layers were submitted.
        assert_eq!(
            renderer.present(&flat_only),
            Err(crate::Error::Presentation)
        );
        Ok(())
    })
}

#[test]
fn invalid_size_is_rejected_before_connecting() {
    let error = super::run(c"Bad size", [0, 32], |_, _| unreachable!());
    assert_eq!(error, Err(crate::Error::InvalidWindow));
}

#[test]
#[ignore = "requires a Wayland compositor"]
fn animation_uses_callbacks_and_propagates_paint_errors() {
    use super::Control;
    let mut calls = 0;
    let result = super::run(c"Callbacks", [320, 240], |_, scene| {
        calls += 1;
        if calls == 3 {
            return Err(crate::Error::InvalidHandle);
        }
        scene
            .canvas()
            .rect(crate::Rect::new(0., 0., 8., 8.), [255; 4])?;
        Ok(Control::Animate)
    });
    assert_eq!(result, Err(crate::Error::InvalidHandle));
    assert_eq!(calls, 3);
}

mod bindings;
mod grid;
#[cfg(feature = "mesh3d")]
mod instances;
pub(super) mod profile;

#[test]
#[ignore = "requires a Wayland compositor and GPU readback"]
fn vulkan_gpu_timing_and_memory_evidence() -> DrawResult {
    use crate::{Camera, Layer};
    let _guard = MeasuringGuard::new();
    Connection::with_window(c"Risco GPU evidence", [320, 240], |window| {
        let mut gpu = Gpu::open(window)?;
        let batch = grid_batch()?;
        let composition = comp(
            [0, 0, 0, 255],
            Camera::default(),
            [Layer::Flat(&batch), Layer::Empty, Layer::Empty],
        );
        let (valid_bits, period_ns) = gpu.timestamp_support();
        let mut samples = [0.; 11];
        for frame in 0..samples.len() + 5 {
            window.request_frame()?;
            let pixels = gpu.render_pixels(&composition)?;
            let [w, h] = window.size().map(|n| n as usize);
            assert_eq!(pixels.len(), w * h * 4);
            let top = (h - 1) * w * 4;
            assert!(pixels[top + 2].abs_diff(128) <= 1);
            if frame >= 5 && valid_bits > 0 && period_ns.is_finite() && period_ns > 0. {
                samples[frame - 5] = gpu.gpu_duration_ns()?;
            }
            assert!(matches!(window.wait()?, super::Event::Redraw { .. }));
        }
        if valid_bits > 0 && period_ns.is_finite() && period_ns > 0. {
            samples.sort_by(f64::total_cmp);
            eprintln!(
                "RISCO_GPU_TIMING device={:?} valid_bits={valid_bits} period_ns={period_ns} median_ns={} samples_ns={samples:?}",
                gpu.renderer(),
                samples[samples.len() / 2]
            );
        } else {
            eprintln!("RISCO_GPU_TIMING device={:?} unsupported", gpu.renderer());
        }
        let evidence = gpu.memory_evidence();
        let total: u64 = evidence
            .heaps
            .iter()
            .map(|h| h.requested_cumulative_bytes)
            .sum();
        assert!(total > 0);
        eprintln!(
            "RISCO_GPU_MEMORY device={:?} device_type={} requested_bytes={total} heaps={:?}",
            gpu.renderer(),
            evidence.device_type,
            evidence.heaps
        );
        Ok(())
    })
}

pub(super) fn render_frame<const N: usize>(
    gpu: &mut Gpu<'_, N>,
    window: &Connection,
    scene: &crate::Composition<'_, N>,
) -> DrawResult<Vec<u8>> {
    window.request_frame()?;
    let pixels = gpu.render_pixels(scene)?;
    assert!(matches!(window.wait()?, super::Event::Redraw { .. }));
    Ok(pixels)
}

/// One readback pixel by top-origin coordinates. GPU rows start at
/// the bottom, so the row flips here.
#[cfg(feature = "textures")]
pub(super) fn sample_rgba(pixels: &[u8], window: &Connection, x: usize, y: usize) -> crate::Color {
    let [w, h] = window.size();
    let index = ((h as usize - 1 - y) * w as usize + x) * 4;
    [
        pixels[index],
        pixels[index + 1],
        pixels[index + 2],
        pixels[index + 3],
    ]
}

#[cfg(feature = "textures")]
pub(super) fn sample_rgb(pixels: &[u8], window: &Connection, x: usize, y: usize) -> [u8; 3] {
    sample_rgba(pixels, window, x, y)[..3].try_into().unwrap()
}

#[cfg(any(feature = "mesh3d", feature = "textures"))]
pub(super) fn center_rgb(pixels: &[u8], window: &Connection) -> [u8; 3] {
    let [w, h] = window.size();
    let index = ((h as usize / 2) * w as usize + w as usize / 2) * 4;
    pixels[index..index + 3].try_into().unwrap()
}

#[cfg(feature = "textures")]
pub(super) fn rgb_close(got: [u8; 3], want: [u8; 3], tolerance: u8) -> bool {
    got.iter()
        .zip(want)
        .all(|(&a, b)| a.abs_diff(b) <= tolerance)
}

#[cfg(feature = "textures")]
pub(super) fn assert_rgb(
    pixels: &[u8],
    window: &Connection,
    x: usize,
    y: usize,
    want: [u8; 3],
    tolerance: u8,
) {
    let got = sample_rgb(pixels, window, x, y);
    assert!(
        rgb_close(got, want, tolerance),
        "pixel ({x},{y}) got {got:?}, want {want:?}"
    );
}

#[cfg(feature = "mesh3d")]
fn octahedron() -> DrawResult<(crate::Mesh, [crate::Transform3D; 2])> {
    use crate::{Mesh, Transform3D, Vertex};
    let vertex = |p: [f32; 3], c: [u8; 4]| Vertex::new(p, c);
    let mesh = Mesh::new(
        &[
            vertex([1., 0., 0.], [255, 0, 0, 255]),
            vertex([-1., 0., 0.], [0, 255, 0, 255]),
            vertex([0., 1., 0.], [0, 0, 255, 255]),
            vertex([0., -1., 0.], [255, 255, 0, 255]),
            vertex([0., 0., 1.], [0, 255, 255, 255]),
            vertex([0., 0., -1.], [255, 0, 255, 255]),
        ],
        &[
            4, 0, 2, 4, 2, 1, 4, 1, 3, 4, 3, 0, 5, 2, 0, 5, 1, 2, 5, 3, 1, 5, 0, 3,
        ],
    )?;
    let instances = [
        Transform3D::translation([-0.5, 0., 0.]) * Transform3D::scale([1.3; 3]),
        Transform3D::translation([0.6, 0.2, 0.9])
            * Transform3D::rotation_y(0.7)
            * Transform3D::scale([0.9; 3]),
    ];
    Ok((mesh, instances))
}

pub(super) fn comp<const N: usize>(
    clear: crate::Color,
    camera: crate::Camera,
    layers: [crate::Layer<'_>; N],
) -> crate::Composition<'_, N> {
    crate::Composition {
        clear,
        camera,
        layers,
    }
}

fn render_layers(
    window: &mut crate::Window<'_>,
    renderer: &mut crate::Renderer<'_, 3>,
    layers: [crate::Layer<'_>; 3],
) -> DrawResult<(Vec<u8>, usize)> {
    let plan = comp([0, 0, 255, 255], crate::Camera::default(), layers);
    take_opaque_draws();
    window.request_frame()?;
    let pixels = renderer.gpu.render_pixels(&plan)?;
    assert!(matches!(window.wait()?, super::Event::Redraw { .. }));
    Ok((pixels, take_opaque_draws()))
}

pub(super) fn grid_batch() -> DrawResult<crate::Batch> {
    let mut batch = crate::Batch::default();
    batch.reserve_triangles(128 * 128 * 2)?;
    for row in 0..128 {
        for col in 0..128 {
            batch.canvas().rect(
                crate::Rect::new(col as f32 * 2., row as f32 * 2., 2., 2.),
                [col as u8, row as u8, 128, 255],
            )?;
        }
    }
    batch.retain();
    Ok(batch)
}

#[cfg(feature = "mesh3d")]
pub(super) fn pixels_close_rgb(a: &[u8], b: &[u8]) -> bool {
    a.as_chunks::<4>()
        .0
        .iter()
        .zip(b.as_chunks::<4>().0)
        .all(|(p, q)| {
            p[..3]
                .iter()
                .zip(&q[..3])
                .all(|(&x, &y)| x.abs_diff(y) <= 1)
        })
}

/// Alpha tolerance for a readback comparison: one step on 8-bit
/// formats, `two_bit` steps on A2 formats whose alpha quantizes
/// to two bits per blend step.
fn readback_alpha_tolerance<const N: usize>(gpu: &Gpu<'_, N>, two_bit: u8) -> u8 {
    if gpu.two_bit_alpha() { two_bit } else { 1 }
}

/// RGB tolerance for a readback comparison. A CPU device in an
/// 8-bit swapchain blends through 8-bit storage at every step
/// and can land two levels from the reference on gradient
/// fringes. The 10-bit storage the same device prefers
/// otherwise stays within one level.
fn readback_rgb_tolerance<const N: usize>(gpu: &Gpu<'_, N>) -> u8 {
    if gpu.memory_evidence().device_type == 4 && !gpu.two_bit_alpha() {
        2
    } else {
        1
    }
}

/// Compare GPU readback bytes against expected premultiplied bytes.
/// GPU rows start at the bottom. RGB and alpha carry separate
/// tolerances because A2 swapchain formats quantize alpha to two
/// bits while keeping RGB at ten bits.
fn assert_readback_matches(
    gpu_pixels: &[u8],
    expected: &[u8],
    width: i32,
    rgb_tolerance: u8,
    alpha_tolerance: u8,
) {
    assert_eq!(gpu_pixels.len(), expected.len());
    let stride = width as usize * 4;
    let rows = gpu_pixels
        .rchunks_exact(stride)
        .zip(expected.chunks_exact(stride));
    for (y, (gpu_row, cpu_row)) in rows.enumerate() {
        for (x, (actual, want)) in gpu_row
            .as_chunks::<4>()
            .0
            .iter()
            .zip(cpu_row.as_chunks::<4>().0)
            .enumerate()
        {
            assert!(
                actual[..3]
                    .iter()
                    .zip(want)
                    .all(|(&a, &b)| a.abs_diff(b) <= rgb_tolerance)
                    && actual[3].abs_diff(want[3]) <= alpha_tolerance,
                "GPU {actual:?} and CPU {want:?} differ at ({x},{y})"
            );
        }
    }
}

#[test]
#[ignore = "requires a Wayland compositor and GPU readback"]
fn offscreen_matches_gpu_flat_rendering() -> DrawResult {
    use crate::{Batch, Camera, Layer};
    Connection::with_window(c"Offscreen differential", [64, 48], |window| {
        let mut gpu = Gpu::open(window)?;
        let vertex = |x, y, z, color| Vertex::new([x, y, z], color);
        let mut flat = Batch::default();
        flat.triangle([
            vertex(2., 2., 0., [255, 0, 0, 255]),
            vertex(30., 2., 0., [0, 255, 0, 255]),
            vertex(2., 22., 0., [0, 0, 255, 255]),
        ])?;
        flat.rect(10., 8., 20., 12., [255, 255, 0, 128])?;
        flat.triangle([
            vertex(34., 26., 0., [255, 255, 0, 255]),
            vertex(46., 6., 0., [0, 255, 255, 255]),
            vertex(58., 26., 0., [255, 0, 255, 255]),
        ])?;
        // Translucent quad. Its shared diagonal must blend once.
        flat.rect(36., 30., 20., 14., [255, 0, 255, 160])?;
        flat.triangle([
            vertex(4., 28., 0., [255, 128, 0, 255]),
            vertex(28., 28., 2., [255, 128, 0, 255]),
            vertex(4., 44., 0., [255, 128, 0, 255]),
        ])?;
        flat.canvas()
            .clipped(crate::Rect::new(35., 31., 16., 10.))
            .translated(32., 29.)
            .rect(crate::Rect::new(0., 0., 30., 16.), [80, 40, 70, 128])?;
        #[cfg(feature = "vector")]
        {
            let mut canvas = flat.canvas();
            canvas.line(
                crate::Point { x: 6., y: 24. },
                crate::Point { x: 19., y: 24. },
                3.,
                [180, 40, 90, 128],
            )?;
            canvas.fill_circle(crate::Point { x: 32., y: 36. }, 3., [80, 170, 90, 200])?;
        }
        let composition = comp([10, 20, 30, 255], Camera::default(), [Layer::Flat(&flat)]);
        let gpu_pixels = render_frame(&mut gpu, window, &composition)?;
        // GPU readback starts at the bottom and carries the same
        // premultiplied bytes as the CPU target. A2 swapchain formats
        // quantize alpha to two bits, so only that channel loosens.
        let alpha_tolerance = readback_alpha_tolerance(&gpu, 43);
        let [w, h] = window.size();
        let mut cpu = crate::Offscreen::new(w as u32, h as u32)?;
        cpu.draw_composition(&composition)?;
        assert_eq!(gpu_pixels.len(), cpu.pixels().len());
        assert_readback_matches(&gpu_pixels, cpu.pixels(), w, 1, alpha_tolerance);
        Ok(())
    })
}

#[test]
#[ignore = "requires a Wayland compositor and GPU readback"]
fn clipped_external_triangles_match_offscreen() -> DrawResult {
    use crate::{Batch, Camera, Layer, Offscreen, Rect};
    Connection::with_window(c"Clipped external triangles", [64, 48], |window| {
        let mut gpu = Gpu::open(window)?;
        let vertex = |x, y, z, color| Vertex::new([x, y, z], color);
        // Gradient and alpha-fringe triangles tessellated outside the
        // library, larger than the panel on every side, with Z crossing
        // both flat layer planes. Nothing may paint outside the panel.
        let panel = Rect::new(15., 11., 34., 26.);
        let mut flat = Batch::default();
        flat.canvas().clipped(panel).triangles(&[
            [
                vertex(-20., -10., -1.5, [255, 0, 0, 200]),
                vertex(84., 0., 0.5, [0, 255, 0, 220]),
                vertex(10., 58., 1.5, [0, 0, 255, 255]),
            ],
            [
                vertex(0., 44., 0., [240, 200, 60, 0]),
                vertex(64., 6., 0., [240, 200, 60, 0]),
                vertex(64., 14., 0., [240, 200, 60, 255]),
            ],
            [
                vertex(0., 44., 0., [240, 200, 60, 0]),
                vertex(64., 14., 0., [240, 200, 60, 255]),
                vertex(0., 36., 0., [240, 200, 60, 255]),
            ],
        ])?;
        assert!(flat.vertices().iter().all(
            |v| (15. ..=49.).contains(&v.position[0]) && (11. ..=37.).contains(&v.position[1])
        ));
        let composition = comp([10, 20, 30, 255], Camera::default(), [Layer::Flat(&flat)]);
        let gpu_pixels = render_frame(&mut gpu, window, &composition)?;
        let [w, h] = window.size();
        let mut cpu = Offscreen::new(w as u32, h as u32)?;
        cpu.draw_composition(&composition)?;
        assert_eq!(gpu_pixels.len(), cpu.pixels().len());
        let alpha_tolerance = readback_alpha_tolerance(&gpu, 43);
        let rgb_tolerance = readback_rgb_tolerance(&gpu);
        assert_readback_matches(&gpu_pixels, cpu.pixels(), w, rgb_tolerance, alpha_tolerance);
        // Outside the panel both targets keep the clear color. GPU rows
        // start at the bottom.
        for y in 0..h {
            for x in 0..w {
                if (15..49).contains(&x) && (11..37).contains(&y) {
                    continue;
                }
                assert_eq!(cpu.pixel(x as u32, y as u32), Some([10, 20, 30, 255]));
                let row = (h - 1 - y) as usize;
                let index = (row * w as usize + x as usize) * 4;
                assert_eq!(&gpu_pixels[index..index + 4], &[10, 20, 30, 255]);
            }
        }
        Ok(())
    })
}

#[test]
#[ignore = "requires a Wayland compositor and GPU readback"]
fn transparent_destination_layers_match_offscreen() -> DrawResult {
    use crate::{Batch, Camera, Layer, Offscreen};
    Connection::with_window(c"Transparent destination", [64, 48], |window| {
        let mut gpu = Gpu::open(window)?;
        // A transparent clear, translucent layers over it, and a
        // zero alpha layer on top. Straight inputs composite
        // source-over into premultiplied storage on both paths.
        let mut red = Batch::default();
        red.rect(0., 0., 32., 48., [255, 0, 0, 128])?;
        let mut green = Batch::default();
        green.rect(16., 0., 32., 48., [0, 255, 0, 128])?;
        let mut clear_color = Batch::default();
        clear_color.rect(32., 0., 32., 48., [255, 255, 0, 0])?;
        let composition = comp(
            [10, 20, 30, 0],
            Camera::default(),
            [
                Layer::Flat(&red),
                Layer::Flat(&green),
                Layer::Flat(&clear_color),
            ],
        );
        let gpu_pixels = render_frame(&mut gpu, window, &composition)?;
        let [w, h] = window.size();
        let mut cpu = Offscreen::new(w as u32, h as u32)?;
        cpu.draw_composition(&composition)?;
        // Two alpha bits quantize each layer. The stored alpha read
        // back into the next blend can push the result one full
        // two-bit step from the CPU byte, while RGB stays exact.
        let alpha_tolerance = readback_alpha_tolerance(&gpu, 85);
        assert_readback_matches(&gpu_pixels, cpu.pixels(), w, 2, alpha_tolerance);
        // The zero alpha layer leaves the far right fully transparent.
        let [w, h] = window.size();
        let index = ((h as usize - 1) * w as usize + w as usize - 1) * 4;
        assert_eq!(&cpu.pixels()[index..index + 4], &[0, 0, 0, 0]);
        Ok(())
    })
}

#[test]
#[ignore = "requires a Wayland compositor and GPU readback"]
fn two_bit_alpha_matches_per_step_quantization() -> DrawResult {
    use crate::{Batch, Camera, Layer, Offscreen};
    Connection::with_window(c"Two bit alpha", [64, 48], |window| {
        let mut gpu = Gpu::open(window)?;
        // Alphas 85 and 170 are exact in two bits. Their blend lands
        // at 198 on the CPU, far from every two-bit rounding boundary,
        // and quantizes to 170 after the second layer. The first
        // layer stores its exact 85, so per-step quantization and
        // final quantization agree here.
        let mut red = Batch::default();
        red.rect(0., 0., 32., 48., [255, 0, 0, 85])?;
        let mut green = Batch::default();
        green.rect(16., 0., 32., 48., [0, 255, 0, 170])?;
        let mut blue = Batch::default();
        blue.rect(32., 0., 16., 48., [0, 0, 255, 255])?;
        let composition = comp(
            [0, 0, 0, 0],
            Camera::default(),
            [Layer::Flat(&red), Layer::Flat(&green), Layer::Flat(&blue)],
        );
        let gpu_pixels = render_frame(&mut gpu, window, &composition)?;
        let [w, h] = window.size();
        let mut cpu = Offscreen::new(w as u32, h as u32)?;
        cpu.draw_composition(&composition)?;
        // An opaque source over a translucent destination reaches
        // alpha 255 exactly on every format, two bits included.
        let index = ((h as usize - 1 - 24) * w as usize + 40) * 4;
        assert_eq!(gpu_pixels[index + 3], 255);
        assert!(gpu_pixels[index].abs_diff(0) <= 1);
        assert!(gpu_pixels[index + 1].abs_diff(0) <= 1);
        assert!(gpu_pixels[index + 2].abs_diff(255) <= 1);
        let two_bit = gpu.two_bit_alpha();
        let mut expected = cpu.pixels().to_vec();
        if two_bit {
            for pixel in expected.as_chunks_mut::<4>().0 {
                pixel[3] = (((u16::from(pixel[3]) * 3 + 127) / 255) * 85) as u8;
            }
        }
        let alpha_tolerance = readback_alpha_tolerance(&gpu, 0);
        assert_readback_matches(&gpu_pixels, &expected, w, 1, alpha_tolerance);
        Ok(())
    })
}

/// A world, backdrop and flat composition reads back from the GPU
/// byte-identically on every repeat across swapchain images. With
/// the soft renderer the same composition also matches the CPU
/// target within one channel step (two on a CPU device in an
/// 8-bit swapchain, as in the clipped-triangle differential),
/// and the soft target at four threads matches the
/// single-thread target byte for byte. Three opaque world
/// triangles at distinct depths overlap in the center, where the
/// nearest depth wins on both paths. The scene stays sparse on
/// purpose: with hundreds of overlapping edges, a pixel center
/// lands on an edge whose fill rule differs between the hardware
/// rasterizer and the CPU scan converter, and the winning color
/// flips by more than one step there.
#[test]
#[ignore = "requires a Wayland compositor and GPU readback"]
fn world_backdrop_and_flat_match_offscreen() -> DrawResult {
    #[cfg(feature = "soft")]
    use crate::Offscreen;
    use crate::{Batch, Camera, Layer, Vertex};
    Connection::with_window(c"World differential", [320, 240], |window| {
        let mut gpu = Gpu::open(window)?;
        let mut world = Batch::default();
        world.triangle([
            Vertex::new([-2., -2., -0.5], [200, 30, 60, 255]),
            Vertex::new([2., -2., -0.5], [200, 30, 60, 255]),
            Vertex::new([0., 2., -0.5], [200, 30, 60, 255]),
        ])?;
        world.triangle([
            Vertex::new([-1.2, -1.2, 0.25], [30, 200, 90, 255]),
            Vertex::new([1.2, -1.2, 0.25], [30, 200, 90, 255]),
            Vertex::new([0., 1.4, 0.25], [30, 200, 90, 255]),
        ])?;
        world.triangle([
            Vertex::new([-0.5, -0.6, 1.], [60, 90, 230, 255]),
            Vertex::new([0.7, -0.6, 1.], [60, 90, 230, 255]),
            Vertex::new([0.1, 0.8, 1.], [60, 90, 230, 255]),
        ])?;
        let mut backdrop = Batch::default();
        backdrop.rect(0., 0., 320., 240., [36, 48, 96, 255])?;
        backdrop.rect(200., 20., 100., 90., [120, 80, 40, 255])?;
        let mut flat = Batch::default();
        flat.rect(20., 150., 120., 60., [255, 200, 40, 128])?;
        flat.triangle([
            Vertex::new([220., 150., 0.], [240, 60, 90, 170]),
            Vertex::new([300., 150., 0.], [240, 60, 90, 170]),
            Vertex::new([260., 220., 0.], [240, 60, 90, 170]),
        ])?;
        flat.rect(280., 200., 32., 32., [10, 220, 160, 255])?;
        let composition = comp(
            [9, 16, 33, 255],
            Camera::default(),
            [
                Layer::World(&world),
                Layer::Backdrop(&backdrop),
                Layer::Flat(&flat),
            ],
        );
        let mut first = None;
        for _ in 0..6 {
            let pixels = render_frame(&mut gpu, window, &composition)?;
            match &first {
                None => first = Some(pixels),
                Some(expected) => assert_eq!(
                    pixels, *expected,
                    "GPU repeat render must be byte-identical"
                ),
            }
        }
        #[cfg(feature = "soft")]
        {
            let gpu_pixels = first.unwrap();
            let [w, h] = window.size();
            let mut cpu = Offscreen::new(w as u32, h as u32)?;
            cpu.draw_composition(&composition)?;
            assert_eq!(gpu_pixels.len(), cpu.pixels().len());
            let alpha_tolerance = readback_alpha_tolerance(&gpu, 43);
            let rgb_tolerance = readback_rgb_tolerance(&gpu);
            assert_readback_matches(&gpu_pixels, cpu.pixels(), w, rgb_tolerance, alpha_tolerance);
            #[cfg(feature = "std")]
            {
                let mut threaded = Offscreen::with_threads(w as u32, h as u32, 4)?;
                threaded.draw_composition(&composition)?;
                assert_eq!(
                    threaded.pixels(),
                    cpu.pixels(),
                    "soft thread count changed the pixels"
                );
            }
        }
        Ok(())
    })
}

#[cfg(feature = "mesh3d")]
#[test]
#[ignore = "requires a Wayland compositor and GPU readback"]
fn indexed_world_matches_expanded_world() -> DrawResult {
    use crate::{Batch, Camera, Error, Layer, Transform3D};
    Connection::with_window(c"Indexed mesh", [320, 240], |window| {
        let mut gpu = Gpu::open(window)?;
        let (mesh, instances) = octahedron()?;
        let camera = Camera {
            distance: 6.,
            pitch_degrees: 18.,
        };
        let indexed = comp(
            [9, 16, 33, 255],
            camera,
            [Layer::IndexedWorld(&mesh, &instances, None)],
        );
        let mut expanded_batch = Batch::default();
        expanded_batch.mesh_instances(&mesh, &instances)?;
        let expanded = comp([9, 16, 33, 255], camera, [Layer::World(&expanded_batch)]);
        let camera_view = camera.view();
        let viewed = comp(
            [9, 16, 33, 255],
            camera,
            [Layer::WorldView(&expanded_batch, &camera_view)],
        );
        window.request_frame()?;
        let indexed_pixels = gpu.render_pixels(&indexed)?;
        assert_eq!(
            DRAWS.take(),
            (
                instances::calls(instances.len()),
                instances.len() * mesh.indices().len()
            )
        );
        window.request_frame()?;
        let expanded_pixels = gpu.render_pixels(&expanded)?;
        assert_eq!(DRAWS.take(), (1, instances.len() * mesh.indices().len()));
        window.request_frame()?;
        let viewed_pixels = gpu.render_pixels(&viewed)?;
        assert!(
            pixels_close_rgb(&indexed_pixels, &expanded_pixels),
            "indexed differs"
        );
        assert!(
            pixels_close_rgb(&viewed_pixels, &expanded_pixels),
            "view differs"
        );
        let bad = [Transform3D::translation([f32::NAN, 0., 0.])];
        let invalid = comp([0; 4], camera, [Layer::IndexedWorld(&mesh, &bad, None)]);
        assert_eq!(
            gpu.render_pixels(&invalid).err(),
            Some(Error::InvalidGeometry)
        );
        Ok(())
    })
}

/// Custom-view and indexed layers force fresh command recording on
/// Vulkan. Cycling back to a plain layer with the same vertex count
/// and camera, or to an empty layer, must not replay the recorded
/// custom commands on any swapchain image. Every phase renders six
/// frames so each image is warmed before the transition.
#[cfg(feature = "mesh3d")]
#[test]
#[ignore = "requires a Wayland compositor and GPU readback"]
fn custom_view_transitions_do_not_reuse_recorded_commands() -> DrawResult {
    use crate::{Batch, Camera, Layer, Mesh, Transform3D};
    Connection::with_window(c"Custom transitions", [320, 240], |window| {
        let mut gpu = Gpu::open(window)?;
        let vertex = |p: [f32; 3]| Vertex::new(p, [255, 0, 0, 255]);
        let mut triangle = Batch::default();
        triangle.triangle([
            vertex([-1., -1., 0.]),
            vertex([1., -1., 0.]),
            vertex([0., 1., 0.]),
        ])?;
        triangle.retain();
        let empty = Batch::default();
        let camera = Camera {
            distance: 6.,
            pitch_degrees: 18.,
        };
        let clear = [9, 16, 33, 255];
        let plain = comp(clear, camera, [Layer::World(&triangle)]);
        let shifted = camera.view() * Transform3D::translation([-1.5, 0., 0.]);
        let custom = comp(clear, camera, [Layer::WorldView(&triangle, &shifted)]);
        let flat_empty = comp(clear, camera, [Layer::Flat(&empty)]);

        let mesh_vertices = [
            vertex([0.8, 0., 0.]),
            vertex([-0.8, 0., 0.]),
            vertex([0., 0.8, 0.]),
            vertex([0., -0.8, 0.]),
            vertex([0., 0., 0.8]),
            vertex([0., 0., -0.8]),
        ];
        let mesh_indices = [
            4, 0, 2, 4, 2, 1, 4, 1, 3, 4, 3, 0, 5, 2, 0, 5, 1, 2, 5, 3, 1, 5, 0, 3,
        ];
        let mesh = Mesh::new(&mesh_vertices, &mesh_indices)?;
        let instances = [Transform3D::IDENTITY];
        let indexed = comp(
            clear,
            camera,
            [Layer::IndexedWorld(&mesh, &instances, None)],
        );
        let uninstanced = comp(clear, camera, [Layer::IndexedWorld(&mesh, &[], None)]);

        // Warm every image with the plain layer, then the custom one.
        let mut expected_plain = Vec::new();
        for _ in 0..6 {
            expected_plain = render_frame(&mut gpu, window, &plain)?;
        }
        let mut custom_pixels = Vec::new();
        for _ in 0..6 {
            custom_pixels = render_frame(&mut gpu, window, &custom)?;
        }
        assert!(
            !pixels_close_rgb(&custom_pixels, &expected_plain),
            "views must differ"
        );
        // Back to plain with the same count and camera.
        for _ in 0..6 {
            let pixels = render_frame(&mut gpu, window, &plain)?;
            assert!(
                pixels_close_rgb(&pixels, &expected_plain),
                "stale custom commands"
            );
        }

        let expected_empty = render_frame(&mut gpu, window, &flat_empty)?;
        for _ in 0..6 {
            render_frame(&mut gpu, window, &indexed)?;
        }
        // Indexed drawing replaced by an empty flat layer.
        for _ in 0..6 {
            let pixels = render_frame(&mut gpu, window, &flat_empty)?;
            assert!(
                pixels_close_rgb(&pixels, &expected_empty),
                "stale indexed commands"
            );
        }
        for _ in 0..6 {
            render_frame(&mut gpu, window, &indexed)?;
        }
        // Indexed drawing with no instances left.
        for _ in 0..6 {
            let pixels = render_frame(&mut gpu, window, &uninstanced)?;
            assert!(
                pixels_close_rgb(&pixels, &expected_empty),
                "stale instance commands"
            );
        }
        Ok(())
    })
}

/// Indexed geometry under an explicit view renders like the same
/// geometry expanded into a batch under that view, in the same
/// frame as layers using other views.
#[cfg(feature = "mesh3d")]
#[test]
#[ignore = "requires a Wayland compositor and GPU readback"]
fn indexed_world_with_explicit_view_matches_expanded() -> DrawResult {
    use crate::{Batch, Camera, Layer, Transform3D};
    Connection::with_window(c"Mixed views", [320, 240], |window| {
        let mut gpu = Gpu::open(window)?;
        let (mesh, instances) = octahedron()?;
        let mut expanded_batch = Batch::default();
        expanded_batch.mesh_instances(&mesh, &instances)?;
        let camera = Camera {
            distance: 6.,
            pitch_degrees: 18.,
        };
        let rig = Transform3D::look_at([2.5, 1.5, 6.], [0., 0., 0.], [0., 1., 0.])?;
        let mixed = comp(
            [9, 16, 33, 255],
            camera,
            [
                Layer::WorldView(&expanded_batch, &rig),
                Layer::IndexedWorld(&mesh, &instances, Some(&rig)),
                Layer::IndexedWorld(&mesh, &instances, None),
            ],
        );
        let expected_mixed = comp(
            [9, 16, 33, 255],
            camera,
            [
                Layer::WorldView(&expanded_batch, &rig),
                Layer::WorldView(&expanded_batch, &rig),
                Layer::World(&expanded_batch),
            ],
        );
        window.request_frame()?;
        let mixed_pixels = gpu.render_pixels(&mixed)?;
        assert_eq!(
            DRAWS.take(),
            (
                1 + 2 * instances::calls(instances.len()),
                3 * instances.len() * mesh.indices().len()
            )
        );
        {
            assert_eq!(BINDS.take(), [2, 1, 5]);
        }
        window.request_frame()?;
        let expected_pixels = gpu.render_pixels(&expected_mixed)?;
        assert!(
            pixels_close_rgb(&mixed_pixels, &expected_pixels),
            "mixed views differ"
        );
        Ok(())
    })
}

#[cfg(all(feature = "soft", feature = "mesh3d", feature = "font-atlas"))]
#[test]
#[ignore = "requires a presentation device"]
fn portable_scene_matches_cpu_after_texture_edit() -> DrawResult {
    super::check_pixels::verify()
}
