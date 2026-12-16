# Risco

Risco is a small Rust drawing library for Linux and Windows games and applications. Its default scene draws two pixel-space layers around a 3D scene. You can also choose your own layer order. Each nonempty plain layer submits one triangle batch. A textured layer submits one draw per run of matching texture handles. The renderer reuses its vertex storage across frames.

Risco uses no third-party Rust crates. The renderer uses the native window system of the target platform and the system Vulkan loader, `libvulkan` on Linux and `vulkan-1.dll` on Windows. On Linux the window is Wayland with xdg-shell and the system `wayland-client` library, presented through a direct Vulkan Wayland surface. On Windows the window is Win32, presented through a direct Vulkan Win32 surface. Prism prints the renderer name. The default feature is `window`, and it selects Vulkan with no separate backend choice. The older `wayland` and `vulkan` features remain as aliases for `window`.

Migrating from a release with the OpenGL backend: windowed builds now need the system Vulkan loader (`libvulkan` on Linux, `vulkan-1.dll` on Windows), the `Error` variants `EglUnavailable`, `UnsupportedProfile`, `ContextCreation` and `DrawFailed` were removed, and `tools/compact.sh` takes no backend argument and always writes to `target/compact/`.

## Windows x64

Build on Windows with the Rust MSVC or GNU toolchain. The renderer uses Win32 and links `vulkan-1.dll` as an import, so the operating system resolves it before `main` runs. Install a GPU driver that provides Vulkan. Risco uses the Windows 10 per-monitor DPI APIs. A windowed binary does not start at all without the loader on the machine, while the CPU-only builds and tests need neither it nor FreeType.

```sh
cargo run --locked --release --example prism
cargo run --locked --release --features input,text,mesh3d,vector --example sunward
```

Only the optional `vector-font` feature needs a FreeType DLL on Windows. Put the matching x64 `freetype.dll` beside the executable. The font example accepts a path as its first argument. The Vulkan probe reports working set and private commit on Windows. The CPU rotation comparison uses Linux-specific tools.

## Run the examples

Use Forge with a Rust 2024 toolchain and the development libraries listed above.

```sh
forge run --release --example panel
forge run --release --example prism
forge run --release --features input --example editor
forge run --release --features input,text --example timeline
```

[Panel](examples/panel.rs) draws a switch and waits for input. [Prism](examples/prism.rs) combines a rotating mesh with a 2D background and controls. Space toggles the switch or pauses the animation. Escape exits. [Editor](examples/editor.rs) keeps shapes in a retained batch and edits them with the pointer and keyboard. Drag a shape to move it, click empty space to deselect, right-click or press R to cycle color, scroll or use arrow keys to resize and move, Tab cycles the selection, Enter duplicates, Delete removes.

[Timeline](examples/timeline.rs) displays a scrollable grid of 8,192 cells. Four retained batches hold the panels, visible cells, selection and text. Click or drag to select a cell. Use the wheel to scroll independently. The arrow keys, Tab, Home and End bring the selection back into view. Space and Enter cycle values. Keys 1 through 4 set a value directly.

## Play Sunward

[Sunward](examples/sunward/main.rs) is a third-person game. Collect six turquoise shards, avoid the red sentries and return to the gold gate. You have three hearts. The radar rotates with the camera. The white marker points along the character's heading.

```sh
forge run --locked --release --features input,text,vector,mesh3d --example sunward
```

| Action | Controls |
|---|---|
| Play, resume or retry | Click the button or press Enter |
| Move relative to the camera | W, A, S, D |
| Orbit and tilt | Drag with the right mouse button. Q and E also turn the camera. |
| Zoom | Mouse wheel |
| Dash in the current direction | Space or left click. The meter refills in 1.6 seconds. |
| Pause | P or the pause button. Losing keyboard focus also pauses the game. |
| Exit | Escape |

The [simulation](examples/sunward/sim.rs) advances at 120 ticks per second. It owns collision, pursuit, health and pickup rules. The [environment](examples/sunward/art.rs) uses indexed terrain and repeated mesh instances. The [HUD](examples/sunward/ui.rs) retains the panels and labels separately from moving markers. The game uses the public drawing and input APIs without extra dependencies.

Append `-- --replay` to the command to run a deterministic route and exit. The replay advances two ticks per redraw. It prints the legacy summary line with mean microseconds per frame for simulation and geometry together (`build_us`) and the call to `Renderer::present` (`present_us`) over all presented frames, followed by a `sunward-replay-v1` row with cold, warmup and measured frame distributions and a strict completeness gate for the known route. Window waits and initial asset construction are outside both legacy timers. Presentation can include driver waits. Use GPU timestamps to measure GPU execution separately.

## Vulkan

```sh
forge run --locked --release --example prism
forge run --locked --release --example panel
```

Both examples run on the same platform event loop, with different scenes. The Vulkan renderer targets 64-bit Linux with a graphics queue that can present to Wayland and 64-bit Windows with a graphics queue that can present to a Win32 window through `VK_KHR_win32_surface`. It selects the first compatible device in loader order. It needs a UNORM surface format, D16 depth and coherent host-visible memory for vertex uploads. The renderer prefers mailbox presentation with one image above the surface minimum when available. FIFO is the fallback. The compositor schedules animation through frame callbacks.

Each swapchain image owns a mapped vertex buffer, a command buffer and synchronization objects. Risco uploads a retained batch in full the first time each image uses it, or when the buffer or batch offset changes. Each image tracks the revision it received. Risco skips unchanged batches and keeps the last two distinct edit ranges. It combines overlapping ranges and copies distant edits separately. An image that misses more history gets a full upload.

A world draw whose vertices all have alpha 255 binds a blend-disabled pipeline variant with the same depth test and write. Source-over at alpha one writes the source unchanged, so the pixels match the blending pipeline without the framebuffer read-modify-write. A world batch or mesh with any translucent vertex keeps blending as a whole, and flat, backdrop and textured layers always blend, since texel alpha is not known when a textured draw is recorded. The variant pipelines build on first use.

`Layer::Backdrop(&batch)` draws a pixel-space batch like `Layer::Flat`, with the same coverage, interpolation and blending, but depth-tests every fragment at the far plane and writes no depth. Vertex Z is ignored. Place it after opaque world layers and it fills only the pixels they left uncovered, so a sky or gradient no longer shades the area under the terrain; place it before translucent world layers that should blend over it, since those write depth and would occlude it. World geometry exactly at the far plane does not occlude a backdrop. The backdrop pipeline builds on first use. `Offscreen` has no depth and rejects nonempty world layers, so there a backdrop draws in array order like `Flat`, still ignoring vertex Z. Sunward draws its sky this way, after the land, rocks, drones and crystals and before the actors and HUD.

Recording is per command buffer, one per swapchain image. Risco reuses an image's recorded commands only while its draw key stays compatible in layers, bindings, clear color and camera. A nonempty `WorldView` layer records again each frame, and so does an indexed layer below the instancing threshold, because their matrices are pushed as constants. At or above 256 instances an indexed layer streams fresh matrices, so it can reuse that image's recording while the key stays compatible. A resize rebuilds the swapchain. Readback buffers exist only in test builds.

The checked-in SPIR-V files let ordinary builds run without a shader compiler. After editing the GLSL sources in `src/platform/vulkan`, run `./tools/shaders.sh` with `glslc` and `spirv-val` installed. This updates `shaders.manifest` too.

## Compact example builds

On Linux x86-64 with glibc, the optional [compact build](tools/compact.sh) keeps debug information in separate files. It needs Forge with the `nightly-2026-11-13` backend, the matching `rust-src` component, `jq`, `llvm-objcopy` and the [native development libraries](#test). The first build recompiles the standard library. The regular release build keeps its existing toolchain and settings.

```sh
./tools/compact.sh
./target/compact/prism
```

The script discovers executable examples through Cargo metadata, including targets under `bench/`. It enables each example's required features and writes every build to `target/compact/`. The standalone `vulkan` diagnostic is named `vulkan-probe` there so its name stays distinct from the directory name of its source target.

Ship the executable and archive its matching `.debug` file. The compact build prints addresses in panic backtraces. For source locations, put the matching file beside the executable and open the executable and core dump in GDB. Keep both files from the same build, since rebuilding can change addresses.

## Driver selection on hybrid Linux systems

For a controlled comparison on Intel, check that the Intel Vulkan manifest exists and that both programs report the same physical GPU. The following command limits Vulkan enumeration to that driver for one run. Omit the override for normal device selection. Risco leaves vendor selection to the system. Measure CPU time alongside memory, since a smaller resident set can still cost more CPU per frame.

```sh
env VK_DRIVER_FILES=/usr/share/vulkan/icd.d/intel_icd.json forge run --locked --release --example prism
```

## Draw a frame

```rust,no_run
use risco::{Control, DrawResult, Rect, run};

fn main() -> DrawResult {
    run(c"Rectangle", [420, 240], |frame, scene| {
        let [w, h] = frame.size;
        scene.clear = [9, 16, 33, 255];
        let bounds = Rect::new(w / 2. - 40., h / 2. - 20., 80., 40.);
        scene.canvas().rect(bounds, [87, 248, 206, 255])?;
        Ok(Control::Wait)
    })
}
```

The callback returns `DrawResult<Control>`. Return `Ok(Control::Animate)` for another frame, `Ok(Control::Wait)` to redraw on input or configuration changes, or `Ok(Control::Exit)` to exit without presenting. Use `?` on drawing and reservation calls. A failed allocation preserves the batch. A callback error ends the loop before submission. Match `risco::Error` variants such as `OutOfMemory`, `CapacityOverflow`, `InvalidGeometry`, `InvalidCamera` and `DeviceLost` to handle failures.

`scene.canvas()` borrows the overlay. Use `batch.canvas()` for other pixel-space layers. Canvas coordinates are pixels with positive Y down. A translated or transformed canvas borrows its parent and applies a local affine transform. Dropping that borrow restores the parent coordinates. [Panel](examples/panel.rs) draws a rotated, zoomed control in local coordinates and hit-tests the pointer through the cached inverse transform.

`Rect::contains(point)` hit-tests the half-open rectangle `[origin, origin + size)` on both axes: origin edges are inside, far edges are outside, and an edge shared by two abutting rectangles belongs to the one that starts there. Zero or negative extents and NaN values contain nothing; nothing is normalized. `Transform2D` builds from `translation`, `scale` and `rotation` (radians, positive turns X toward Y, clockwise where Y points down), composes with `*` like `Transform3D` (`parent * local` applies `local` first), and maps points with `apply`. `inverse()` returns the undoing transform or `None` for a singular, non-finite or unrepresentable one; cache it while the transform is unchanged and map pointer positions through it into local coordinates for hit testing, as [Panel](examples/panel.rs) does for its rotated, zoomed control.

For hit testing, `rect.contains(point)` uses the half-open rectangle `[origin, origin + size)` on both axes, so a point on an edge shared by two abutting rectangles belongs to exactly one of them. Nothing is normalized: a zero or negative extent contains nothing, and neither does a NaN origin, extent or point.

Canvas drawing checks points and rectangle sizes in every build. A non-finite point, a negative width or height, or an overflowing right or bottom edge returns `InvalidGeometry` and appends nothing. Zero width or height stays valid. The raw `Batch` appends take coordinates in the unit of the layer that submits them and store values as given, with the same behavior in debug and release builds. Negative sizes and non-finite coordinates pass through the raw calls. Callers that need checks on those paths validate before appending.

A batch stores triangles with per-vertex RGBA bytes. Two triangles form each quad or rectangle. For a known count, call `batch.reserve_triangles(count)?` before drawing. For a fixed mesh, prepare an array once and use `batch.triangles(&faces)?`. The batch owns its copy. Each batch and the combined Vulkan vertex stream must fit a 32-bit unsigned vertex count.

## Draw offscreen

`Offscreen` renders flat batches into reusable RGBA8 memory on the CPU, with no display or driver needed. Rows run from the top. Drawing allocates nothing and reuses the buffer across calls.

```rust
use risco::{Batch, DrawResult, Offscreen, Rect};

fn main() -> DrawResult {
    let mut chart = Batch::default();
    chart.canvas().rect(Rect::new(0., 0., 32., 32.), [87, 248, 206, 255])?;
    let mut target = Offscreen::new(64, 48)?;
    target.clear([9, 16, 33, 255]);
    target.draw_batch(&chart);
    assert_eq!(target.pixel(0, 0), Some([87, 248, 206, 255]));
    Ok(())
}
```

Coverage follows pixel centers and the top-left rule. The rasterizer skips non-finite triangles and those that miss every pixel center or lie beyond the Z range [-1, 1]. See the [offscreen benchmark](bench/offscreen.md) for workloads with different visible areas.

For opaque integer rectangles, `fill_rgb_rect` skips batch construction and triangle rasterization. The origin is the top left corner of the rectangle and the size is unsigned, so negative origins clip against the target. The rectangle covers `[x, x + width)` by `[y, y + height)` pixels before clipping. Zero area and fully outside rectangles change nothing, and extreme values saturate instead of overflowing. Covered pixels become `[red, green, blue, 255]` exactly and replace whatever was there, including translucent pixels. The call allocates nothing. Translucent, fractional or transformed rectangles still use `draw_batch`.

```rust
use risco::{DrawResult, Offscreen};

fn main() -> DrawResult {
    let mut target = Offscreen::new(64, 48)?;
    target.clear([9, 16, 33, 255]);
    target.fill_rgb_rect(8, 12, 48, 24, [87, 248, 206]);
    target.fill_rgb_rect(-4, -4, 12, 12, [255, 193, 109]);
    assert_eq!(target.pixel(0, 0), Some([255, 193, 109, 255]));
    assert_eq!(target.pixel(40, 20), Some([87, 248, 206, 255]));
    assert_eq!(target.pixel(8, 40), Some([9, 16, 33, 255]));
    Ok(())
}
```

The Vulkan renderer and `Offscreen` both blend straight RGBA input using Porter-Duff source-over. The stored color is `src_rgb * src_alpha + dst_premult * (1 - src_alpha)` and the stored alpha is `src_alpha + dst_alpha * (1 - src_alpha)`. A fully transparent pixel reads back as `[0, 0, 0, 0]`. Call `Offscreen::write_straight` with a buffer of the same length as `pixels()` before passing the result to `Image::new`. Low alpha can cause rounding loss.

`draw_composition` clears to the composition color, then draws flat layers in order. A nonempty world or textured layer returns `Error::UnsupportedLayer` and leaves the target untouched. An empty world layer is accepted, as the renderer skips it. `resize` always zeroes the image, reuses storage when capacity fits, and keeps the old target when the new size fails. See the [offscreen example](examples/offscreen.rs).

Callers that already own compatible memory draw into it in place with `SurfaceMut` instead of copying an `Offscreen` frame. Wrap a framebuffer, a staging buffer or a subarea of a larger image with its width, height and byte stride between row starts. The memory holds the same premultiplied RGBA8 bytes, top row first. The stride may exceed the visible row and may be odd, the slice may start at any byte offset, and no padding is required after the last row. Construction preserves the bytes, drawing writes only visible pixels, and padding, prefix and trailing bytes stay untouched. Translucent drawing blends against the premultiplied contents already there, so the buffer does not need zeroing first. Straight-alpha and BGRA data are not converted. `clear`, `fill_rgb_rect`, `draw_batch` and `draw_composition` match the `Offscreen` calls, including layer validation before clearing, and allocate nothing. See the [surface example](examples/surface.rs).

```rust
use risco::{DrawResult, SurfaceMut};

fn main() -> DrawResult {
    // A 64 by 40 panel inside a wider 96 pixel framebuffer.
    let mut framebuffer = vec![0u8; 96 * 64 * 4];
    let stride = 96 * 4;
    let start = 8 * stride + 10 * 4;
    let mut panel = SurfaceMut::new(&mut framebuffer[start..], 64, 40, stride)?;
    panel.clear([16, 20, 28, 255]);
    panel.fill_rgb_rect(0, 0, 64, 6, [58, 66, 84]);
    Ok(())
}
```

Vulkan A2 swapchain formats store four alpha levels. Each layer rounds to one of those levels, so differences from the CPU result can accumulate. Window transparency also depends on the compositor and the surface format.

## Clip drawing to a rectangle

`canvas.clipped(rect)` returns a borrowed canvas that cuts triangles, quads and rectangles at `rect`. The rectangle is in pixel space. Dropping the borrow restores the parent canvas. Nesting `clipped` calls intersects the rectangles, and disjoint rectangles clip everything away.

```rust
use risco::{Batch, Rect};

fn main() -> risco::DrawResult {
    let mut batch = Batch::default();
    let track = Rect::new(100., 100., 112., 64.);
    let mut canvas = batch.canvas();
    canvas.rect(track, [56, 74, 104, 255])?;
    canvas
        .clipped(track)
        .translated(100., 100.)
        .rect(Rect::new(80., 8., 48., 48.), [238, 245, 255, 255])?;
    assert!(batch.vertices()[6..]
        .iter()
        .all(|v| v.position[0] <= 212.));
    Ok(())
}
```

Nested clips intersect in pixel coordinates. Local transforms apply before clipping. Empty or nonfinite clip bounds hide the contents. A clip rectangle with negative dimensions spans its two corners.

A clipped triangle can produce up to five triangles, a quad up to ten. The clipped view omits `track_rect` because clipping can change the vertex count.

Triangles tessellated outside the library, with per-vertex color, enter through `clipped.triangles(&faces)`. This is the checked, clipped counterpart of the raw `Batch::triangles`, which stores values as given. The view transform applies to X and Y before clipping in pixel space; Z is carried through and interpolated at crossings, so the depth field survives the cut. Colors are straight RGBA: color and Z stay in f64 through every clip plane and round only when the final vertex is emitted, so a vertex created at a crossing stores the exact field value at that crossing rounded to the nearest byte, however many planes produced it, while uniform colors stay exact. Triangles fully inside keep their attributes, triangles fully outside are dropped, and only emitted vertices can grow the allocation. A non-finite vertex anywhere in the slice, or an allocation failure partway through, returns an error and leaves the batch, its marks, tracked handles and retention unchanged.

## Draw antialiased shapes

The opt-in `vector` feature adds `line`, `polyline`, `fill_circle`, `fill_rounded_rect`, `quadratic_bezier` and `cubic_bezier` methods to `Canvas`. The feature needs no renderer, so the same calls work with `--no-default-features` and `Offscreen`. Shapes emit ordinary packed vertices into the batch, and the renderer draws them with no shader change.

```sh
forge run --locked --release --no-default-features --features vector --example vector
```

```rust
#[cfg(feature = "vector")]
fn main() -> risco::DrawResult {
    use risco::{Batch, Offscreen, Point, Rect};

    let mut batch = Batch::default();
    let mut canvas = batch.canvas();
    canvas.line(Point { x: 4., y: 20. }, Point { x: 60., y: 20. }, 3., [238, 245, 255, 255])?;
    canvas.fill_circle(Point { x: 32., y: 44. }, 10., [87, 248, 206, 255])?;
    canvas.fill_rounded_rect(Rect::new(48., 34., 32., 20.), 6., [178, 132, 255, 255])?;
    canvas.quadratic_bezier(
        Point { x: 4., y: 66. },
        Point { x: 32., y: 50. },
        Point { x: 60., y: 66. },
        3.,
        [255, 214, 64, 255],
    )?;
    let mut target = Offscreen::new(84, 76)?;
    target.clear([9, 16, 33, 255]);
    target.draw_batch(&batch);
    assert_eq!(target.pixel(32, 44), Some([87, 248, 206, 255]));
    Ok(())
}

#[cfg(not(feature = "vector"))]
fn main() {}
```

Each edge gets a one pixel feather centred on the nominal edge. Alpha reaches the input value half a pixel inside the edge and zero half a pixel outside it. Feather vertices carry the input RGB with zero alpha. Blending uses straight source-over, so the feather keeps the input colour instead of darkening toward black.

Line, polyline and Bezier strokes have round caps. Adjacent segments share one cross section at each join, so a translucent stroke blends once there instead of twice. Self-intersections and exact reversals can blend the retraced area twice. Miter joins stop at four times the half width. Tessellation targets a 0.125 pixel edge tolerance under fixed caps. A filled circle uses at most 512 segments, a rounded corner or a stroke cap at most 64, and a Bezier stroke at most 512 segments. Past those caps the error can exceed 0.125 pixels.

Points must be finite, stroke widths must be positive and finite, and radii must be finite and non-negative. Invalid calls return `Error::InvalidGeometry` and leave the batch unchanged. An empty polyline, a zero circle radius and a zero-area rounded rectangle draw nothing. Duplicate points collapse. A zero-length line draws a dot. Each call reserves its triangles before writing the first vertex and streams points without a scratch buffer, so a reserved batch redraws with no new allocation in the vector code. The methods live on `Canvas` itself. Clipped and transformed views do not expose them, so compute pixel coordinates before the call when a view transform is in use.

## Update a retained layer

Risco clears transient batches before each callback and keeps their capacity. Call `retain()` after drawing geometry that should survive frame resets. [Prism](examples/prism.rs) tracks a rectangle for its progress bar and saves a mark before the pause controls.

```rust
use risco::{Batch, DrawResult, Rect};

fn main() -> DrawResult {
    let mut ui = Batch::default();
    let bar = ui.canvas().track_rect(Rect::new(8., 8., 0., 4.), [87, 248, 206, 255])?;
    let end = ui.mark()?;
    ui.rect(8., 24., 12., 12., [255; 4])?;
    ui.retain();
    ui.set_width(bar, 96.)?;
    ui.set_color(bar, [255, 193, 109, 255])?;
    ui.rewind(end)?;
    ui.rect(8., 24., 16., 12., [240; 4])?;
    ui.retain();
    Ok(())
}
```

A handle follows its batch when the batch moves. Clearing or truncating through any tracked rectangle or mark invalidates all handles for that batch. Using a stale handle or one from another batch returns `Error::InvalidHandle`. Appending, or shortening above tracked geometry, makes the batch transient until the next `retain()`; that retain uploads only the changed suffix, because the prefix kept its identity and every prefix edit was journaled. Clearing the batch, or shortening through tracked geometry, drops that identity, so the next retain uploads the whole batch. [Timeline](examples/timeline.rs) keeps its title and footer as that prefix and redraws only its status line after an edit. `set_width` takes a finite, non-negative width in batch coordinates. Zero resets the bar to the degenerate rectangle from `track_rect`. A bad width returns `InvalidGeometry` and leaves the bar unchanged.

`set_rect` moves and resizes a tracked rectangle in batch coordinates. It keeps the colors and resets depth to zero, as in a fresh rectangle. `set_color` recolors every vertex of the rectangle. `translate` shifts a rectangle by a delta in batch coordinates and keeps colors and depth. The three calls validate before they write. Bad geometry returns `InvalidGeometry` and leaves every vertex unchanged. An update that sets the values a rectangle already has changes nothing and adds no Vulkan upload range, so a repeated frame costs no copy.

Track a whole run at once with `canvas.track_rects(iter)`. It takes an iterator of rectangle and color pairs and returns a `RectRun`. The run appends every rectangle or none. Bad geometry or a failed allocation partway through rolls back to the vertex length, batch key, tracked boundary and retention from before the call, so handles from earlier tracking stay valid. Keep the run and call `run.get(index)` for the handle at each position. `get` returns `None` past the end of the run. Geometry appended after the run, rectangles included, stays unreachable through it. [Timeline](examples/timeline.rs) uses one run for its visible cells, so it stores one handle instead of one per cell.

Use `batch.edit(start..end)` to edit raw vertices in place. An invalid range returns `None`. Calling `vertices_mut()` marks the entire batch for upload. Both methods preserve retention. Keep tracked rectangles axis-aligned when editing their vertices directly.

## Draw indexed meshes

The opt-in `mesh3d` feature adds `Transform3D` and `Mesh`. No extra crates appear, and the CPU side builds with `--no-default-features`. `Transform3D` is a column-major 4 by 4 matrix. Points transform as `M * p`, and `a * b` applies `b` first. Builders cover translation, scale and axis rotations in radians. `Transform3D::checked` and `validate` reject non-finite entries and non-affine matrices. `look_at(eye, target, up)` builds a view transform and rejects degenerate rigs with `InvalidCamera`.

```sh
forge run --locked --release --features mesh3d --example mesh
```

[Mesh](examples/mesh.rs) draws 48 instances of one octahedron over a floor grid. Space pauses the motion.

`Mesh::new(vertices, indices)` copies packed `Vertex` values and `u32` indexes, three per triangle. It checks the index count, every index and every vertex position once. A bad count, an out-of-range index or a non-finite position returns `InvalidGeometry` and builds nothing. Counts past the renderer draw limits return `CapacityOverflow`. The mesh is immutable after construction, so one mesh serves every instance and every frame. Transforms must be affine. `validate` and `checked` reject a bottom row other than exactly `(0, 0, 0, 1)`, so the CPU expansion and GPU indexed paths cannot disagree through the homogeneous divide.

`Layer::IndexedWorld(&mesh, &instances, None)` draws the mesh in world space under the composition camera. `Some(view)` supplies an explicit view instead, so indexed geometry can share a rig with plain batches in one frame. Draw order follows the instance slice and depth testing matches `Layer::World`. Each swapchain image holds one mesh slot per layer position, keyed by mesh id and vertex and index offsets. A matching slot skips the vertex and index copy. A different mesh, a changed offset, a grown mesh or index buffer, or an empty slot rewrites that layer and records again. Instance matrices are not part of the slot. Vulkan rewrites the streamed matrices every frame for an instanced layer.

The renderer automatically submits a large group in one GPU draw per layer. Vulkan groups 256 or more instances. Smaller groups retain the per-instance path to avoid buffer setup overhead. The threshold is an implementation choice based on the [instances benchmark](bench/instances.md).

The renderer streams a 64-byte matrix per instance. Vulkan reuses a mapped buffer per swapchain image after its fence completes. Streams up to 1 MiB per image prefer host-visible device memory. When only the streamed transforms change, Vulkan can reuse the recorded draw. The instanced shader and buffers are created on first use, which can increase first-frame time and memory.

```sh
forge run --locked --release --features mesh3d --example instances -- --count 1024
```

`Layer::WorldView(&batch, &view)` draws a plain batch with an explicit view transform in place of the composition camera, with the same projection as `World`. Views are borrowed, which keeps layers small. `Camera::view()` returns the transform for the existing `distance` and `pitch_degrees` fields, so existing `Camera` and `Scene` literals keep working. Use `look_at` views there for yaw, roll or target-driven rigs. A non-finite view returns `InvalidCamera` at present time, and a non-finite instance returns `InvalidGeometry`.

Two CPU paths expand the same mesh into a `Batch`. `batch.mesh_instance(mesh, transform)` and `batch.mesh_instances(mesh, instances)` append transformed triangles in index order, then instance order, after checking every transform and reserving space once. A rejected call leaves the batch unchanged. Expansion also feeds `Offscreen`. A nonempty `IndexedWorld` or `WorldView` layer returns `UnsupportedLayer` there, like other world layers.

## Draw text

The opt-in `text` feature adds `BitmapFont` and `Glyph`. Risco ships no font data. You supply a table of glyphs, and each horizontal run of lit cells becomes one `Batch` rectangle, so the renderer draws the same vertices. The text code also builds without the `window` feature. The [text example](examples/text.rs) carries an original 5 by 8 table and draws accented Portuguese lines with it.

```sh
forge run --release --features text --example text
```

Each glyph row holds the low `width` bits of a `u32`, with the highest of those bits as the leftmost cell. Widths run from 1 to 32 and every glyph in a font needs the same number of rows. Keep the table in strictly ascending order by character. `BitmapFont::new` checks the table once, rejects out of order characters and stray bits, and takes an optional fallback character. Lookup then uses binary search. Measuring allocates nothing. Drawing allocates only when the batch has to grow, and the Prism budget test counts zero allocations for steady text drawing.

```rust
#[cfg(feature = "text")]
fn main() -> risco::DrawResult {
    use risco::{BitmapFont, Glyph};

    const GLYPHS: [Glyph<'static>; 3] = [
        Glyph::new('?', 3, &[0b111, 0b001, 0b010]),
        Glyph::new('a', 3, &[0b010, 0b101, 0b111]),
        Glyph::new('n', 3, &[0b110, 0b101, 0b101]),
    ];
    let font = BitmapFont::new(&GLYPHS, Some('?'))?;
    assert_eq!(font.measure("banana", 2.)?.width, 46.);
    let mut batch = risco::Batch::default();
    font.draw(&mut batch, "banana", 8., 8., 2., [220, 238, 255, 255])?;
    Ok(())
}

#[cfg(not(feature = "text"))]
fn main() {}
```

Pass `scale` as the pixel size of one cell. It must be positive and finite. `measure` returns the size in pixels without drawing. `draw` emits one rectangle per horizontal run of lit cells, reserves every rectangle before writing the first one, and rejects an origin whose far edge would overflow to infinity, so a failure leaves the batch vertices unchanged. A character with no glyph uses the fallback glyph at the fallback width. Without a fallback the call returns `Error::InvalidText`.

One Unicode scalar maps to one glyph. There is no shaping, combining or grapheme clustering, so supply a glyph for each composed character your text uses. `'\n'` starts a new line and `'\r\n'` counts as one line ending. Glyphs draw in flat batch coordinates at the given origin. For transformed or clipped bitmap text, use `batch.canvas().clipped(bounds).translated(x, y).text(&font, label, origin, scale, color)?`. The returned size stays in local coordinates.

## Draw scalable vector text

The optional `vector-font` feature uses the system FreeType library on Linux and enables `textures`, which enables `image` and `window`. The `image` feature alone is CPU-only: it owns and edits straight RGBA pixels with no window, GPU or native library, for code that imports bytes, edits a region and hands the pixels to another module. Supply a font path or let [vector-text](examples/vector-text.rs) look for a system font.

```sh
forge run --locked --release --features vector-font --example vector-text /path/to/font.ttf
```

`VectorFont::load(path, pixel_size, charset, fallback)` rasterizes up to 1,024 characters at a size of 1 to 256 pixels. The atlas uses one coverage byte per texel and leaves a one-pixel margin around each glyph. Each side is limited to 4,096 pixels. Read its dimensions and bytes with `font.coverage()`.

Call `renderer.create_font_texture(&font)` once per renderer. The texture samples white RGB with coverage in alpha. Drivers can pad allocations. Backends without single-channel filtering expand to RGBA for upload. A font texture is immutable, so `update_texture` rejects it. Destroy it and upload another atlas to change the size.

`measure` and `draw` use the glyph advances and FreeType pair kerning. The font keeps its native face on the thread that loaded it. Text maps one Unicode scalar to one glyph, without shaping. Missing characters use the configured fallback or return `Error::InvalidFont`. Use `TexturedBatch::canvas` and `TextureCanvas::draw_text` for clipped or transformed text. The [vector text example](examples/vector-text.rs) centers each line inside a panel and clips glyphs to the window. Use `placements` for individual positions and UV coordinates.

## Drive the window yourself

Use `with_window` to control when to process events and present a frame. The window and renderer live inside the callback. The layer count is a const generic. Pick the maximum at compile time and use `Layer::Empty` to leave slots unused. The composition borrows batches, so changing their order needs no vertex copies on the CPU.

```rust,no_run
use risco::{Batch, Camera, Composition, DrawResult, Event, Layer, Rect, with_window};

fn main() -> DrawResult {
    with_window::<4, _>(c"Layers", [420, 240], |window, renderer| {
        let mut panel = Batch::default();
        panel.canvas().rect(Rect::new(20., 20., 96., 48.), [87, 248, 206, 255])?;
        panel.retain();
        let mut hud = Batch::default();
        hud.rect(28., 28., 16., 16., [255; 4])?;
        hud.retain();
        let mut visible = true;
        while let Event::Redraw { space_pressed, .. } = window.wait()? {
            visible ^= space_pressed;
            let icon = if visible { Layer::Flat(&hud) } else { Layer::Empty };
            renderer.present(&Composition {
                clear: [9, 16, 33, 255],
                camera: Camera::default(),
                layers: [Layer::Flat(&panel), Layer::Empty, icon, Layer::Empty],
            })?;
        }
        Ok(())
    })
}
```

Presenting never requires a frame request. Call `window.request_frame()?` immediately before presenting only when another frame should follow at the next refresh, as in continuous animation: the request itself delivers that next `Event::Redraw`. Without a request the window rests after the present until input, a configuration change or an external redraw. For an external event loop, `window.poll()?` returns `Event::Idle` when there is no work, and that `Idle` licenses no present. On Linux this method needs a Wayland client library with `wl_display_dispatch_timeout`. Avoid spinning on idle. Escape closes the window and Space sets `space_pressed`, unless an `input` caller disabled the Escape close with `window.set_close_on_escape(false)`. A failed presentation ends the session. Texture operations also end it on `DeviceLost` or `SurfaceLost`. Later calls return `Presentation` until you reopen the window. `Display` names the cause in one short line per variant.

A manual `with_window` loop can take Escape as ordinary input instead, to cancel a drag or open a pause menu. Call `window.set_close_on_escape(false)` before the first wait. Press, repeat and release then arrive as `InputEvent::Key` with `Key::ESCAPE`, with the same `HeldKey`, focus-loss release and `Reset` behavior as any other key. The policy is per window, applies to presses dispatched after the call, and never cancels a close that was already received. A press dispatched while the window is being created, before the `with_window` body runs, still uses the default. The close button, Alt+F4, `WM_QUIT` and the compositor close still close the window, and Space still sets `space_pressed`. Toggling while Escape is held is safe: repeats and the release never close, only the next fresh press under an enabled policy does. `run` never exposes the window, so its Escape always closes; migrate that loop to `with_window` when Escape should reach the caller.

```rust,no_run
#[cfg(feature = "input")]
fn main() -> risco::DrawResult {
    use risco::{Event, INPUT_QUEUE_CAPACITY, InputEvent, Key, Scene, with_window};
    with_window::<3, _>(c"Pause", [640, 400], |window, renderer| {
        window.set_close_on_escape(false);
        let mut scene = Scene::default();
        let mut events = [InputEvent::Reset; INPUT_QUEUE_CAPACITY];
        let mut paused = false;
        while let Event::Redraw { .. } = window.wait()? {
            let count = window.drain_input(&mut events);
            for &event in &events[..count] {
                if event
                    == (InputEvent::Key {
                        key: Key::ESCAPE,
                        pressed: true,
                    })
                {
                    paused = !paused;
                }
            }
            scene.clear = if paused { [20, 24, 40, 255] } else { [9, 16, 33, 255] };
            renderer.present(&scene.composition())?;
        }
        Ok(())
    })
}
#[cfg(not(feature = "input"))]
fn main() {}
```

Coordinates are buffer pixels with positive Y down, matching flat layers and `Frame::size`. Wayland reports surface-local logical coordinates, and Risco scales them to buffer pixels with the current buffer scale. `Key` holds Linux evdev codes on both platforms. Physical keys from either platform translate to those values. The Wayland seat uses version 1. Risco does not interpret keymaps, modifiers, keyboard repeat settings or axis frames. Input waits for any outstanding frame request.

Scroll values use buffer pixels, positive down and right on both platforms. Wayland multiplies the protocol value by the same buffer factor as positions, so one step is whatever the compositor sends. Windows has no pixel length for a wheel detent, so Risco defines 120 raw units as 15 logical pixels times the buffer scale, and converts smaller raw deltas proportionally. Windows reports wheel up as positive, so the dispatcher negates vertical deltas. Positive horizontal already means right and needs no negation.

The queue holds 64 events and coalesces consecutive motion. Under pressure it drops motion and scroll first. If a key or button transition cannot fit, the queue resets. Holding more than 32 keys or 32 buttons also generates `InputEvent::Reset`. Cancel active drags and clear held input on reset. `window.dropped_input()` counts drops and resets. Focus loss normally emits releases before the leave event. Keys already down when focus arrives generate `InputEvent::HeldKey` state events before `KeyboardEnter`, not fresh presses, so they do not trigger press actions.

### Wait with a deadline

Work that becomes due on a schedule, such as a blinking cursor every 500 ms or a clock every minute, does not need a timer thread or the `wake` feature. `window.wait_until(deadline)?` waits like `wait()` but returns `Event::Idle` when the deadline passes with nothing eligible pending. Keep the schedule in absolute time so a late return does not drift the phase:

```rust,no_run
use risco::{DrawResult, Event, Rect, Scene, with_window};
use std::time::{Duration, Instant};

fn main() -> DrawResult {
    with_window(c"Cursor", [420, 240], |window, renderer| {
        let mut scene = Scene::default();
        let mut cursor_on = true;
        let mut next_blink = Instant::now() + Duration::from_millis(500);
        loop {
            match window.wait_until(next_blink)? {
                Event::Close => break,
                Event::Redraw { size, .. } => {
                    if size[0] <= 0 || size[1] <= 0 {
                        continue;
                    }
                    // A redraw always presents: resize, restore and
                    // scale changes need a frame even when the cursor
                    // state did not change.
                }
                Event::Idle => {
                    // The blink is due. Expiry licenses presenting
                    // it, unless the window has no drawable size:
                    // while minimized, keep the state pending and
                    // let the restore redraw present it. The
                    // schedule still advances, so the phase holds.
                    cursor_on = !cursor_on;
                    next_blink += Duration::from_millis(500);
                    let size = window.size();
                    if size[0] <= 0 || size[1] <= 0 {
                        continue;
                    }
                }
            }
            scene.reset();
            scene.clear = [9, 16, 33, 255];
            let color = if cursor_on { [240, 240, 240, 255] } else { [40, 40, 60, 255] };
            scene.overlay.canvas().rect(Rect::new(20., 20., 8., 40.), color)?;
            // No request_frame here. A request asks for one more
            // redraw at the next refresh, so requesting after
            // every present would wake this loop at refresh rate
            // and it would never rest. Presenting without one
            // lets the next wait_until block until the blink or
            // an eligible event.
            renderer.present(&scene.composition())?;
        }
        Ok(())
    })
}
```

An eligible event that arrives before the deadline returns at once, and close takes precedence over a pending redraw. A deadline that has already passed performs at most one non-blocking dispatch, like `poll()`. Interruptions and irrelevant messages recompute the remainder from the same `Instant`, so they never extend the wait, and a deadline years away still wakes immediately for events instead of becoming an infinite wait. Expiry never fabricates a redraw, but it licenses presenting one frame for the due work, without a frame request, when no request is outstanding and the size is nonzero. That is the whole presenting contract: a redraw presents one frame, a `wait_until` expiry presents the due work, a `poll` idle presents nothing, and `request_frame()` is only the way to ask for one more redraw after the frame being presented. A loop that mixes animation with a schedule and lets a deadline expire while a request is outstanding keeps the due work pending instead of presenting, blocks again on the next future deadline rather than the past one, and lets the callback redraw present it.

The return can land slightly after the deadline. Native waits take whole milliseconds, rounded up, and the operating system may add its own timer granularity; on Windows the default resolution can add roughly 15 ms and Risco does not change the process-wide resolution. Frame pacing still applies while a request is outstanding, but the deadline still bounds the call. On Windows the timed wait never blocks in the compositor flush, which has no timeout; it waits until the earlier of the deadline and the nominal frame deadline. Keep using `wait()` with `request_frame()` before each present for continuous animation that wants exact compositor pacing, and stop requesting when the animation stops so the window can rest.

Flat layers use pixel coordinates with positive Y down. World layers share a depth buffer and use the composition camera by default, with positive Y up and a view toward negative Z. `Camera::new(distance, pitch_degrees)` takes world units and degrees. It rejects a zero or negative distance and any non-finite value with `InvalidCamera`. Presentation validates the composition camera only when a nonempty layer uses it, meaning a `World` or `TexturedWorld` layer or an indexed layer with instances and indices and no explicit view. Explicit views get separate validation on layers that would draw. Flat-only frames do not consult the camera. `RotationY::radians` takes radians. `RotationY::degrees` takes degrees. Use `scene.composition()` for the default order of background, world and overlay.

### Redraw from another thread

Enable `wake` to let a worker wake an idle `with_window` loop. It enables `window` and works with or without `input`. The first `window.redraw_handle()?` creates one shared signal for that window. You can clone the handle and send it to other threads. Keep the window and renderer on the original thread.

Publish the data first, then call `request_redraw()`. This example sends one finished batch. For a stream of button presses and releases, drain the application's queue on each redraw. Several requests can share one `Event::Redraw` with each other or with native input.

```rust,no_run
#[cfg(feature = "wake")]
fn main() -> risco::DrawResult {
    use risco::{Batch, Event, Scene, with_window};
    with_window(c"Worker", [420, 240], |window, renderer| {
        let redraw = window.redraw_handle()?;
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        std::thread::spawn(move || {
            let mut batch = Batch::default();
            let result = batch.rect(24., 24., 96., 48., [87, 248, 206, 255]).map(|()| batch);
            if tx.send(result).is_ok() {
                let _ = redraw.request_redraw();
            }
        });
        let mut scene = Scene::default();
        while let Event::Redraw { .. } = window.wait()? {
            if let Ok(result) = rx.try_recv() {
                scene.overlay = result?;
            }
            renderer.present(&scene.composition())?;
        }
        Ok(())
    })
}
#[cfg(not(feature = "wake"))]
fn main() {}
```

`wait()` and `poll()` deliver the same redraw event. If a frame request is already outstanding, the redraw waits for it too. A hidden surface may have to become visible again before that callback arrives. Request a frame before presenting only for continuous animation; an idle present requests nothing and rests. After `Event::Close` or the end of the window session, outstanding handles return `Error::Disconnected`. A failed signal creation or send returns `Error::Wake`.

## Window size and scale

Drawing coordinates are buffer pixels. `Frame::size`, `Window::size` and the `size` in `Event::Redraw` all report the buffer size in pixels, and the renderer presents at that size. `Frame::logical_size` and `Window::logical_size` report the surface size in logical coordinates. `Frame::buffer_scale` and `Window::buffer_scale` report buffer pixels per logical unit. At scale 1 the logical and pixel sizes are equal.

The initial size passed to `run` or `with_window` uses logical units. On Windows the window thread requests per-monitor DPI awareness while the window is open. A DPI change resizes the client area and schedules a redraw. With fractional scaling and the viewporter protocol, Risco rounds the buffer dimensions and maps them to the logical window. Otherwise it uses the preferred integer scale on compositor version 6. On versions 3 to 5, Risco tracks up to eight outputs and follows the last output the surface entered. The first frame can appear at 1× before the enter event. Versions 1 and 2 stay at 1×.

Moving the window to a display with a different preferred scale marks the window dirty. The next redraw reports the new pixel size, and the next present uses it. The logical size does not change in that redraw. Callbacks still pace animation, so a scale change does not spin the loop.

```rust,no_run
use risco::{Control, DrawResult, run};

fn main() -> DrawResult {
    run(c"HiDPI", [420, 240], |frame, scene| {
        let [w, h] = frame.size;
        let [lw, lh] = frame.logical_size;
        let _ = (w, h, lw, lh, frame.buffer_scale);
        Ok(Control::Wait)
    })
}
```

Layouts that read `frame.size` on each redraw keep working at every scale, because drawing coordinates follow the buffer size. Callers that placed content at fixed logical positions multiply those positions by `frame.buffer_scale` to draw at the same place.

## Pointer and keyboard input

Enable `input` for pointer motion, buttons, scrolling, physical keys and focus events. [Editor](examples/editor.rs) reads `frame.events` on each redraw. The manual loop calls `window.drain_input(&mut events)` until the queue is empty. You can drain remaining events after `Close`. Escape closes the window and Space sets `space_pressed`, unless an `input` caller disabled the Escape close with `window.set_close_on_escape(false)`.

Coordinates are buffer pixels with positive Y down, matching flat layers and `Frame::size`. Wayland reports surface-local logical coordinates, and Risco scales them to buffer pixels with the current buffer scale. `Key` holds Linux evdev codes on both platforms. Physical keys from either platform translate to those values. The Wayland seat uses version 1. Risco does not interpret keymaps, modifiers, keyboard repeat settings or axis frames. Input waits for any outstanding frame request.

Scroll values use buffer pixels, positive down and right on both platforms. Wayland multiplies the protocol value by the same buffer factor as positions, so one step is whatever the compositor sends. Windows has no pixel length for a wheel detent, so Risco defines 120 raw units as 15 logical pixels times the buffer scale, and converts smaller raw deltas proportionally. Windows reports wheel up as positive, so the dispatcher negates vertical deltas. Positive horizontal already means right and needs no negation.

The queue holds 64 events and coalesces consecutive motion. Under pressure it drops motion and scroll first. If a key or button transition cannot fit, the queue resets. Holding more than 32 keys or 32 buttons also generates `InputEvent::Reset`. Cancel active drags and clear held input on reset. `window.dropped_input()` counts drops and resets. Focus loss normally emits releases before the leave event. Keys already down when focus arrives generate `InputEvent::HeldKey` state events before `KeyboardEnter`, not fresh presses, so they do not trigger press actions.

## Draw textures

The [textures example](examples/textures.rs) uploads an RGBA image, draws it under a flat overlay and changes its colors on Space.

```sh
forge run --locked --release --features textures --example textures
```

`Image::new(width, height, pixels)` copies packed straight RGBA bytes with the top row first, and `Image::from_vec` adopts a `Vec<u8>` without copying when its capacity equals its length; excess capacity is released on adoption and that shrink may reallocate and copy once, so reserve exactly for the no-copy path. Straight bytes are not premultiplied like the `Offscreen` storage; convert with `Offscreen::write_straight` first. The dimensions must be nonzero and the bytes must contain exactly four bytes per pixel. This ownership and the rectangle edits below need only the `image` feature and run on the CPU. For a GPU texture, enable `textures`, use `with_window` and call `renderer.create_texture(&image)` once. The renderer checks the device size limit.

Add the handle to a `TexturedBatch` with `draw_image` or `draw_image_region`. Each vertex stores a position, tint and UV in 24 bytes. Consecutive draws using the same texture share one draw call. Sampling is linear with clamped edges. UV coordinates run from (0, 0) at the top left to (1, 1) at the bottom right. Use `Layer::TexturedFlat` for blended images or `Layer::TexturedWorld` for depth testing.

After editing `image.pixels_mut()`, call `renderer.update_texture(texture, &image)`. Unchanged images skip the upload. A different image returns `Error::InvalidImage`. Vulkan waits for the upload fence on update and waits for device idle on explicit destruction. `renderer.destroy_texture(texture)` invalidates the handle. A stale handle or one belonging to another renderer returns `Error::InvalidTexture`.

Use `batch.canvas()` on a `TexturedBatch` to position or crop images. The clip is fixed in destination pixels. The transform applies to the image and interpolation preserves its UV mapping at the cut edges.

```rust
#[cfg(feature = "textures")]
fn crop(batch: &mut risco::TexturedBatch, image: risco::Texture) -> risco::DrawResult {
    use risco::Rect;
    batch.canvas()
        .clipped(Rect::new(0., 0., 64., 64.))
        .translated(-32., 0.)
        .draw_image(image, Rect::new(0., 0., 128., 64.), [255; 4])
}
```

For a smaller upload, or for a CPU-only region edit, edit one rectangle. `image.write_rect(ImageRect::new(x, y, width, height), pixels)` copies tight RGBA rows into the image and `image.edit_rect(rect, |row| ...)` runs the closure once per row with that row's slice. Both methods validate the rectangle and the byte count before changing any pixel, and both return `Error::InvalidImage` on bad input. The image keeps the last two edited rectangles. `update_texture` then uploads the smallest rectangle covering every edit since that texture's last upload, which is a different rectangle for each texture of the same image. A texture that missed more edits than the history holds takes a full upload. Editing through `pixels_mut()` counts as the whole image.
Vulkan retains up to 4 MiB of staging storage for updates. Creating a static texture leaves this buffer unchanged.

## Compare CPU rotation

```sh
forge run --locked --release --no-default-features --example compare
```

This Linux x86-64 benchmark needs Clang and taskset. Linux perf supplies task time, user instructions and cycles when the counters are available. The driver builds [the Rust worker](bench/rotate.rs) with Forge and [the standalone LLVM IR worker](bench/rotate.ll) with Clang. Neither worker opens a window.

Each worker rotates 131,072 vertices 1,024 times. Both read a little-endian header containing a u32 pass count and two f32 coefficients, sine then cosine. Each vertex occupies 16 bytes with three f32 coordinates and four color bytes. The output contains only the transformed vertices.

The driver checks every output byte before reporting timing. It alternates the order on one CPU and reports five-run medians after warmup. Wall time includes process startup and file I/O. Counters come from separate runs. Memory is a snapshot of each worker reading from the same input, sampled as output begins. Files are kept in the printed comparison directory. Worker sizes include their runtimes.

## Measure Vulkan initialization

```sh
forge run --locked --release --no-default-features --features vulkan-probe --example vulkan
```

This optional executable needs the system Vulkan loader. It samples memory before creating an instance, after enumerating physical devices and after opening one graphics queue on the first device. It creates no swapchain and draws no frames. Use Prism to measure the complete renderer.

## Test

[CI](.github/workflows/ci.yml) reads the minimum Rust version from `Cargo.toml` and checks Ubuntu 26.04 and Windows. The graphics tests link `wl_display_dispatch_timeout`, which Ubuntu 26.04 provides through Wayland 1.24. Install `libwayland-dev` and `libvulkan-dev` for the graphics builds. The `vector-font` feature also needs `libfreetype-dev`. CPU-only builds need none of them. CI installs `fonts-dejavu-core`. Local tests that load fonts skip when no supported system font is present. Run the package check from a clean checkout.

Run `./tools/shaders.sh --check` with `glslc` and `spirv-tools`. It diffs the sources and checked-in artifacts against `shaders.manifest`, so a swapped or stale binary fails. It validates a fresh compilation without comparing bytes, since glslc versions differ. This leaves the working tree unchanged.

Run the same checks locally with Forge, Bash and jq.

```sh
./tools/ci.sh
```

The script reads the Cargo feature graph. Linux checks the bare library, CPU features and the default window build, builds the older `vulkan` and `wayland` aliases without default features, and checks all features. Windows runs the CPU-safe tests without the Vulkan loader and FreeType DLLs, then the ignored Win32 window tests through `tools/windows-window-tests.sh`: those drive a real window station (creation, message pump, paced and timed waits, minimize/restore, DPI, capture, system keys, Escape/close) and never call Vulkan, so the script supplies a generated stub `vulkan-1.dll` whose exports abort, only so the test process can start on a runner without a driver. That proves the Win32 window and event code on Windows; it proves nothing about Vulkan presentation, swapchain or readback on Windows, which no CI job exercises and which needs a machine with a real loader and driver. Windows then builds all targets with every feature, linking the import stubs without loading them, so all-features Windows coverage is compile-and-link only. Cargo discovers examples through `--all-targets`. Declare their `required-features` in `Cargo.toml`. If a new feature needs a separate native runtime, update the exclusions in the script.

The window builds use this guide for doctests. Window examples compile with `no_run`. Run the GPU and instruction checks below separately on a machine with the required hardware.

### Drawing budgets

Normal tests run the [Prism workload](bench/budgets.rs) without a display. The first 800 by 520 frame has a budget of three Rust allocations and 64,800 requested bytes. Drawing into a reserved batch, rotating vertices, animating and changing the pause label must allocate nothing on the drawing thread. Compile-time assertions bound the sizes of `Vertex`, `Batch` and `Scene`.

On Linux x86-64 with AVX, use Valgrind Callgrind to check instruction counts. These commands keep symbols only for the test build.

```sh
forge test --locked --release --example prism --config profile.release.strip=false -- --ignored --nocapture
```

The limits cover 32,000 rectangles, 64 rotations of 3,000 vertices, 256 animated frames and 64 pause changes. They were measured with Forge 0.2.1 and Valgrind 3.26. Compiler changes can affect these counts. Compare both revisions with the same tools before changing a limit.

See the [Vulkan scale benchmark](bench/scale.md) for a deterministic comparison of sparse and dense edits across up to 8,192 batches.

### Miri checks

Miri covers the CPU-only paths. It needs a nightly toolchain with the `miri` component installed through rustup. The normal test suite keeps the same deterministic property tests for the batch, canvas, clipping, offscreen and text arithmetic, so the native commands above cover them without Miri.

```sh
cargo +nightly miri test --locked --no-default-features --lib
cargo +nightly miri test --locked --no-default-features --features text --lib
```

One coverage test samples 40 by 40 pixel centers for every case, which dominates an interpreted run. Under `cfg(miri)` it runs 2 cases instead of the full 400 cases the native suite runs.

The graphics paths call native libraries and stay outside Miri. Run those through the native and GPU checks instead. The native suite compares the scalar and SIMD rotation paths bit for bit on finite and infinite results. It only requires both sides to produce a NaN where the result is NaN, because packed and scalar operations may choose different NaN payloads.

### GPU checks

Run the GPU tests in a Wayland session on Linux. This suite is Linux-only in practice: it is not run by CI on either platform, and there is no Windows equivalent in CI beyond the window-only tests above. They cover the callback loop and a five-layer composition. The 48-frame test reads pixels after presentation work. It checks depth, blending, clipping, resize, layer order and draw counts. Vulkan requires transfer-source support. Each reused image in the retained fixture needs one 96-byte update, no new vertex buffer and no command recording. A separate grid test changes the same three cells among 16,384 rectangles in one, two and 64 retained layers. It verifies the rendered colors and checks that Vulkan copies only 288 vertex bytes per reused image when the edits span multiple batches. The checks count application work. The extended checks cover partial texture updates, indexed meshes, camera changes and nested Vulkan devices. The glyph readback test requires a system font such as DejaVu Sans.

```sh
forge test --locked --release --lib -- --ignored --test-threads=1
forge test --locked --release --lib --all-features platform::checks -- --ignored --test-threads=1
```

`./tools/graphics.sh` runs the same ignored suite under an isolated headless compositor, one label at a time. It is separate from CI, defaults to headless `gamescope` (`RISCO_GRAPHICS_DISPLAY` overrides it) and allows `RISCO_GRAPHICS_TIMEOUT` seconds per label (default 120). Logs land in `target/graphics/`. Validation layers reach only the test child when the caller sets them, such as `VK_INSTANCE_LAYERS`.

```sh
./tools/graphics.sh
./tools/graphics.sh basic
RISCO_GRAPHICS_TIMEOUT=300 ./tools/graphics.sh extended
```

For per-phase Vulkan timing, use the opt-in profile in [bench/frame-profile.md](bench/frame-profile.md). It runs only with `RISCO_FRAME_PROFILE=1` and splits acquire, fence, prepare, record, submit and present for one retained grid workload.

If the NVIDIA loader reports `cannot allocate memory in static TLS block` after repeated device creation, run the same Vulkan cases in two fresh processes. These filters split the suite without changing the driver configuration.

```sh
forge test --locked --release --lib --all-features platform::checks -- --ignored --test-threads=1 --skip platform::checks::textures::
forge test --locked --release --lib --all-features platform::checks::textures:: -- --ignored --test-threads=1
```

### Vulkan timing and memory

This test draws 16,384 rectangles. It records timestamps around the render pass before readback, waits for each image fence and reports the median of 11 samples after five warmups. Queues without usable timestamps still report memory.

The allocator total counts cumulative requests per heap, including test readback buffers and excluding driver-owned swapchain images. The optional `VK_EXT_memory_budget` figures estimate current usage and budget. A discrete GPU can also expose host-visible device memory.

```sh
forge test --locked --release --lib vulkan_gpu_timing_and_memory_evidence -- --ignored --nocapture --test-threads=1
```

## License

Risco is available under the [MIT License](./LICENSE).
