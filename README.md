# Risco

![Budgets](https://img.shields.io/endpoint?url=https%3A%2F%2Fraw.githubusercontent.com%2Fjlucaso1%2Frisco%2Fmain%2Fbench%2Fbudget-badge.json)

Risco is a small Rust drawing library for games and applications on Linux, Windows and macOS. A scene is an ordered list of layers. Each nonempty plain layer submits one triangle batch, and each run of matching texture handles submits one draw. The renderer reuses vertex storage across frames.

Risco has no third-party Rust dependencies. It uses the native window system and the system Vulkan loader, `libvulkan` on Linux and `vulkan-1.dll` on Windows. On Linux and Windows the default `window` feature selects Vulkan.


## macOS 12 and later

Open AppKit windows from the process main thread. A window reports logical dimensions in points. Its frame size and pointer events use backing pixels. For a flat CPU canvas, use the default features. Add `soft` for world layers and CPU textures. Enable `metal` for a native CAMetalLayer and Metal pipelines. A host that supplies Vulkan itself can still opt into `vulkan-host`.

```sh
cargo run --release --example panel --features input
cargo run --release --example prism --features soft,input
cargo run --release --example prism --features metal,input
tools/macos-bundle.sh target/release/examples/prism Prism.app org.example.prism 1.0.0
```

The bundle tool accepts an optional final icon path ending in `.icns`. It creates a new bundle and checks an ad-hoc signature for local use. For public distribution, sign with a Developer ID Application certificate and the hardened runtime, submit the signed archive with `xcrun notarytool submit --wait`, then staple the ticket with `xcrun stapler staple`. This requires Apple Developer Program membership.

## Features

Start with a preset. Name individual features only to pay for less.

| Preset | Use | Expands to |
|---|---|---|
| `app` | Windowed game or app | `window`, `input`, `textures`, `drawing` |
| `cpu` | Headless CPU renderer | `std`, `soft`, `drawing` |
| `drawing` | Portable drawing core, no window or `std` | `vector`, `paint`, `mesh3d`, `image`, `text` |

The default is `std` plus `window`: a window and the Vulkan renderer, no input. Core features are `std`, `window`, `input`, `textures`, `image`, `text`, `vector`, `paint` (gradients included), `mesh3d`, `soft` and `soft-present`. Advanced opt-ins are `vector-font` (native FreeType), `text-layout`, `font-provider`, `font-atlas`, `soft-executor`, `vulkan-damage`, `wake`, `embed`, `blend`, `blend-gpu`, `mask`, `color-space`, `tiles`, `pixel`, `clipboard`, `external-image` and `image-decode`. `textures`, `font-atlas` and `vector-font` no longer force `window`: a headless CPU build names `--no-default-features --features soft,textures` and compiles no window or Vulkan code, and `image` alone is plain CPU pixel ownership. Callers compile only what they name.

Windowed builds migrated from a release with the OpenGL backend now need the system Vulkan loader. The `Error` variants `EglUnavailable`, `UnsupportedProfile`, `ContextCreation` and `DrawFailed` were removed, and `tools/compact.sh` takes no backend argument.

## Vulkan in an external host

With `default-features = false` and `features = ["vulkan-host"]`, the host supplies a live Vulkan instance,
surface and function resolver. `VulkanTarget::new` takes those handles and
the calling convention. Use `CallingConvention::Win64` for Windows x64
exports and `CallingConvention::C` for C ABI entry points. The host must
provide callable pointers, including any host libc TLS adapters.

Use `VulkanRenderer::open_flat` for compositions containing only empty,
flat or textured flat layers. It omits the depth allocation and world
pipelines, including after a resize. A world or backdrop layer returns
`InvalidGeometry` before acquiring an image and leaves the renderer usable.
Use `VulkanRenderer::open` when a scene can switch to depth-tested layers.

Open a `VulkanRenderer` with a mutable borrow of the target. Pass the
current drawable size and a `Composition` to each `present`. For a single
pixel-space batch, use `Composition::flat(&batch, clear)`. It borrows the
batch without copying its vertices. The renderer
owns its device, swapchain and drawing resources. Drop it before the target,
then destroy the surface and instance. The host handles input, resize
events and pacing. This route supports batches and optional texture uploads with the same
Vulkan pipelines as native builds. Enable `window` as well to retain the native window API and its loader imports.

## Windows x64

Build with the Rust MSVC or GNU toolchain and install a Vulkan driver. The renderer links `vulkan-1.dll` as an import, so a windowed binary does not start without the loader. Risco uses the Windows 10 per-monitor DPI APIs. CPU-only builds and tests need neither the loader nor FreeType.

```sh
cargo run --locked --release --example prism
cargo run --locked --release --features app --example sunward
```

Only `vector-font` needs a FreeType DLL on Windows. Put the matching x64 `freetype.dll` beside the executable and pass the font path as the first argument. The Vulkan probe reports working set and private commit on Windows. The rotation comparison is Linux-only.

The windowed examples are Windows GUI executables. Their crate roots carry `#![cfg_attr(windows, windows_subsystem = "windows")]`, so a double-click opens no terminal window next to the game window. The library itself sets nothing. A binary that embeds Risco makes the same choice in its own crate root, and removing the line brings the console window back.

There is a cost when the process starts without a terminal. `println!`, `eprintln!`, panic messages and the error text of a failing `main` then have no destination. A GUI process does not attach to a parent terminal by itself, and typing its name into a terminal does not give it valid standard handles unless the parent supplies them. Redirect both streams to a file when you need the output. `sunward.exe >sunward.log 2>&1` sends stdout and stderr to that file, panic messages included. A program that must report failures on a double-click launch needs its own reporting, such as a log file or a dialog, in its own code. The replay and benchmark binaries keep the console subsystem, because their stdout rows are the output.

## Run the examples

Use Cargo with the pinned `nightly-2026-11-13` toolchain from [rust-toolchain.toml](rust-toolchain.toml) and the development libraries listed above.

```sh
cargo run --release --example panel
cargo run --release --example prism
cargo run --release --features input --example editor
cargo run --release --features input,text --example timeline
```

[Panel](examples/panel.rs) draws a switch and waits for input. [Prism](examples/prism.rs) combines a rotating mesh with a 2D background and controls. Space toggles the switch or pauses the animation, and Escape exits. [Editor](examples/editor.rs) keeps shapes in a retained batch. Drag to move, click empty space to deselect, right-click or press R to cycle color, scroll or use arrow keys to resize and move, Tab cycles selection, Enter duplicates, and Delete removes.

[Timeline](examples/timeline.rs) shows a scrollable grid of 8,192 cells in four retained batches for panels, visible cells, selection and text. Click or drag to select a cell and use the wheel to scroll. Arrow keys, Tab, Home and End bring the selection into view. Space and Enter cycle values, and keys 1 to 4 set a value directly.

[Window](examples/window.rs) is a borderless window with a custom title bar. Drag the bar to move, drag an edge to resize, right-click the bar for the compositor menu, and use its buttons to minimize, maximize or close. F9 toggles server decorations, F11 toggles fullscreen and Escape exits.

[Vkcube](examples/vkcube.rs) redraws the Khronos vkcube demo (the `vkcube` shipped by Linux distributions next to Mesa and the Vulkan loader) through Risco. It uses the same cube geometry, UVs and LunarG texture, the same eye at (0, 3, 5) looking at the origin, the same 0.2 grey clear color and the same spin. The cube turns by its spin angle on every presented frame (4 degrees at startup). Releasing Left or Right adjusts that angle by 0.2 degrees, releasing Space pauses, releasing Escape quits, and a left button press starts a window drag, all as in vkcube. `--width`, `--height` and `--c` mirror the vkcube options. `--unlocked` opens the window with `Pacing::Unlocked`, so the cube keeps presenting ahead of the refresh rate instead of resting on the compositor frame callback. Without it the pacing is the compositor's, as before. The cube geometry is built once and the eye orbits it through `Layer::TexturedWorldView`, so each frame rewrites only the per-face tints. Two parts differ because the public API stops there. Risco projects with focal 2 where vkcube uses 45 degrees (focal 2.414), so the cube is scaled by 1.2071 to keep its angular size at the same eye distance, which changes perspective relief slightly. Risco samples UNORM textures with no sRGB decode or encode stage, so the per-face tint carries vkcube's linear-to-sRGB encode of the light, which factors over the texel product and lands within a few bytes of the vkcube shader. Filtering also happens in gamma space here and in linear space there.

```sh
cargo run --locked --release --features app --example vkcube
cargo run --locked --release --features app --example vkcube -- --width 800 --height 600 --c 600
```

## Play Sunward

[Sunward](examples/sunward/main.rs) is a third-person game. Collect six turquoise shards, avoid the red sentries and return to the gold gate. You have three hearts. The radar rotates with the camera. The white marker points along the character's heading.

```sh
cargo run --locked --release --features app --example sunward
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

The [simulation](examples/sunward/sim.rs) runs at 120 ticks per second and owns collision, pursuit, health and pickups. The [environment](examples/sunward/art.rs) uses indexed terrain and repeated mesh instances. The [HUD](examples/sunward/ui.rs) retains panels and labels apart from moving markers. The game uses only public drawing and input APIs.

Run the separate replay example to run a deterministic route and exit:

```sh
cargo run --locked --release --features app --example sunward-replay
```

Replay runs a deterministic route over two ticks per redraw and exits nonzero if the route does not complete. It prints a legacy per-frame summary (`build_us` for simulation and geometry together, `present_us` for presentation), then cold, warmup and measured distributions under a `sunward-replay-v1` row. Window waits and asset construction stay outside both timers. Use GPU timestamps to measure GPU execution.

## Vulkan

The renderer picks the first device in loader order with a graphics queue that can present, a UNORM surface format, D16 depth and coherent host-visible memory. It prefers mailbox presentation with one image above the minimum when available and falls back to FIFO. Each swapchain image carries its own command buffer, fence and semaphores, so frames overlap up to the image count. Animation pacing under the default `Pacing::Compositor` comes from the compositor frame callback: a frame request completes on its callback, so a continuous loop presents one frame per refresh period while the async present queue still overlaps submission with execution, and a callback the compositor drops fails open after a grace period. A window opened with `Pacing::Unlocked` in its `WindowOptions` drops the callback itself instead, completes each request on the next presented frame, and prefers mailbox with immediate presentation as the fallback when mailbox is unavailable, so the loop runs ahead of refresh at swapchain pace. Immediate presentation can tear, frames the compositor does not show are discarded, and CPU and GPU cost rise with the extra presents.

Each swapchain image owns a mapped vertex buffer and uploads a retained batch in full the first time it uses it. After that, each image tracks the revision it received, skips unchanged batches and copies only the edited ranges its journal still covers. An image that missed more history gets a full upload.

A world draw with alpha 255 at every vertex uses a blend-disabled pipeline with the same depth test and write. The pixels match source-over at alpha one without the framebuffer read-modify-write. A translucent world batch or mesh keeps blending as a whole. Flat, backdrop and textured layers always blend, because texel alpha is known only when the draw runs. These pipelines build on first use.

`Layer::Backdrop(&batch)` draws a pixel-space batch like `Layer::Flat` but depth-tests at the far plane and writes no depth. Vertex Z is ignored. Placed after opaque world layers, it fills only the pixels they left uncovered. Place it before translucent world layers that should blend over it, because those layers write depth and would occlude a backdrop drawn after them. World geometry exactly at the far plane does not occlude a backdrop. On `Offscreen`, which has no depth, a backdrop draws in array order like `Flat`. Sunward draws its sky this way.

Recording is per swapchain image and is reused only while the draw key stays compatible in layers, bindings, clear color and camera. A nonempty `WorldView` or `TexturedWorldView` layer and indexed layers below the instancing threshold record again each frame because their matrices are pushed as constants. Resizing rebuilds the swapchain. Readback buffers exist only in test builds.

The checked-in SPIR-V files let ordinary builds run without a shader compiler. After editing the GLSL sources in `src/platform/vulkan`, run `./tools/shaders.sh` with `glslc` and `spirv-val` installed. This updates `shaders.manifest` too.

## Compact example builds

On Linux x86-64 with glibc, [compact.sh](tools/compact.sh) splits debug information into separate files. It needs the pinned nightly toolchain with `rust-src`, plus `jq`, `llvm-objcopy` and the [native development libraries](#test). The first build recompiles the standard library. The script builds every executable example to `target/compact/`.

```sh
./tools/compact.sh
./target/compact/prism
```

Ship the executable with its matching `.debug` file from the same build. Open the executable and a core dump in GDB for source locations.

## Driver selection on hybrid Linux systems

To compare drivers on hybrid Linux systems, limit enumeration to one driver for a run and check that both programs report the same physical GPU. Omit the override for normal selection, because Risco leaves vendor choice to the system. Measure CPU time alongside memory.

```sh
env VK_DRIVER_FILES=/usr/share/vulkan/icd.d/intel_icd.json cargo run --locked --release --example prism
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

The callback returns `DrawResult<Control>`. `Control::Animate` asks for another frame, `Control::Wait` redraws on input or configuration changes, `Control::Skip` keeps the last presented frame and presents nothing for wakeups that changed nothing, and `Control::Exit` exits without presenting. Use `?` on drawing and reservation calls. A failed allocation preserves the batch, and a callback error ends the loop before submission. Match `risco::Error` variants such as `OutOfMemory`, `CapacityOverflow`, `InvalidGeometry`, `InvalidCamera` and `DeviceLost` to handle failures.

`scene.canvas()` borrows the overlay. Use `batch.canvas()` for other pixel-space layers. Coordinates are pixels with positive Y down. A translated or transformed canvas borrows its parent and applies a local transform. Dropping the borrow restores the parent coordinates. [Panel](examples/panel.rs) hit-tests through the cached inverse transform.

`Rect::contains(point)` hit-tests the half-open rectangle `[origin, origin + size)`. Origin edges are inside and far edges are outside. Zero or negative extents and NaN values contain nothing.

`Transform2D` builds from `translation`, `scale` and `rotation`. Rotation takes radians and turns X toward Y. Transforms compose with `*` like `Transform3D`, so `parent * local` applies `local` first, and map points with `apply`. `inverse()` returns the undoing transform or `None` for a singular or non-finite one. Cache it and map pointer positions into local coordinates for hit testing, as [Panel](examples/panel.rs) does.

Canvas drawing checks points and rectangle sizes in every build. A non-finite point, a negative size or an overflowing edge returns `InvalidGeometry` and appends nothing. Zero width or height stays valid. Raw `Batch` appends store values as given in debug and release builds, so validate before appending on those paths when you need checks.

A batch stores packed triangles with per-vertex RGBA bytes. Reserve ahead with `batch.reserve_triangles(count)?` when the count is known, or append a prepared array once with `batch.triangles(&faces)?`. The batch owns its copy. Vertex counts must fit in `u32`.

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

Coverage follows pixel centers and the top-left rule. Non-finite triangles and triangles that miss every pixel center or lie beyond Z range [-1, 1] draw nothing. See the [offscreen benchmark](bench/offscreen.md).

`fill_rgb_rect` draws an opaque integer rectangle without batch construction or rasterization. Negative origins clip against the target. Zero-area and fully outside rectangles change nothing, and extreme values saturate instead of overflowing. Covered pixels become `[red, green, blue, 255]` and replace the destination. Translucent, fractional or transformed rectangles still use `draw_batch`.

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

The Vulkan renderer and `Offscreen` blend straight RGBA input with Porter-Duff source-over. Stored color is `src_rgb * src_alpha + dst_premult * (1 - src_alpha)`, and stored alpha is `src_alpha + dst_alpha * (1 - src_alpha)`. A fully transparent pixel reads back as `[0, 0, 0, 0]`. Low alpha can lose rounding. Convert with `Offscreen::write_straight` before passing pixels to `Image::new`.

`PixelFormat` names the byte layout and alpha form of CPU storage. The default is premultiplied RGBA8, which is what `Offscreen::new` and `SurfaceMut::new` store. `Offscreen::new_with_format` and `SurfaceMut::new_with_format` also accept premultiplied BGRA8 and straight-alpha RGBA8 or BGRA8. Drawing converts at the store, so a caller with a Windows DIB copy or a Wayland shared-memory image draws into it directly instead of converting a copy first. The destination bytes are read in the named format, so no zeroing pass is needed. A transparent source leaves straight storage byte for byte, and an opaque source lands exactly. All four formats carry sRGB-encoded bytes and blend in that encoded space. That matches the `SRGB_NONLINEAR` Vulkan swapchain and the UNORM textures, which have no decode stage. Blending in linear light would change every translucent result. A half blend of black and white encodes to 128 in gamma space and to about 188 in linear light, so the existing hashes would all move, and each fragment would pay a decode and an encode. A caller that needs linear blending on these byte formats has to decode the source and the destination to linear light, blend there, and encode the result back to sRGB bytes itself. Converting the input colors alone does not produce a correctly encoded result, because the stored bytes would still hold linear values in an sRGB format. The byte formats provide no stage for that conversion; the opt-in `pixel` feature below adds a linear-light CPU surface instead. The opt-in `color-space` feature below only tags which space a color is expressed in and leaves every conversion to the consumer.

```rust
use risco::{DrawResult, Offscreen, PixelFormat};

fn main() -> DrawResult {
    // A BGRA8 target for a native presentation buffer. The
    // stored bytes run blue, green, red, alpha, premultiplied.
    let mut target = Offscreen::new_with_format(64, 48, PixelFormat::Bgra8Premultiplied)?;
    target.clear([9, 16, 33, 255]);
    assert_eq!(target.pixel(0, 0), Some([33, 16, 9, 255]));
    Ok(())
}
```

Any non-default format draws through the scalar rasterizer. The `soft` SIMD kernels, strip dispatch and retained plan replay write premultiplied RGBA8 and stay on the default format. The scalar path still converts inside the blend, with no intermediate copy.

`draw_composition` clears to the composition color and draws flat layers in order. A nonempty world or textured layer returns `Error::UnsupportedLayer` and leaves the target untouched. An empty world layer is accepted. With the `soft` feature below, world layers draw with depth instead, and with `soft` and `textures` textured layers draw from CPU texture slots instead. `resize` zeroes the image, reuses storage when capacity fits, and keeps the old target when the new size fails. See the [offscreen example](examples/offscreen.rs).

Callers that already own compatible memory can draw into it with `SurfaceMut` instead of copying an `Offscreen` frame. Wrap a framebuffer or a subarea of a larger image with width, height and byte stride. The slice may start at any byte offset, the stride may be odd, and no padding is required after the last row. Construction preserves the bytes. Drawing writes only visible pixels and leaves padding untouched. Translucent drawing blends against the contents already there, so zeroing first is not needed. `SurfaceMut::new` reads those contents as premultiplied RGBA8. `SurfaceMut::new_with_format` reads them in the named `PixelFormat`, so straight-alpha and BGRA memory blends correctly in place. With `soft`, `SurfaceMut::new_with_state_and_format` borrows a kept `SoftState` in a named format the same way `new_with_state` does in the default. Its `clear`, `fill_rgb_rect`, `draw_batch` and `draw_composition` match the `Offscreen` calls and allocate nothing after warmup. With `soft`, a `SurfaceMut` allocates its depth buffer and retained stream snapshots on first use and keeps them while it lives. See the [surface example](examples/surface.rs).

The opt-in `mask` feature adds `draw_batch_masked` to `Offscreen` and `SurfaceMut`, which draws a flat batch through an `AlphaMask`: the mask value at each destination pixel multiplies the fragment alpha of every covered triangle before blending, so 255 draws exactly as `draw_batch`, 0 and every pixel outside the mask draw nothing, and overlapping translucent triangles each pay the mask once. `AlphaMask::new` borrows a one-byte-per-pixel alpha surface with its own width, height and byte stride, placed with `at(x, y)` at any destination offset, negative included; padding bytes are never read. `AlphaMask::rounded_rect(rect, radius)` needs no surface and is an antialiased rounded-rectangle clip, with coverage fading over one pixel at the boundary. Masked drawing is a scalar scan on the calling thread in every `PixelFormat` and allocates nothing. Drawing without a mask keeps the existing paths and cost; composition, world and textured layers have no masked form, so mask flat layers one batch at a time.

```rust
#[cfg(feature = "mask")]
fn main() -> risco::DrawResult {
    use risco::{AlphaMask, Batch, Offscreen, Rect};
    let mut batch = Batch::default();
    batch.canvas().rect(Rect::new(0., 0., 8., 8.), [255, 255, 255, 255])?;
    let mut target = Offscreen::new(8, 8)?;
    target.clear([0, 0, 0, 255]);
    // A circular clip: the corner stays black, the center fills.
    target.draw_batch_masked(&batch, AlphaMask::rounded_rect(Rect::new(0., 0., 8., 8.), 4.));
    assert_eq!(target.pixel(0, 0), Some([0, 0, 0, 255]));
    assert_eq!(target.pixel(4, 4), Some([255, 255, 255, 255]));
    Ok(())
}

#[cfg(not(feature = "mask"))]
fn main() {}
```

The opt-in `tiles` feature streams a document too large to hold as pixels through one tile at a time. `TileGrid::new` cuts a document of any size into tiles, shrinking edge tiles to the document edge; only the tile is bounded, like an `Offscreen` buffer. A `TileRenderer` over the grid retains one packed tile buffer plus one dirty bit per tile, and every tile starts dirty. The caller implements `TileProvider` — a closure with the same signature works — and draws one tile per call into a tile-sized `SurfaceMut` in tile-local coordinates, culling and translating its scene itself; the surface starts transparent, so each call composes the whole tile. `render` asks the provider for dirty tiles only, in row-major order, and hands each composed tile's packed bytes to a sink closure that copies, uploads or stores them before the buffer is reused. `render_rect` streams only the dirty tiles a viewport rectangle touches, and `render_tile` serves one tile on demand, answering `false` for a clean tile so the caller can serve it from its own store. After an edit, `invalidate_rect` dirties exactly the tiles the edit region touches, so the next render redraws only those; with `window` plus `soft-present` or `vulkan-damage`, `invalidate_damage` takes the same `Damage` the present calls take. A tile is marked clean only after the sink accepts it, so a provider or sink error leaves the failed tile dirty and a retry resumes there. `TileRenderer::new_with_format` delivers tiles in any `PixelFormat`. With `soft`, tile surfaces borrow the renderer's kept `SoftState` through `state_mut`, so depth, retained streams, texture slots and the strip pool persist across tiles. A document that fits in one tile is not a special path: the single buffer is the whole image and the sink receives the same bytes an `Offscreen` of that size holds, which the tests pin byte for byte along with assembled tiles against the whole-image render. Callers who never enable the feature compile none of it.

```rust
#[cfg(feature = "tiles")]
fn main() -> risco::DrawResult {
    use risco::{Rect, SurfaceMut, Tile, TileGrid, TileRenderer};
    // A 1,000,000 x 1,000,000 document is 4 TB of pixels. The
    // renderer retains one 256x256 tile plus a dirty bit per tile.
    let grid = TileGrid::new(1_000_000, 1_000_000, 256, 256)?;
    let mut renderer = TileRenderer::new(grid)?;
    assert!(renderer.retained_bytes() < 3 * 1024 * 1024);
    let asked = std::cell::Cell::new(0);
    let mut provider = |tile: Tile, surface: &mut SurfaceMut<'_>| {
        asked.set(asked.get() + 1);
        surface.clear([9, 16, 33, 255]);
        let mut batch = risco::Batch::default();
        // Tile-local drawing: the provider culls and translates
        // its scene to the tile it was asked for.
        batch.canvas().rect(
            Rect::new(0., 0., tile.width as f32, 8.),
            [87, 248, 206, 255],
        )?;
        surface.draw_batch(&batch);
        Ok(())
    };
    // Stream a viewport: only the dirty tiles it touches draw.
    let delivered = renderer.render_rect(0, 0, 512, 512, &mut provider, &mut |_, _| Ok(()))?;
    assert_eq!((delivered, asked.get()), (4, 4));
    // The same viewport again redraws nothing.
    let delivered = renderer.render_rect(0, 0, 512, 512, &mut provider, &mut |_, _| Ok(()))?;
    assert_eq!((delivered, asked.get()), (0, 4));
    // An edit dirties its tile; only that tile redraws.
    assert_eq!(renderer.invalidate_rect(10, 10, 4, 4), 1);
    let delivered = renderer.render_rect(0, 0, 512, 512, &mut provider, &mut |_, _| Ok(()))?;
    assert_eq!((delivered, asked.get()), (1, 5));
    Ok(())
}

#[cfg(not(feature = "tiles"))]
fn main() {}
```

The opt-in `pixel` feature adds `Surface<P>`, an owned CPU surface whose pixel format is a compile-time type implementing the `Pixel` trait, beside the runtime `PixelFormat` enum above. The default `Surface` is `Surface<Rgba8>`, the premultiplied RGBA8 storage `Offscreen` uses, and it draws through the same rasterizer, soft SIMD kernels and retained plans included, landing identical bytes for the same clear and batch sequence. `Bgra8`, `Rgba8Straight` and `Bgra8Straight` are the other byte layouts as types and delegate the same way. `Rgba16` stores premultiplied `u16` channels in encoded space and `Rgba32F` stores premultiplied `f32` channels in linear light, decoding encoded vertex and clear colors before they blend, so a half blend of black and white stores 0.5 there. Wider and consumer formats draw through a generic scan with the same coverage, top-left and Z-clip rules as the byte rasterizer, converting each fragment into the format working space before source-over; with the `blend` and `mask` features the separable blend modes and coverage masks composite in that working space too. `Surface<P>` carries the whole `Offscreen` surface contract in its format: `draw_composition` with flat, backdrop, world, world-view and indexed layers under `soft`, textured layers and texture slots under `textures`, strip threads under `soft` and `std`, a caller executor under `soft-executor`, plus `fill_rgb_rect`, `write_straight` and `resize`. Feature gates and validation match `Offscreen`: an invalid camera or texture handle and an unsupported layer return their error before the clear, depth ties resolve to the first draw, and the output is identical for every thread count. Textured, masked and blended draws stay on the calling thread, as they do on `Offscreen`. On a wide surface the proven interior span of a uniform flat triangle blends through a portable SIMD kernel under `soft`, exact against the scalar blend lane for lane, and gradient interiors step the fragment color across the proven span instead of re-evaluating coverage per pixel. `write_straight` on `Rgba32F` encodes linear channels back to sRGB bytes. A consumer format, such as an alpha-less CMYK print pixel, implements the channel count, the premultiplied conversions and an associated draw state, and instantiates only the generic scan and its own conversions: nothing is dispatched dynamically, and callers who never enable the feature compile none of it. Naming `SoftState` as the draw state, or embedding one in a custom state through `DrawState`, gives a consumer format the world, textured and threaded paths; a stateless format draws flat and backdrop layers and rejects a nonempty world or textured layer with `Error::UnsupportedLayer`, as a target without `soft` does.

```rust
#[cfg(feature = "pixel")]
fn main() -> risco::DrawResult {
    use risco::{Batch, Rect, Rgba32F, Surface};
    let mut batch = Batch::default();
    batch.canvas().rect(Rect::new(0., 0., 8., 8.), [255, 255, 255, 128])?;
    // Linear-light storage: half-alpha white over black is 0.5.
    let mut target = Surface::<Rgba32F>::new(8, 8)?;
    target.clear([0, 0, 0, 255]);
    target.draw_batch(&batch);
    let pixel = target.pixel(4, 4).unwrap().0;
    assert!((pixel[0] - 128. / 255.).abs() < 1e-6);
    // The default surface is premultiplied RGBA8, byte for byte
    // the storage `Offscreen` uses.
    let mut bytes: Surface = Surface::new(8, 8)?;
    bytes.clear([9, 16, 33, 255]);
    assert_eq!(bytes.pixel(0, 0).unwrap().0, [9, 16, 33, 255]);
    Ok(())
}

#[cfg(not(feature = "pixel"))]
fn main() {}
```

Vulkan A2 swapchain formats store four alpha levels. Each layer rounds to one of those levels, so differences from the CPU result can accumulate. Window transparency also depends on the compositor and the surface format.

### Soft renderer

The opt-in `soft` feature adds a slim-plan SIMD rasterizer to `Offscreen` and `SurfaceMut` and lets `draw_composition` draw world layers on the CPU. Without the feature both types keep the scalar behavior above, and a nonempty world layer returns `Error::UnsupportedLayer` as before. The feature needs the pinned nightly, because the kernels use portable SIMD (`core::simd`). It adds no dependencies and no OS integration. The core stays usable with `--no-default-features`, and `soft` joins that build only when named.

Each general triangle first becomes a validated plan with ordered nodes, edge steps, fixed-point color steps and a blend mode (opaque, constant alpha, or general). The plan constructor is the only way to build one, and it rejects thin slivers, extreme per-pixel steps and shared straight colors. Rejected triangles stay on the scalar path. In a dynamic batch the first rejection turns the rest of that batch scalar. In a retained stream only the rejected triangles replay scalar. Wide accepted triangles rasterize through portable SIMD kernels. Lane width is 16 or 8 on x86_64 with `std` (AVX-512F, then AVX2, by runtime detection), the compile-time target width on x86_64 without `std`, and 4 lanes elsewhere, which is NEON on aarch64 and SSE2 on baseline x86_64. Interior spans are proven covered before a kernel touches them, and fringe pixels stay on the scalar path. Color output is near-identical to the scalar renderer, differing by at most one byte step per channel: accumulators resync from direct f64 evaluation at least every 128 pixels and the plan guards bound every step, which keeps the blended value within a few hundred Q16 units (under 0.01 byte) of the direct value, so rounding can differ by at most one. Coverage and depth ties stay exact. There is no other pixel approximation in either path.

With `soft`, `World`, `WorldView` and `IndexedWorld` layers project with the same near and far camera math as the Vulkan pipelines and depth-test with strict LESS against a depth buffer cleared to 1 at composition start. SIMD, fringe and scalar paths store identical f32 depths, so an exact tie always resolves to the first draw. Color interpolates perspective-correct, as Vulkan varyings do. Depth interpolates the post-divide NDC values affinely in screen space, as Vulkan does. `Backdrop` tests at the far-plane step below the clear value and writes no depth, as on the GPU. An invalid camera or view returns `Error::InvalidCamera` before the target is touched. Two limits differ from Vulkan clipping and are part of the narrow contract. A triangle with any vertex at or behind the camera plane draws nothing, instead of clipping at the near plane. Fragments outside depth [0, 1] are discarded per pixel.

With `soft` and `textures`, `TexturedFlat`, `TexturedWorld` and `TexturedWorldView` layers draw on the CPU too. `Offscreen::create_texture`, `SurfaceMut::create_texture` and `SoftState::create_texture` copy an `Image` into a slot owned by the target state, `create_font_texture` in the same three places copies a vector font coverage atlas at one byte per texel, and with `font-atlas` the same three places copy and replace a font provider coverage page through `create_provider_texture` and `update_provider_texture` at one byte per texel. Handles follow the GPU rules: a handle from another renderer or state, a destroyed slot and a stale generation all return `Error::InvalidTexture` before the composition clear. `update_texture` refreshes a slot from its source image with the same partial-rectangle plan as the GPU upload, and `destroy_texture` frees the slot. Sampling mirrors the Vulkan sampler state: linear filtering with clamp to edge and no mipmaps. Filtering runs on straight texel values, the interpolated tint multiplies every channel including alpha, and the product composites source-over the destination in its storage format, converting at the store as the scalar paths do, so textured layers work in every `PixelFormat`. Flat UVs interpolate affinely in screen space and clip against the flat Z range. World UVs and tints interpolate perspective-correct through inverse w, depth tests strict LESS and writes depth, and fragments outside depth [0, 1] are discarded, all as plain world layers do. UVs outside [0, 1] clamp to the edge texels. A triangle with a non-finite position or UV draws nothing. Textured layers draw on the calling thread and read the batch vertices directly, so retained and dynamic batches behave the same, steady draws allocate nothing after the slot copy, and the pixels do not depend on the strip thread count. Against the Vulkan renderer the same composition matches within one byte step per channel where the swapchain format allows it, and within the readback tolerance the GPU checks already declare where it does not. The `textured` mode of the [soft benchmark](bench/soft.md) measures the path end to end.

With `soft` and `std`, `Offscreen::with_threads` and `SurfaceMut::with_threads` (or `set_threads` on an existing target) split each batch draw over horizontal row strips on a persistent worker pool. The default is one thread, which is the single-thread path above. Counts of 2 or more spawn the pool once, clamped at 64 participants including the caller, and steady draws allocate nothing. Strips write disjoint pixel and depth rows, and draws keep triangle order inside each strip, so translucent blending and depth ties resolve exactly as in the single-thread path and the output bytes are identical for every thread count. Small targets below 64 rows and empty batches stay single-threaded. The pool uses only `std` threads and condition variables, so no dependency is added. Callers pick the count, so nothing oversubscribes silently; `threads()` reports the active count.

With the `soft-executor` feature, which implies `soft`, a caller with its own job system supplies the strip executor instead: implement `SoftExecutor`, then install it with `Offscreen::with_executor` or `set_executor` (the same pair exists on `SurfaceMut`, and `SoftState::set_executor` keeps one executor across borrowed surfaces). Risco hands the executor one participant closure per strip job; the executor invokes it once per participant index, concurrently on its own threads, and returns after every invocation finished. Participants grab disjoint row chunks from a shared counter, so scheduling cannot change the output bytes, and steady draws allocate nothing after the install. The participant count is read once at install, clamped at 64; a count of 0 or 1 keeps draws single-threaded. One executor can be shared across targets through `Arc`. Installing an executor replaces the `std` pool and `set_threads` replaces the executor, so the last install wins. Without the `std` feature no worker pool code is compiled at all: an embedder on `soft-executor` alone links no `std` thread spawning or core-count probing from risco, and the strip dispatch runs entirely on threads the caller owns. An executor whose workers sleep between frames can report `workers_parked` so medium batches stay on the calling thread instead of paying the wake, matching the parked `std` pool gate.

A retained batch (`Batch::retain`) reuses its plan stream across draws. The key is exact. The renderer stores a snapshot of the batch vertices and replays the plans only when the snapshot, the target size and, for world layers, the projection bits all match. An edit, a truncation or a same-length refill fails the match and rebuilds. Dynamic batches build plans per draw. After warmup both paths allocate nothing. A retained stream allocates its snapshot and plan list on its first build, and a world composition allocates its depth buffer on its first use. Retained streams share a 64 MiB budget for snapshots, plans and world band indexes, across at most four entries. An entry that alone exceeds the budget is never retained and draws through the dynamic path on every draw instead. Existing budgets measure the scalar build, so the gate numbers in this repository do not change when `soft` is off. Measure the soft paths with the [soft benchmark](bench/soft.md), which prints an FNV-1a hash per mode. The hash must match across thread counts and between soft builds. It need not match the scalar renderer, which can differ by one byte step per channel as described above.

The sunward example presents through the CPU renderer with `--soft`. It opens the same window and reuses the same session and painter. The loop renders into an `Offscreen` split over row strips on the available cores (at most sixteen) and presents the stored premultiplied pixels with `Window::present_premultiplied`, so no Vulkan device is created and no straight-alpha conversion pass runs. `Window::present_pixels` remains for straight-alpha frames. `Window::present_with_format` presents a packed frame in any `PixelFormat`, converting inside the presentation copy, so a BGRA or straight-alpha frame needs no conversion pass of the caller's own. For direct rendering, `Window::begin_cpu_frame` keeps its premultiplied RGBA8 contract. `Window::begin_cpu_frame_with_format` asks for one premultiplied layout by name and returns `None` when the backend cannot offer it directly. On Wayland that means the shared-memory format the compositor advertised, ABGR8888 for RGBA8 bytes or ARGB8888 for BGRA8 bytes. `CpuFrame::format` reports the layout the frame was granted, so the caller builds its surface in that layout and fills the buffer with no copy at all. Straight layouts return `Error::UnsupportedFormat` there, because a presentation buffer reads its bytes as premultiplied. Windows returns `None` for direct frames and keeps the copied route. A caller that knows what changed since the previous presented frame can name it: `Window::present_pixels_with_damage`, `Window::present_premultiplied_with_damage` and `Window::present_with_format_and_damage` take a `Damage`, either `Damage::Full`, which is the plain present, or `Damage::Rects` with `DamageRect` values in buffer pixels. Rectangles clamp to the frame, may overlap, and an empty slice presents a frame that changed nothing. Outside the rectangles the frame must be pixel-identical to the previous successfully presented frame at the same size, so the first frame, a frame after a resize and a frame after a failed present go out full. On Wayland the whole frame still copies into the shared-memory buffer and the rectangles reach the compositor as buffer damage, so it recomposites only what changed. On Windows only the rectangles copy into the presentation bitmap and blit. `CpuFrame::present_with_damage` narrows the compositor damage the same way, but the caller still fills the whole buffer, because the buffer half holds the frame from two presents ago. A backend that detects a replaced presentation buffer, on a resize or a layout switch, widens the damage to the whole frame itself. The Vulkan route takes the same damage under the opt-in `vulkan-damage` feature: `Renderer::present_with_damage` and `ExternalRenderer::present_with_damage` name the regions that changed since the previous presented frame, and the whole composition still renders, because damage there narrows only the presentation engine's update through `VK_KHR_incremental_present`, enabled at device creation where the device offers it. Where the extension is absent, and on a borrowed device whose host enablement cannot be queried, the frame presents whole with the same pixels and no error. The first frame on a swapchain and the first after a resize or swapchain recreation widen to the whole frame on their own. Empty damage widens too, because the extension encodes zero rectangles as the whole image, and more than 64 rectangles collapse to their bounding box, which bounds the retained conversion storage. Callers who never enable the feature compile none of it, and the plain `Renderer::present` keeps its path. Raster and presentation are separate features. `soft` gates the SIMD rasterizer and world layers in the core. `soft-present` gates only the CPU window presentation in the platform layer, so a caller that wants a CPU-presented window over the scalar renderer pays no nightly SIMD code, and a caller that wants only the rasterizer compiles no presentation code:

```sh
cargo run --locked --features="app cpu soft-present" --example sunward -- --soft
```

`--unlocked` works on both sunward routes, GPU and `--soft` alike, because the pacing choice lives in the shared window loop plumbing rather than in either presenter. On the soft route the two-buffer pool still bounds the rate at buffer release, so the gain there is the callback off the loop rather than a guaranteed multiple of refresh. Every 300 presented frames the soft route prints one stats line with the frame count, fps and an FNV-1a hash of the presented pixels. Check a soft run in `nvtop` or with MangoHud: the process should show no GPU load and no Vulkan overlay, unlike a plain sunward run. MangoHud does not appear on the `--soft` route at all, which is expected rather than a bug: MangoHud is a Vulkan layer overlay, and the soft route never initializes Vulkan. Building sunward without the `soft` feature excludes the CPU presentation route from the binary. On Wayland the route needs a compositor with `wl_shm`. Each commit is flushed without a roundtrip, and a buffer is rewritten only after its `wl_buffer.release` event. On Windows it blits through GDI.

## Draw without a window

The drawing core needs no window, GPU or `std`. Store batches and draw into memory you own with `--no-default-features --features drawing`. The default enables `std` and `window`, and `window` alone enables `std`. It adds `std` pieces such as the `std::error::Error` implementation for `Error`. Without it the crate builds as `no_std` with `alloc`, for targets such as `wasm32-unknown-unknown` and `thumbv7em-none-eabihf`. [portable-check.sh](tools/portable-check.sh) compiles the library and a minimal external consumer for both targets in CI, so a change that needs `std` in the core fails the build there.

There are two ways to get pixels out. Export packed vertices to a renderer you own, or draw into borrowed memory with `SurfaceMut`.

```rust
use risco::{Batch, DrawResult, Rect};

fn main() -> DrawResult {
    let mut chart = Batch::default();
    chart.canvas().rect(Rect::new(0., 0., 32., 32.), [87, 248, 206, 255])?;
    // Each vertex is 16 bytes, position first, then straight RGBA.
    // Hand the slice to your own renderer, or copy it into storage
    // you own and reuse the batch next frame.
    let vertices = chart.vertices();
    assert_eq!(vertices.len(), 6);
    assert_eq!(vertices[2].position, [32., 32., 0.]);
    Ok(())
}
```

```rust
use risco::{DrawResult, SurfaceMut};

fn main() -> DrawResult {
    // Caller memory with padding after each row, as a display
    // driver or a canvas backing store hands over. Stride is the
    // byte distance between row starts.
    let stride = 8 * 4 + 4;
    let mut framebuffer = vec![0u8; stride * 4];
    let mut surface = SurfaceMut::new(&mut framebuffer, 8, 4, stride)?;
    surface.clear([9, 16, 33, 255]);
    for row in 0..4 {
        let padding = &framebuffer[row * stride + 32..row * stride + stride];
        assert!(padding.iter().all(|byte| *byte == 0));
    }
    Ok(())
}
```

Convert with `Offscreen::write_straight` before passing pixels to a straight-alpha surface such as a web canvas. `Batch::set_vertex_limit` caps how many vertices a batch may hold, so a caller with a fixed memory budget gets `Error::CapacityOverflow` instead of unbounded growth. The cap is off by default.

Rounding and square root in `no_std` builds match the `std` results exactly. Sine, cosine, arc cosine and hypotenuse are polynomial approximations there and can differ from the `std` results by a few ulp. Large angles reduce in fixed point, so accuracy holds for every finite `f32` angle the rotation builders accept. Desktop builds always use the `std` results.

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

Triangles tessellated outside the library enter through `clipped.triangles(&faces)`, the checked counterpart of raw `Batch::triangles`. The view transform applies to X and Y before clipping. Z and straight RGBA colors stay in f64 through every clip plane and round only when the final vertex is emitted. Fully inside triangles keep their attributes, fully outside triangles are dropped, and only emitted vertices can grow the allocation. A non-finite vertex or a failed allocation returns an error and leaves the batch unchanged.

## Draw antialiased shapes

The opt-in `vector` feature adds `line`, `polyline`, `fill_circle`, `fill_rounded_rect`, `quadratic_bezier` and `cubic_bezier` methods to `Canvas`. The feature needs no renderer, so the same calls work with `--no-default-features` and `Offscreen`. Shapes emit ordinary packed vertices into the batch, and the renderer draws them with no shader change.

```sh
cargo run --locked --release --no-default-features --features vector --example vector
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

Each edge gets a one-pixel feather centered on the nominal edge. Alpha reaches the input value half a pixel inside the edge and zero half a pixel outside it. Feather vertices carry input RGB with zero alpha, so blending keeps the input color instead of darkening toward black.

Line, polyline and Bezier strokes have round caps. Adjacent segments share one cross section at each join, so a translucent stroke blends once there. Self-intersections and exact reversals can blend twice. Miter joins stop at four times the half width. Tessellation targets a 0.125 pixel edge tolerance under fixed caps. A filled circle uses at most 512 segments, a rounded corner or stroke cap at most 64, and a Bezier stroke at most 512. Past those caps the error can exceed 0.125 pixels.

Points must be finite, stroke widths positive and finite, and radii finite and non-negative. Invalid calls return `Error::InvalidGeometry` and leave the batch unchanged. An empty polyline, a zero circle radius and a zero-area rounded rectangle draw nothing. Duplicate points collapse, and a zero-length line draws a dot. Each call reserves its triangles before writing the first vertex. The methods live on `Canvas` itself, so compute pixel coordinates before the call when a view transform is in use.

## Paint with gradients, textures and custom shaders

The opt-in `paint` feature adds generic `*_paint` counterparts to the canvas fill and stroke calls: `rect_paint`, `triangle_paint`, `quad_paint` and, with `vector`, `line_paint`, `polyline_paint`, `fill_circle_paint`, `fill_rounded_rect_paint`, `quadratic_bezier_paint` and `cubic_bezier_paint`, on the plain, transformed and clipped canvases. A paint implements the `Paint` trait, `fn sample(&self, point: Point) -> Color`, or is a closure with that shape. The calls are generic over the paint type, so sampling monomorphizes and inlines with no vtable, allocation or per-pixel cost: the paint is sampled at each emitted vertex, the sampled straight RGBA bytes land in the batch, and every renderer interpolates them like vertex colors. `Solid(color)` and a bare `Color` are paints, and they emit exactly the vertices the solid calls emit. Callers who never enable the feature compile none of it.

```rust
#[cfg(feature = "paint")]
fn main() -> risco::DrawResult {
    use risco::{Batch, Offscreen, Point, Rect};

    // A consumer shader: any closure or type implementing `Paint`.
    let checker = |point: Point| {
        if ((point.x / 8.) as i32 + (point.y / 8.) as i32) % 2 == 0 {
            [238, 245, 255, 255]
        } else {
            [56, 74, 104, 255]
        }
    };
    let mut batch = Batch::default();
    batch
        .canvas()
        .rect_paint_grid(Rect::new(0., 0., 16., 16.), &checker, 4, 4)?;
    let mut target = Offscreen::new(16, 16)?;
    target.clear([9, 16, 33, 255]);
    target.draw_batch(&batch);
    assert_eq!(target.pixel(2, 2), Some([238, 245, 255, 255]));
    assert_eq!(target.pixel(10, 2), Some([56, 74, 104, 255]));
    Ok(())
}

#[cfg(not(feature = "paint"))]
fn main() {}
```

Sampling happens in the coordinate space of the call: batch coordinates on `Canvas`, local coordinates on a transformed or clipped view, so a paint moves with its shape. A paint that is affine over the whole shape is exact at any tessellation, apart from byte rounding at the sampled vertices. A piecewise or nonlinear paint is approximated by the tessellation of the shape, which the antialiased shapes already emit densely; `rect_paint_grid(rect, paint, columns, rows)` subdivides a rectangle at two triangles per cell when a paint needs denser samples. Feather vertices keep the sampled RGB and scale the sampled alpha, matching the solid feather. A sample point can repeat within one call, so `sample` should be a pure function of the point.

`TexturePaint` borrows straight RGBA pixels and maps them onto a rectangle in drawing coordinates, nearest or bilinear with clamped edges, for image fills through the same calls. It is a CPU paint sampled at vertices, not a GPU texture: per-pixel image detail still belongs to `TexturedBatch`, or to a finer `rect_paint_grid`.

The `paint` feature also adds `LinearGradient` and `RadialGradient` paints over borrowed `GradientStop` slices. A linear gradient projects each point onto its start-to-end axis, clamping past either end. Its ramp is only piecewise affine, so vertex sampling is exact only on a shape that stays within one segment between consecutive stops (or one clamped end region); a shape crossing an intermediate stop or a clamp boundary interpolates across the kink, and a rectangle spanning a red-blue-red ramp through `rect_paint` renders solid red because every corner samples red. Subdivide such shapes, ideally with grid lines on the stop positions. A radial gradient falls off from its centre to its radius and follows the tessellation, so a rectangle wants `rect_paint_grid` for a smooth falloff while a filled circle already fans through its centre. Stops must be nonempty, finite and sorted by offset; repeated offsets make hard stops, which subdivision only approximates inside a crossing cell: reproducing one exactly takes geometry split at the stop. Channels interpolate as straight RGBA, matching vertex colors.

## Blend beyond source-over

The opt-in `blend` feature adds the W3C separable blend modes — multiply, screen, overlay, darken, lighten, color-dodge, color-burn, hard-light, soft-light, difference and exclusion — as the closed `BlendMode` enum, plus a compile-time `Blend` trait for custom modes. The formulas run per channel in the encoded byte space Risco already blends in, with source-over alpha compositing, so a transparent source leaves the backdrop unchanged. A batch carries its mode; `SourceOver` is the default and keeps every existing fast path, and callers who never enable the feature compile none of it.

```rust
#[cfg(feature = "blend")]
fn main() -> risco::DrawResult {
    use risco::{Batch, BlendMode, Offscreen};

    let mut target = Offscreen::new(64, 64)?;
    target.clear([200, 100, 50, 255]);
    let mut batch = Batch::default();
    batch.rect(8., 8., 48., 48., [30, 180, 90, 255])?;
    batch.set_blend_mode(BlendMode::Multiply);
    target.draw_batch(&batch);
    assert_eq!(target.pixel(32, 32), Some([24, 71, 18, 255]));
    Ok(())
}

#[cfg(not(feature = "blend"))]
fn main() {}
```

A non-source-over batch draws flat and backdrop layers on `Offscreen` and `SurfaceMut` through the scalar rasterizer, in every `PixelFormat`, with the same coverage and interpolation as source-over. CPU world layers reject it with `Error::UnsupportedBlend` before drawing, because the soft world kernel is source-over only, and textured batches stay source-over. A custom mode implements `Blend` on a zero-sized type and draws through `draw_batch_with_blend`; the call is generic over the type, so the function inlines with no vtable or allocation. `composite` exposes the same per-pixel arithmetic for callers blending their own buffers.

The opt-in `blend-gpu` feature, which enables `blend` and `window`, draws the same modes in flat, backdrop and world layers on the Vulkan renderer through `VK_EXT_blend_operation_advanced`, with the depth test and write of the layer's space and the same encoded-space formula and source-over alpha compositing as the CPU path. Advanced blending precision can be as low as 16-bit floating point, so a GPU pixel can land a step from the CPU byte. Support is per device: the extension must offer coherent operations, so overlapping fragments blend in primitive order like basic blending, and a non-premultiplied source, because fragment colors are straight over premultiplied storage. Advanced blending recovers the straight backdrop color from the stored alpha, so a device with that support takes an 8-bit alpha swapchain format over the 10-bit A2 formats, whose two alpha bits quantize coverage past use; a surface offering only A2 formats reports no support. `Renderer::blend_modes_supported` reports it. Without the feature, on a device without that support, or on borrowed Vulkan handles whose host enablement cannot be queried, presenting a blended batch returns `Error::UnsupportedBlend` before drawing and the session stays usable, so the caller can fall back to source-over or a CPU target; fixed-function blending cannot express these modes over a translucent backdrop, and nothing draws them silently source-over. Callers who never enable `blend-gpu` compile none of the GPU path, and a blended pipeline builds only on the first draw in its space and mode.

## Color-space tags

The opt-in `color-space` feature names the space a straight RGBA color is expressed in, without converting anything. `Srgb`, `Linear` and `DisplayP3` are zero-sized tag types, `ColorSpaceTag` is the closed runtime enum of the same three names, and `TaggedColor<S>` wraps a `Color` in four bytes with its space in the type, so an sRGB color and a linear color cannot be mixed by accident. A space outside the closed set, such as Lab or CMYK, is a consumer type implementing the `ColorSpace` trait; the core never learns its name. The tags select no primaries, transfer curve or white point in the core, and storage, interpolation and blending keep the encoded-space behavior above: a batch still carries plain bytes, and converting between spaces is the consumer's work, supplied as a `ConvertColor` implementation or a closure. Callers who never enable the feature compile none of it, and enabling it without naming a tag changes no drawing path.

```rust
#[cfg(all(feature = "color-space", feature = "paint", feature = "blend"))]
fn main() -> risco::DrawResult {
    use risco::{
        Batch, BlendMode, Color, ConvertedBlend, ConvertedPaint, DisplayP3, Linear, Offscreen,
        Rect, Solid, Srgb, TaggedColor,
    };

    // A fake consumer conversion: swap red and blue. A real one
    // would carry the consumer's primaries and transfer curve.
    let swap_rb = |color: Color| [color[2], color[1], color[0], color[3]];
    let paint = ConvertedPaint::new(Solid([200, 100, 50, 255]), DisplayP3, Srgb, swap_rb);
    let mut batch = Batch::default();
    batch.canvas().rect_paint(Rect::new(0., 0., 4., 4.), &paint)?;
    let mut target = Offscreen::new(4, 4)?;
    target.clear([0, 0, 0, 255]);
    target.draw_batch(&batch);
    assert_eq!(target.pixel(1, 1), Some([50, 100, 200, 255]));

    // Typed colors convert only through a consumer converter, and
    // a blend function can run on consumer-decoded channels.
    let encoded: TaggedColor<Srgb> = TaggedColor::new([200, 100, 50, 255]);
    let linear: TaggedColor<Linear> = encoded.convert(&swap_rb);
    assert_eq!(linear.color(), [50, 100, 200, 255]);
    let blend = ConvertedBlend::new(BlendMode::Screen, Srgb, Linear, |c| c * c, |c| c.sqrt());
    let mut batch = Batch::default();
    batch.rect(0., 0., 4., 4., [64, 64, 64, 255])?;
    target.clear([163, 163, 163, 255]);
    target.draw_batch_with_blend(&blend, &batch);
    assert_eq!(target.pixel(1, 1), Some([170, 170, 170, 255]));
    Ok(())
}

#[cfg(not(all(feature = "color-space", feature = "paint", feature = "blend")))]
fn main() {}
```

`ConvertedPaint` (with `paint`) converts each sample at the emitted vertex, where paint sampling already happens, so the batch carries bytes in the target space. `ConvertedBlend` (with `blend`) evaluates the blend function on channels the consumer decodes and re-encodes, which suits a per-channel transfer curve; the source-over compositing around the function stays in the encoded space. `composite_converted` converts whole colors around `composite` for pixels the consumer owns, at the byte boundary its converters define. Alpha is not part of a color space, so every adapter restores the input alpha after conversion. `AnyTaggedColor` carries the runtime tag beside the color for metadata that arrives as a value, and converts to a `TaggedColor` only when the tag matches.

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

A handle follows its batch when the batch moves. Clearing or truncating through tracked geometry invalidates all handles for that batch, and a stale or foreign handle returns `Error::InvalidHandle`. Appending, or shortening above tracked geometry, makes the batch transient until the next `retain()`. That retain uploads only the changed suffix. Clearing the batch, or shortening through tracked geometry, drops batch identity, so the next retain uploads the whole batch. [Timeline](examples/timeline.rs) keeps its title and footer as that prefix and redraws only its status line after an edit. `set_width` takes a finite, non-negative width. Zero resets the bar to the degenerate rectangle from `track_rect`. A bad width returns `InvalidGeometry` and leaves the bar unchanged.

`set_rect` moves and resizes a tracked rectangle in batch coordinates, keeps its colors and resets depth to zero. `set_color` recolors every vertex. `translate` shifts the rectangle and keeps colors and depth. All three validate before writing, return `InvalidGeometry` on bad geometry with every vertex unchanged, and add no upload range when the values are already set.

Track a whole run at once with `canvas.track_rects(iter)`. It returns a `RectRun` and appends every rectangle or none. Bad geometry or a failed allocation rolls back to the state before the call, so earlier handles stay valid. `run.get(index)` returns the handle at each position or `None` past the end. Geometry appended after the run stays unreachable through it. [Timeline](examples/timeline.rs) stores one run handle for its visible cells.

Use `batch.edit(start..end)` to edit raw vertices in place. An invalid range returns `None`. Calling `vertices_mut()` marks the entire batch for upload. Both methods preserve retention. Keep tracked rectangles axis-aligned when editing their vertices directly.

## Draw indexed meshes

The opt-in `mesh3d` feature adds `Transform3D` and `Mesh` and builds with `--no-default-features`. `Transform3D` is a column-major 4 by 4 matrix. Points transform as `M * p`, and `a * b` applies `b` first. Builders cover translation, scale and axis rotations in radians. `checked` and `validate` reject non-finite entries and non-affine matrices. `look_at(eye, target, up)` rejects degenerate rigs with `InvalidCamera`.

```sh
cargo run --locked --release --features mesh3d --example mesh
```

[Mesh](examples/mesh.rs) draws 48 instances of one octahedron over a floor grid. Space pauses the motion.

`Mesh::new(vertices, indices)` copies packed `Vertex` values and `u32` indexes, three per triangle, and checks every index and vertex position once. A bad count, an out-of-range index or a non-finite position returns `InvalidGeometry` and builds nothing. Counts past the renderer draw limits return `CapacityOverflow`. The mesh is immutable after construction, so one mesh serves every instance and every frame. Transforms must be affine, with bottom row exactly `(0, 0, 0, 1)`, so the CPU and GPU paths cannot disagree.

`Layer::IndexedWorld(&mesh, &instances, None)` draws the mesh under the composition camera. `Some(view)` supplies an explicit view instead. Draw order follows the instance slice and depth testing matches `Layer::World`. Each swapchain image reuses its mesh slot while the mesh id and offsets match. Instance matrices are not part of the slot and stream every frame.

The renderer submits a large group as one GPU draw per layer. Vulkan groups 256 or more instances, and smaller groups keep the per-instance path. The threshold comes from the [instances benchmark](bench/instances.md). Each instance streams a 64-byte matrix through a mapped buffer reused per swapchain image after its fence completes. Streams up to 1 MiB per image prefer host-visible device memory. The instanced shader and buffers build on first use, which can raise first-frame time and memory.

```sh
cargo run --locked --release --features mesh3d --example instances -- --count 1024
```

`Layer::WorldView(&batch, &view)` draws a plain batch with an explicit view in place of the composition camera. `Camera::view()` returns the transform for the existing `distance` and `pitch_degrees` fields. Use `look_at` views for yaw, roll or target-driven rigs. A non-finite view returns `InvalidCamera` at present time, and a non-finite instance returns `InvalidGeometry`.

Two CPU paths expand a mesh into a `Batch`. `batch.mesh_instance(mesh, transform)` and `batch.mesh_instances(mesh, instances)` append transformed triangles in index order, then instance order, after checking every transform and reserving space once. A rejected call leaves the batch unchanged. Expansion also feeds `Offscreen`, where nonempty `IndexedWorld` and `WorldView` layers return `UnsupportedLayer`.

## Draw text

The opt-in `text` feature adds `BitmapFont` and `Glyph`. Risco ships no font data. You supply a glyph table, and each run of lit cells becomes one `Batch` rectangle. The [text example](examples/text.rs) draws accented Portuguese lines from an original 5 by 8 table.

```sh
cargo run --release --features text --example text
```

Each glyph row holds the low `width` bits of a `u32`, with the highest bit as the leftmost cell. Widths run from 1 to 32, every glyph needs the same row count, and the table must be in strictly ascending character order. `BitmapFont::new` checks the table once, rejects out-of-order characters and stray bits, and takes an optional fallback character. Measuring allocates nothing. Drawing allocates only when the batch grows.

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

Pass `scale` as the pixel size of one cell. It must be positive and finite. `measure` returns the size in pixels. `draw` reserves every rectangle before writing the first one and rejects an origin whose far edge would overflow to infinity, so a failure leaves the batch unchanged. A character with no glyph uses the fallback glyph at its width, or returns `Error::InvalidText` without a fallback.

One Unicode scalar maps to one glyph. There is no shaping or grapheme clustering, so supply a glyph for each composed character. `'\n'` starts a new line and `'\r\n'` counts as one line ending. For transformed or clipped text, use `batch.canvas().clipped(bounds).translated(x, y).text(&font, label, origin, scale, color)?`. The returned size stays in local coordinates.

## Draw scalable vector text

The optional `vector-font` feature uses FreeType on Linux and enables `textures`, `image` and `std`, not `window`: the FreeType path needs `std`, and a headless CPU build can rasterize and draw scalable text with no window or Vulkan code. Supply a font path, or let [vector-text](examples/vector-text.rs) look for a system font. The `image` feature alone owns and edits straight RGBA pixels on the CPU. That ownership is covered under [Draw textures](#draw-textures).

```sh
cargo run --locked --release --features window,vector-font --example vector-text /path/to/font.ttf
```

`VectorFont::load(path, pixel_size, charset, fallback)` rasterizes up to 1,024 characters at a size of 1 to 256 pixels. The atlas uses one coverage byte per texel and leaves a one-pixel margin around each glyph. Each side is limited to 4,096 pixels. Read its dimensions and bytes with `font.coverage()`.

Call `renderer.create_font_texture(&font)` once per renderer. The texture samples white RGB with coverage in alpha. A font texture is immutable, so `update_texture` rejects it. Destroy it and upload another atlas to change the size.

`measure` and `draw` use glyph advances and FreeType pair kerning. Text maps one Unicode scalar to one glyph, with no shaping. Missing characters use the fallback or return `Error::InvalidFont`. Use `TexturedBatch::canvas` and `TextureCanvas::draw_text` for clipped or transformed text, and `placements` for individual positions and UV coordinates. The font face stays on the thread that loaded it. The [vector text example](examples/vector-text.rs) centers each line in a panel and clips glyphs to the window.

### Draw shaped text on demand

`DynamicFont::load(path, pixel_size, fallback)` needs no charset. It rasterizes each glyph the first time shaped text uses it into one bounded atlas page, and evicts glyphs older than the budget retention window when the page fills or the glyph count reaches the ceiling. A glyph stays pinned while its idle age is within the window, because geometry already emitted still samples its cell. `FontBudget` sets the page size (1 to 4096 texels a side, at most 4096 by 4096), the glyph ceiling (at most 65536) and the retention window in shape, measure and draw calls. `font.stats()` reports hits, misses and evictions. When every candidate is pinned, the call fails with `Error::InvalidFont` and leaves the batch intact instead of substituting another glyph, so retire geometry within the window or raise the budget.

```rust,no_run
#[cfg(feature = "vector-font")]
fn main() -> risco::DrawResult {
    use risco::{DynamicFont, FontBudget, TexturedBatch};
    use std::path::Path;

    fn draw(dynamic: &mut DynamicFont, batch: &mut TexturedBatch, texture: risco::Texture) -> risco::DrawResult {
        let size = dynamic.measure("Olá, mundo!")?;
        dynamic.draw(batch, texture, "Olá, mundo!", 8., 8., [220, 238, 255, 255])?;
        let _ = size;
        Ok(())
    }

    let mut dynamic = DynamicFont::with_budget(
        Path::new("/path/to/font.ttf"),
        32,
        Some('?'),
        FontBudget::default(),
    )?;
    let mut batch = TexturedBatch::default();
    let _ = draw;
    let _ = (&mut batch, &mut dynamic);
    Ok(())
}
#[cfg(not(feature = "vector-font"))]
fn main() {}
```

Call `renderer.create_dynamic_font_texture(&font)` once per renderer, then `renderer.update_dynamic_font_texture(texture, &font)` after shaping, measuring or drawing text with new glyphs. The update copies only the dirtied atlas rectangle since that texture last synced, and the whole page when the font journal no longer covers the gap. Measuring and shaping rasterize too, so measure first and upload once for a frame. `TextureCanvas::draw_dynamic_text` draws with the current transform and clip, and `shape_into` writes `ShapedGlyph` values with their grapheme cluster byte range for cursor and selection mapping. Callers who only draw watch `font.stats()` for the hit ratio.

`add_fallback(path)` appends a face to the resolution chain. Each character takes the first face that holds a glyph for it, so a primary face for Hebrew plus a Latin fallback serves mixed lines from one font object. Kerning stays inside one face. The fallback character itself resolves through the chain on first use.

Shaping covers combining marks attached to their base at zero advance, FreeType pair kerning between adjacent glyphs, the Latin ligatures `ff`, `fi`, `fl`, `ffi`, `ffl` and `st` when a face holds the ligature glyph, Arabic joining forms with the lam-alef ligature, and bidirectional visual ordering for mixed left-to-right and right-to-left lines where numbers keep their internal order. Emoji sequences form one cluster and draw their first pictographic glyph through the chain. A face without the Arabic presentation form falls back to the base letter. Explicit bidi controls, bracket pairing, Indic conjuncts, GPOS mark positioning and colour emoji are outside this subset, and degrade to component glyphs in logical order rather than failing.

The standalone `text-layout` feature carries `graphemes` with no font or FreeType dependency for cursor math in callers that draw with the bitmap font or their own rasterizer.

The [dynamic text example](examples/dynamic-text.rs) draws Portuguese, Arabic, Hebrew and emoji lines through one dynamic font and uploads new glyphs as they appear.

### Plug in your own font engine

The standalone `font-provider` feature carries the `FontProvider` trait: metrics, glyph lookup and shaping, plus a borrowed view of the provider's coverage atlas page and its revision. Risco calls a provider once per shaped run, never per glyph or per pixel, and keeps the batches, transforms, clipping and reserve/rollback rules on its side. A consumer with its own shaping and rasterizing stack, such as skrifa for metrics and outlines with HarfRust for shaping, implements the trait and draws through `TextureCanvas::draw_provider_text` with the `textures` feature, reusing one scratch buffer of `ProviderGlyph` values across calls. The trait alone pulls in no FreeType, window or texture code, and it is object safe, so providers can live behind `Box<dyn FontProvider>`.

The built-in scalable fonts are the default providers: with `vector-font`, `VectorFont` and `DynamicFont` implement `FontProvider` over FreeType, with the same shaping, atlas and error behavior as their direct `measure`, `placements`, `shape_into` and `draw` calls. The bitmap font stays a separate path with no atlas. Malformed provider output, such as a non-finite destination or a cluster outside the text, fails with `Error::InvalidFont` before any vertex is appended.

Atlas upload stays the caller's step. After shaping, compare `provider.atlas()` revision with the one last uploaded; when it moved, upload the page again. The opt-in `font-atlas` feature, which enables `font-provider` and `textures`, wires the single-channel upload for any provider: `renderer.create_provider_texture(atlas)` uploads the coverage page at one byte per texel, sampled as white with coverage in alpha like `create_font_texture`, and `renderer.update_provider_texture(texture, atlas)` replaces the page whole when the revision moved. The CPU targets mirror both calls as `create_provider_texture` and `update_provider_texture` on `Offscreen`, `SurfaceMut` and `SoftState` with `soft`. A provider atlas carries no dirty rectangle, so an update always copies the full page; call it only when the revision moved, and destroy and recreate the texture to change the page size. A malformed page, a zero side or a byte count that is not one per texel, fails with `Error::InvalidFont` before any slot is created or touched, and cross-kind updates fail by kind: an image slot rejects a provider page, a provider slot rejects an image update. Hardware without single-channel filtering gets the expanded white RGBA page instead, like the built-in font textures. Without `font-atlas`, expanding the page to white RGBA yourself and handing it to `Image` plus `create_texture` still works on every target at four bytes per texel. Callers who never enable the feature compile none of it.

```rust,no_run
#[cfg(all(feature = "font-provider", feature = "vector-font"))]
fn main() -> risco::DrawResult {
    use risco::{FontProvider, Point, ProviderGlyph, Size, Texture, TexturedBatch};

    fn draw<P: FontProvider + ?Sized>(
        provider: &mut P,
        batch: &mut TexturedBatch,
        texture: Texture,
        scratch: &mut Vec<ProviderGlyph>,
    ) -> risco::DrawResult<Size> {
        batch.canvas().draw_provider_text(
            provider,
            texture,
            "Olá, mundo!",
            Point { x: 8., y: 8. },
            [220, 238, 255, 255],
            scratch,
        )
    }
    let _ = draw::<risco::DynamicFont>;
    Ok(())
}
#[cfg(not(all(feature = "font-provider", feature = "vector-font")))]
fn main() {}
```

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

Presenting never requires a frame request. Call `window.request_frame()?` just before presenting only when another frame should follow, as in continuous animation. Under the default `Pacing::Compositor` the request completes on the compositor frame callback and delivers that next `Event::Redraw`, so the loop presents one frame per refresh period with submission still overlapping execution. Without a request the window rests after the present. A window opened with `Pacing::Unlocked` completes the request on that present alone, with no callback, so a loop that keeps requesting presents ahead of refresh until it stops requesting. `window.poll()?` returns `Event::Idle` when there is no work, and `Idle` licenses no present. On Linux, `poll` needs a Wayland client library with `wl_display_dispatch_timeout`. Space sets `space_pressed`. A failed presentation ends the session, and later calls return `Presentation` until you reopen the window. `Display` names the cause in one short line per variant.

A manual loop can take Escape as ordinary input, for example to cancel a drag or open a pause menu. Call `window.set_close_on_escape(false)` before the first wait. Escape press, repeat and release then arrive as `InputEvent::Key` like any other key. The policy is per window and applies only to presses dispatched after the call. It never cancels a close already received. Toggling while Escape is held is safe, because repeats and releases never close. Only the next fresh press under an enabled policy does. `run` never exposes the window, so its Escape always closes.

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
            for &event in window.drain_input(&mut events) {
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

Input coordinates, scroll values and the event queue are described under [Pointer and keyboard input](#pointer-and-keyboard-input).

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
                    // Present even when the cursor state did not change.
                }
                Event::Idle => {
                    // The blink is due. While minimized, keep it pending
                    // for the restore redraw. The schedule still advances.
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
            // No request_frame here, so the next wait_until blocks
            // until the blink or an eligible event.
            renderer.present(&scene.composition())?;
        }
        Ok(())
    })
}
```

An event that arrives before the deadline returns at once, and close takes precedence over a pending redraw. A passed deadline performs at most one non-blocking dispatch, like `poll()`. Interruptions recompute the remainder from the same `Instant` and never extend the wait. Expiry licenses presenting one frame for due work with no frame request outstanding and a nonzero size.

The return can land slightly after the deadline. Native waits round up to whole milliseconds, and the operating system can add timer granularity, about 15 ms on Windows by default. Risco does not change the process-wide timer resolution. Frame pacing still applies while a request is outstanding. On Windows the timed wait waits for the earlier of the deadline and the nominal frame deadline, and never blocks in the compositor flush.

Flat layers use pixel coordinates with positive Y down. World layers share a depth buffer and use the composition camera by default, with positive Y up and a view toward negative Z. `Camera::new(distance, pitch_degrees)` rejects a zero or negative distance and any non-finite value with `InvalidCamera`. Presentation validates the camera only when a nonempty layer uses it. Flat-only frames do not consult the camera. `RotationY::radians` takes radians and `RotationY::degrees` takes degrees. Use `scene.composition()` for the default background, world and overlay order.

### Redraw from another thread

Enable `wake` to let a worker wake an idle `with_window` loop. It enables `window` and works with or without `input`. The first `window.redraw_handle()?` creates one shared signal for that window. Clone the handle for other threads, and keep the window and renderer on the original thread.

Publish the data first, then call `request_redraw()`. For a stream of events, drain your own queue on each redraw. Several requests can share one `Event::Redraw` with each other or with native input.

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

Both `wait()` and `poll()` deliver the redraw. If a frame request is already outstanding, the redraw waits for it too. After `Event::Close`, outstanding handles return `Error::Disconnected`. A failed signal operation returns `Error::Wake`.

## Window size and scale

Drawing coordinates are buffer pixels. `Frame::size`, `Window::size` and the `size` in `Event::Redraw` report the buffer size, and the renderer presents at that size. `logical_size` reports surface size in logical units, and `buffer_scale` reports buffer pixels per logical unit. At scale 1 the two sizes are equal.

The initial size passed to `run` or `with_window` uses logical units. On Windows the window thread requests per-monitor DPI awareness while the window is open, and a DPI change resizes the client area and schedules a redraw. With fractional scaling, Risco rounds buffer dimensions to the logical window. Otherwise it uses the preferred integer scale. On compositor versions 3 to 5 it follows the last output the surface entered, up to eight outputs. Older compositors can start at 1x before the enter event moves the window.

Moving to a display with a different preferred scale marks the window dirty. The next redraw reports the new pixel size with the logical size unchanged, and the next present uses it. Callbacks still pace animation, so a scale change does not spin the loop.

Callers that placed content at fixed logical positions multiply those positions by `frame.buffer_scale` to draw at the same place at every scale.

## Choose the frame and state

By default the window asks the compositor for server-side decorations. On Wayland that means negotiating the decoration protocol before the first commit. Without that step a compositor such as KWin treats the client as self-decorating and draws no title bar, no minimize or maximize button and no close button at all. With it the window looks like a normal KDE application, with the compositor theme, task bar grouping and keyboard shortcuts. Windows always had the standard caption frame.

Use `WindowOptions` when the game wants something else. A fullscreen borderless game sets `fullscreen` and draws no frame of its own. A tool with a custom title bar sets `Decorations::ClientSide` and draws one. A fixed-size panel sets `resizable` to false. A benchmark or a latency-sensitive loop that should present ahead of the refresh rate sets `pacing` to `Pacing::Unlocked` and otherwise changes nothing, since the same `request_frame` calls complete on the presented frame instead of the callback. The plain `run` and `with_window` calls are the same options with defaults, so existing code keeps the decorated window and gains the buttons it was missing.

```rust,no_run
use risco::{Decorations, WindowOptions, run_with_options};

fn main() -> risco::DrawResult {
    let mut options = WindowOptions::new(c"My Game", [1280, 720]);
    // Match the basename of the shipped desktop file. KWin uses
    // this to group the window in the task bar and find its icon.
    options.app_id = Some(c"org.example.MyGame");
    options.decorations = Decorations::ClientSide;
    options.min_size = Some([960, 540]);
    run_with_options(options, |frame, scene| {
        scene.clear = [9, 16, 33, 255];
        // frame.window_state reports maximized, fullscreen and
        // activated as the compositor last configured them.
        let _ = frame.window_state;
        Ok(risco::Control::Animate)
    })
}
```

Conflicting choices fail before any window opens. Maximized plus fullscreen is rejected, a minimum above the maximum is rejected, and explicit bounds beside `resizable` false are rejected. Setting `resizable` false fixes both bounds at the initial size.

The manual loop adjusts a live window. Every setter is a request the compositor may refuse, so read the result back with `window_state()`, `decorations()` or `capabilities()` on the next redraw instead of assuming the request landed.

```rust,no_run
#[cfg(feature = "input")]
fn toggle(window: &mut risco::Window<'_>, fullscreen: bool) -> risco::DrawResult {
    window.set_fullscreen(fullscreen)?;
    window.set_title(c"My Game")?;
    window.set_min_size(Some([960, 540]))?;
    Ok(())
}
```

A client-side title bar needs three calls while handling a press on it. `window.start_drag()` moves the window, `window.start_resize(edge)` resizes from an edge, and `window.show_window_menu(position)` asks for the compositor menu. On Wayland each call must answer a real button or key press, because the compositor matches the request to that press serial. Without a press the call returns `InvalidWindow`. The [window example](examples/window.rs) draws a bar with its own close, maximize and minimize buttons and wires all three calls plus F9 for server decorations and F11 for fullscreen.

Two limits belong to the compositor and no API can move them. Wayland gives the client no say in the initial position and no say in the fullscreen output or mode. The `app_id` option also has no Windows equivalent and is ignored there. Everything else in `WindowOptions` and the `Window` setters works on both systems.

## External OS integration

Enable `clipboard` for text copy and paste through the window: `window.set_clipboard_text(text)` publishes a selection and `window.clipboard_text(&mut buffer)` reads one into a reused buffer, returning `false` when no usable text selection exists. Payloads cap at 4 MiB and invalid text returns `Error::Clipboard`; the window stays usable. Wayland uses the data device of the window seat and needs a recent input serial, so copy from a key or button handler. Windows uses `CF_UNICODETEXT`. Committed text still arrives as `InputEvent::Text`, and physical Ctrl+C, Ctrl+V, Ctrl+X and Ctrl+A presses still arrive as `Key` events for the caller to interpret. Whoever does not enable `clipboard` compiles none of it. The core implements no drag and drop or accessibility. A caller that needs them gets `window.native_handle()` inside the `with_window` body and talks to the platform itself. On Wayland the handle carries the `wl_display` and the surface. On Windows it carries the `HWND`. The handle borrows the window, so the type stops it from outliving the call, and the pointers stay valid until `with_window` returns.

The contract has four rules. Use the pointers only on the thread that runs the `with_window` body, between `wait` calls. Never destroy, release or resize an object the core owns. Create peer objects from the display or the window yourself, and destroy each one before the body returns. Dispatch stays with the core, because its loop owns the connection. An extra `wl_display_roundtrip` on the window thread between waits only flushes queued requests and dispatches pending events into the same queues, which is how a paste reads its pipe after asking for it.

[External](examples/external.rs) walks the route that remains external. It keeps a text buffer, copies and pastes through the core `clipboard` feature, asks for the text or pointer shape by hit test, lays out from `window.buffer_scale()`, and wakes an idle loop after a worker thread publishes text. It needs the manual loop, so `run` users who need a handle or a cursor shape switch to `with_window` as they already do for Escape as input.

```sh
cargo run --locked --release --features clipboard,wake --example external
```

## Embedding in a foreign window and loop

Enable `embed` to lend Risco to a window and event loop the host already owns, such as a game engine editor view, a `winit` application, or a native shell that creates its own surface. The host keeps the window, the loop and every native object. Risco dispatches nothing, blocks on nothing, and destroys nothing the host owns. There is no loop and no thread in this mode. The host asks for frames and Risco presents them, so an idle embedded view rests instead of polling. Whoever does not enable `embed` compiles none of it.

Wrap the window once, in buffer pixels, and keep it alive longer than the renderer. The mirrored fields match the `raw-window-handle` values field for field, so a host built on that crate maps them in one match with `.get()` on each `NonZeroPtr`, and no Risco dependency on the crate is needed.

```rust,ignore
use risco::{ExternalRenderer, ExternalWindow, Scene};

let window = unsafe { ExternalWindow::wayland(display, surface, [640, 360])? };
let mut renderer = ExternalRenderer::open(&window)?;
let mut scene = Scene::default();
// Per host turn: on configure or resize call renderer.resize(size),
// on damage call renderer.damage(), then present only when the
// host loop asks for a frame.
if renderer.needs_present() {
    renderer.present(&scene.composition())?;
}
drop(renderer);
drop(window);
```

On Windows the constructor is `ExternalWindow::win32(hinstance, hwnd, size)`. Both constructors are `unsafe` because raw pointers cannot prove liveness in safe code. Each rejects a null pointer or a nonpositive dimension with `InvalidWindow` and wraps nothing. The contract is that the pointers stay live on the calling thread for the whole borrow, and the surface carries no other Vulkan surface while the renderer lives.

Resizes and damage come from the host. `renderer.resize([w, h])` records buffer pixels and marks damage, and the next present rebuilds the swapchain at the new size. A zero dimension rests the window until its restore resize. Presenting at a zero size returns `InvalidWindow` without ending the session, so a restore resize resumes. `renderer.damage()` marks a repaint with no size change. `needs_present()` is true from construction and after damage or resize, false after a successful present, and false at a zero size. Presenting never focuses, raises or shows the window, so an embedded panel presents without stealing input from the host.

A host that already owns Vulkan can lend its handles instead of letting Risco create instance, device and surface. Bundle them once with `unsafe BorrowedVulkan::new(instance, physical_device, device, queue, queue_family, surface)`, where a null queue is accepted and queue 0 of the family is taken from the device. `ExternalRenderer::open_borrowed(&window, borrowed)` builds Risco swapchain and pipelines on them and destroys none of them. A device without swapchain support, or a queue family that cannot present the surface, returns `NoDevice` and creates nothing. Drop the renderer before destroying any borrowed handle. The surface must be the Vulkan face of the same host window.

[Embed](examples/embed.rs) is a minimal foreign host with its own Wayland loop, made from raw libwayland calls in the example. It presents after the first configure, rests through idle turns with no present, presents on host damage, presents after a host resize, then drops the renderer before the window and exits. The Win32 host in the same file does the same over its own message loop and is compile-checked by Windows CI, which never presents on Vulkan there.

```sh
cargo run --locked --release --features embed --example embed
```

## Pointer and keyboard input

Enable `input` for pointer motion, buttons, scrolling, physical keys and focus events. [Editor](examples/editor.rs) reads `frame.events` on each redraw. The manual loop calls `window.drain_input(&mut events)` until the queue is empty, and can drain remaining events after `Close`.

Coordinates are buffer pixels with positive Y down, matching flat layers and `Frame::size`. Wayland reports surface-local logical coordinates, and Risco scales them to buffer pixels. `Key` holds Linux evdev codes on both platforms, and physical keys from either platform translate to those values. Risco does not interpret keymaps, modifiers, keyboard repeat settings or axis frames.

Scroll values use buffer pixels, positive down and right on both platforms. Wayland multiplies the protocol value by the same buffer factor as positions. Windows defines 120 raw units as 15 logical pixels times the buffer scale and converts smaller deltas proportionally. Windows reports wheel up as positive, so vertical deltas are negated.

Committed text arrives as `InputEvent::Text(char)`, one Unicode scalar per event. Windows sends it from `WM_CHAR`. Wayland sends it from a text-input commit string, split per scalar, and also translates key presses through the compositor keymap when no input method commit has arrived, so plain typing works on a session without an input method. A commit repeating the scalar a press just produced is dropped instead of delivered twice. Composition previews are not delivered on either platform. Control scalars other than `'\r'`, `'\n'` and `'\t'` are dropped, and the physical key still arrives as its own `Key` event, so act on one form per key and not both.

`window.set_cursor(shape)` requests a pointer shape for hit tests on motion. Windows applies every shape. Wayland applies shapes through the cursor-shape protocol when the compositor offers it, and `CursorShape::Hidden` through an empty cursor. Without cursor-shape, shapes other than Hidden do nothing, and the compositor default shows instead.

The queue holds 64 events and coalesces consecutive motion. Under pressure it drops motion and scroll first. If a key or button transition cannot fit, the queue resets, and holding more than 32 keys or 32 buttons also generates `InputEvent::Reset`. Cancel active drags and clear held input on reset. `window.dropped_input()` counts drops and resets the count. Focus loss emits releases before the leave event. Keys already down at focus arrive as `InputEvent::HeldKey` state before `KeyboardEnter`, not as fresh presses.

## Draw textures

The [textures example](examples/textures.rs) uploads an RGBA image, draws it under a flat overlay and changes its colors on Space.

```sh
cargo run --locked --release --features window,textures --example textures
```

`Image::new(width, height, pixels)` copies packed straight RGBA bytes, top row first. `Image::from_vec` adopts a `Vec<u8>` without copying when capacity equals length. Excess capacity is released on adoption and that shrink can copy once, so reserve exactly for the no-copy path. Straight bytes are not premultiplied like `Offscreen` storage. Convert with `Offscreen::write_straight` first. Dimensions must be nonzero and the byte count must be exactly four per pixel. This ownership needs only the `image` feature and runs on the CPU. For a GPU texture, enable `textures` and create it once with `renderer.create_texture(&image)`. The renderer checks the device size limit. The soft CPU renderer takes the same call on the target, `target.create_texture(&image)`, with slot rules that mirror the GPU ones. See the soft renderer section above.

Add the handle to a `TexturedBatch` with `draw_image` or `draw_image_region`. Each vertex stores position, tint and UV in 24 bytes. Consecutive draws with the same texture share one draw call. Sampling is linear with clamped edges, and UV runs from (0, 0) at the top left to (1, 1) at the bottom right. Use `Layer::TexturedFlat` for blended images or `Layer::TexturedWorld` for depth testing. With the `mesh3d` feature, `Layer::TexturedWorldView(&batch, &view)` draws textured world geometry under an explicit view instead of the composition camera, like `WorldView` for plain batches. Build the geometry once and let the view move, so a spinning object costs no vertex rebuild per frame.

After editing `image.pixels_mut()`, call `renderer.update_texture(texture, &image)`. Unchanged images skip the upload. A different image returns `Error::InvalidImage`. `renderer.destroy_texture(texture)` waits for device idle and invalidates the handle. A stale or foreign handle returns `Error::InvalidTexture`.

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

For a smaller upload or a CPU-only region edit, use `image.write_rect(ImageRect::new(x, y, width, height), pixels)` for tight rows or `image.edit_rect(rect, |row| ...)` once per row. Both validate the rectangle and byte count before changing any pixel and return `Error::InvalidImage` on bad input. The image keeps the last two edited rectangles. `update_texture` uploads the smallest rectangle covering every edit since that texture's last upload, separately per texture. A texture that missed more edits than the history holds takes a full upload. Editing through `pixels_mut()` counts as the whole image. Vulkan retains up to 4 MiB of staging storage for updates, and creating a static texture leaves it unchanged.

Enable `external-image` to draw frames another producer owns, such as a video decoder or a camera, without adopting their pixels. `ExternalImage::new(width, height, stride_bytes, format, pixels)` borrows straight-alpha RGBA8 or BGRA8 rows with any stride at or past the tight row size, and `ImageLease::new(image, release)` lends the frame with a release callback that runs exactly once, on explicit `release()` or on drop, including error and panic paths. Consumers borrow the lease and never release it. On the CPU, `target.draw_external_image(&lease, dst, tint)` samples the leased rows in place with the same bilinear clamp-to-edge rule as soft textures: no slot copy and no allocation. On Vulkan, `renderer.create_external_texture(&lease)` and `renderer.update_external_texture(texture, &lease)` copy the leased rows straight into the existing staging storage, swizzling BGRA during that copy, so no owned `Image` or intermediate frame is built; the slot size is fixed at creation and the format may change between frames. The upload completes before the call returns, so the producer may reuse the frame afterwards. This is a lease plus direct upload, not DMA-BUF, D3D shared-handle or Vulkan external-memory import; a protected frame that must never become a sampleable texture stays with the platform compositor.

Enable `image-decode` for bounded image intake with no third-party decoder. `probe_image(bytes)` reads only the header and reports format and dimensions for PNG, JPEG, WebP, GIF, BMP and PPM/PGM, rejecting truncated or inconsistent headers without allocating. `decode_image(bytes, limits)` decodes uncompressed BMP and binary PPM/PGM into straight RGBA under `DecodeLimits`, which cap width, height and pixel count before any allocation. Formats that need a real codec, such as JPEG and PNG backdrops, plug in through the object-safe `ImageDecoder` trait: `decode_image_with(&decoder, bytes, limits)` checks probed dimensions against the limits before the decoder runs and validates the returned image against both, so a consumer decoder backed by a platform codec or FFmpeg inherits the same bounds for a recognized format. When `probe_image` returns `None` for an unknown format there is no probed size to check first, so the decoder itself must check its own header dimensions against the `DecodeLimits` it receives before allocating its output; the validation after it returns cannot undo an allocation it already made. Whoever enables neither feature compiles none of it.

## Compare CPU rotation

```sh
cargo run --locked --release --no-default-features --example compare
```

This Linux x86-64 benchmark needs Clang and taskset. Linux perf supplies task time, user instructions and cycles when counters are available. It builds [the Rust worker](bench/rotate.rs) with Forge and [the standalone LLVM IR worker](bench/rotate.ll) with Clang. Neither worker opens a window.

Each worker rotates 131,072 vertices 1,024 times. Input is a little-endian header with a u32 pass count and two f32 coefficients, sine then cosine. Each vertex is 16 bytes with three f32 coordinates and four color bytes. Output is only the transformed vertices.

The driver checks every output byte before timing, alternates run order on one CPU, and reports five-run medians after warmup. Wall time includes startup and file I/O. Counters come from separate runs. Memory is a snapshot as output begins. Files stay in the printed comparison directory.

## Measure Vulkan initialization

```sh
cargo run --locked --release --no-default-features --features std --example vulkan
```

This optional executable needs the system Vulkan loader. It samples memory before creating an instance, after enumerating physical devices and after opening one graphics queue on the first device. It creates no swapchain and draws no frames. Use Prism to measure the complete renderer.

## Test

[CI](.github/workflows/ci.yml) checks Ubuntu 26.04 and Windows with the pinned nightly from [rust-toolchain.toml](rust-toolchain.toml) (`nightly-2026-11-13`). The pin replaces the numeric MSRV that `Cargo.toml` used to carry. The CI jobs install it through rustup with the `clippy` and `rustfmt` components. Build with that toolchain. Install `libwayland-dev` and `libvulkan-dev` for graphics builds, plus `libfreetype-dev` for `vector-font`. The Wayland keymap translation used for text input loads the system `libxkbcommon.so.0` at runtime only when present, so it adds no build dependency. CPU-only builds need none of them. CI installs `fonts-dejavu-core`, and local font tests skip when no supported system font is present. Run the package check from a clean checkout.

Run `./tools/shaders.sh --check` with `glslc` and `spirv-tools`. It diffs the sources and checked-in artifacts against `shaders.manifest`, so a swapped or stale binary fails. It validates a fresh compilation without comparing bytes, since glslc versions differ. This leaves the working tree unchanged.

Run the same checks locally with Cargo, Bash and jq.

Forge was the project build tool until 2026-12-20. Its backend codegen measured far slower than LLVM on AVX2 paths. Identical rustc invocations except the backend showed a minimal portable `Simd<u32, 8>` AVX2 loop at 1.90x instructions, 9.20x cycles and 9.27x wall time under Forge. Product draws on the soft renderer measured depth 0.620 ms under LLVM against 2.085 ms under Forge (3.36x), flat 0.416 against 0.601, mesh-retained 1.229 against 1.575 and mesh-dynamic 1.455 against 1.981, with identical hashes. The soft-bench binary measured 687K under LLVM against 782K under Forge, while a clean Forge build finished faster (0.56 s against 1.94 s). The likely cause is the backend gate passing only asm target features without codegen target features. That limitation belonged to the pinned v0.2.3 release. The fix merged upstream in [0xtlt/forge#1668](https://github.com/0xtlt/forge/pull/1668) (commit c05fdd0) and [0xtlt/forge#1697](https://github.com/0xtlt/forge/issues/1697) was closed as completed. It awaits a release containing the fix. The cargo/LLVM switch stands on reproducibility and the measured performance above. Reevaluate Forge when a release with the fix ships. Historical Forge numbers elsewhere in this repository stay as dated records of their measurement day.

```sh
./tools/ci.sh
```

The script reads the Cargo feature graph. On Linux it checks the bare library, CPU features, the default window build and all features. On Windows it runs the CPU-safe tests without the Vulkan loader and FreeType DLLs, then the ignored Win32 window tests. Those drive a real window station and never call Vulkan, so the script supplies an aborting stub `vulkan-1.dll` just so the test process can start. That proves the Win32 window and event code on Windows and nothing about Vulkan presentation, which no CI job exercises. Windows then builds all targets with every feature, linking import stubs without loading them, so that coverage is compile-and-link only. Declare example `required-features` in `Cargo.toml`, and update the script exclusions when a feature needs a separate native runtime.

Window builds use this guide for doctests. Run the GPU and instruction checks below separately on suitable hardware.

### Drawing budgets

Normal tests run the [Prism workload](bench/budgets.rs) without a display. The first 800 by 520 frame has a budget of three Rust allocations and 64,800 requested bytes. Drawing into a reserved batch, rotating vertices, animating and changing the pause label must allocate nothing on the drawing thread. Compile-time assertions bound the sizes of `Vertex`, `Batch` and `Scene`.

On Linux x86-64 with AVX, use Valgrind Callgrind to check instruction counts. These commands keep symbols only for the test build.

```sh
cargo test --locked --release --example prism --config profile.release.strip=false -- --ignored --nocapture
```

The limits cover 32,000 rectangles, 64 rotations of 3,000 vertices, 256 animated frames and 64 pause changes. They were measured with Forge 0.2.1 (the build tool until 2026-12-20, see the dated note below) and Valgrind 3.26. Compiler changes can affect these counts. Compare both revisions with the same tools before changing a limit.

See the [Vulkan scale benchmark](bench/scale.md) for a deterministic comparison of sparse and dense edits across up to 8,192 batches.

### Budget gate

CI also runs a deterministic budget gate on every pull request. The Budgets job builds `main` and the candidate in the same job and compares frame hashes, steady-state allocations, Callgrind instruction counts, stripped binary and `.text` sizes, the no-default-features library archive, and exact upload bytes from the scale benchmark. A metric past its budget in [tools/budgets.json](tools/budgets.json) fails the check until the regression is fixed or the budget is updated in the same pull request with a justification. Wall time and resident memory never gate, because shared runners cannot reproduce them. Each merge on `main` appends its measurements to `bench/budget-history.jsonl` and updates the badge above. See the [budget gate guide](bench/budgets.md). Run it locally on Linux with `./tools/budget-check.sh --base main`.

### Miri checks

Miri covers the CPU-only paths. It needs a nightly toolchain with the `miri` component installed through rustup. The normal test suite keeps the same deterministic property tests for the batch, canvas, clipping, offscreen and text arithmetic, so the native commands above cover them without Miri.

```sh
cargo +nightly miri test --locked --no-default-features --lib
cargo +nightly miri test --locked --no-default-features --features text --lib
```

One coverage test samples 40 by 40 pixel centers for every case, which dominates an interpreted run. Under `cfg(miri)` it runs 2 cases instead of the full 400 cases the native suite runs.

Graphics paths stay outside Miri because they call native libraries. The native suite compares scalar and SIMD rotation bit for bit, except that both sides need only produce some NaN where the result is NaN.

### GPU checks

Run the GPU tests in a Wayland session on Linux. CI does not run this suite on either platform. It covers the callback loop and a five-layer composition, depth, blending, clipping, resize, layer order and draw counts. The 48-frame test reads pixels after presentation work. Vulkan requires transfer-source support. Each reused image in the retained fixture needs one 96-byte update and no new vertex buffer or command recording. A grid test changes three cells among 16,384 rectangles in one, two and 64 retained layers and checks that Vulkan copies only 288 vertex bytes per reused image. The extended checks cover partial texture updates, indexed meshes, camera changes and nested Vulkan devices. The glyph readback test requires a system font such as DejaVu Sans.

```sh
cargo test --locked --release --lib -- --ignored --test-threads=1
cargo test --locked --release --lib --all-features platform::checks -- --ignored --test-threads=1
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
cargo test --locked --release --lib --all-features platform::checks -- --ignored --test-threads=1 --skip platform::checks::textures::
cargo test --locked --release --lib --all-features platform::checks::textures:: -- --ignored --test-threads=1
```

### Vulkan timing and memory

This test draws 16,384 rectangles, records timestamps around the render pass before readback, waits for each image fence, and reports the median of 11 samples after five warmups. Queues without usable timestamps still report memory.

The allocator total counts cumulative requests per heap, including test readback buffers and excluding driver-owned swapchain images. The optional `VK_EXT_memory_budget` figures estimate current usage and budget. A discrete GPU can also expose host-visible device memory.

```sh
cargo test --locked --release --lib vulkan_gpu_timing_and_memory_evidence -- --ignored --nocapture --test-threads=1
```

## License

Risco is available under the [MIT License](./LICENSE).
