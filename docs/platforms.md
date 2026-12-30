# Platforms and features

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

The defaults are `std` and `window`. Enable `input` for event delivery. On macOS choose `metal` for native GPU drawing or `soft` for CPU depth and textures. Core features are `std`, `window`, `input`, `textures`, `image`, `text`, `vector`, `paint` (gradients included), `mesh3d`, `soft` and `soft-present`. Advanced opt-ins include `ime`, `gestures`, `clipboard-image`, `vector-font` (native FreeType), `text-layout`, `font-provider`, `font-atlas`, `soft-executor`, `vulkan-damage`, `wake`, `embed`, `blend`, `blend-gpu`, `mask`, `color-space`, `tiles`, `pixel`, `clipboard`, `external-image` and `image-decode`. `textures`, `font-atlas` and `vector-font` no longer force `window`: a headless CPU build names `--no-default-features --features soft,textures` and compiles no window or Vulkan code, and `image` alone is plain CPU pixel ownership. Callers compile only what they name.

On Linux and Windows, migrating a windowed build from OpenGL requires the system Vulkan loader. The `Error` variants `EglUnavailable`, `UnsupportedProfile`, `ContextCreation` and `DrawFailed` were removed, and `tools/compact.sh` takes no backend argument.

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

For macOS, use the feature selections above for scenes with world geometry or textures. Use Cargo with the pinned `nightly-2026-11-13` toolchain from [rust-toolchain.toml](../rust-toolchain.toml) and the development libraries listed above.

```sh
cargo run --release --example panel
cargo run --release --example prism
cargo run --release --features input --example editor
cargo run --release --features input,text --example timeline
```

[Panel](../examples/panel.rs) draws a switch and waits for input. [Prism](../examples/prism.rs) combines a rotating mesh with a 2D background and controls. Space toggles the switch or pauses the animation, and Escape exits. [Editor](../examples/editor.rs) keeps shapes in a retained batch. Drag to move, click empty space to deselect, right-click or press R to cycle color, scroll or use arrow keys to resize and move, Tab cycles selection, Enter duplicates, and Delete removes.

[Timeline](../examples/timeline.rs) shows a scrollable grid of 8,192 cells in four retained batches for panels, visible cells, selection and text. Click or drag to select a cell and use the wheel to scroll. Arrow keys, Tab, Home and End bring the selection into view. Space and Enter cycle values, and keys 1 to 4 set a value directly.

[Window](../examples/window.rs) is a borderless window with a custom title bar. Drag the bar to move, drag an edge to resize, right-click the bar for the compositor menu, and use its buttons to minimize, maximize or close. F9 toggles server decorations, F11 toggles fullscreen and Escape exits.

[Vkcube](../examples/vkcube.rs) redraws the Khronos vkcube demo (the `vkcube` shipped by Linux distributions next to Mesa and the Vulkan loader) through Risco. It uses the same cube geometry, UVs and LunarG texture, the same eye at (0, 3, 5) looking at the origin, the same 0.2 grey clear color and the same spin. The cube turns by its spin angle on every presented frame (4 degrees at startup). Releasing Left or Right adjusts that angle by 0.2 degrees, releasing Space pauses, releasing Escape quits, and a left button press starts a window drag, all as in vkcube. `--width`, `--height` and `--c` mirror the vkcube options. `--unlocked` opens the window with `Pacing::Unlocked`, so the cube keeps presenting ahead of the refresh rate instead of resting on the compositor frame callback. Without it the pacing is the compositor's, as before. The cube geometry is built once and the eye orbits it through `Layer::TexturedWorldView`, so each frame rewrites only the per-face tints. Two parts differ because the public API stops there. Risco projects with focal 2 where vkcube uses 45 degrees (focal 2.414), so the cube is scaled by 1.2071 to keep its angular size at the same eye distance, which changes perspective relief slightly. Risco samples UNORM textures with no sRGB decode or encode stage, so the per-face tint carries vkcube's linear-to-sRGB encode of the light, which factors over the texel product and lands within a few bytes of the vkcube shader. Filtering also happens in gamma space here and in linear space there.

```sh
cargo run --locked --release --features app --example vkcube
cargo run --locked --release --features app --example vkcube -- --width 800 --height 600 --c 600
```

## Vulkan

The renderer picks the first device in loader order with a graphics queue that can present, a UNORM surface format, D16 depth and coherent host-visible memory. It prefers mailbox presentation with one image above the minimum when available and falls back to FIFO. Each swapchain image carries its own command buffer, fence and semaphores, so frames overlap up to the image count. Animation pacing under the default `Pacing::Compositor` comes from the compositor frame callback: a frame request completes on its callback, so a continuous loop presents one frame per refresh period while the async present queue still overlaps submission with execution, and a callback the compositor drops fails open after a grace period. A window opened with `Pacing::Unlocked` in its `WindowOptions` drops the callback itself instead, completes each request on the next presented frame, and prefers mailbox with immediate presentation as the fallback when mailbox is unavailable, so the loop runs ahead of refresh at swapchain pace. Immediate presentation can tear, frames the compositor does not show are discarded, and CPU and GPU cost rise with the extra presents.

Each swapchain image owns a mapped vertex buffer and uploads a retained batch in full the first time it uses it. After that, each image tracks the revision it received, skips unchanged batches and copies only the edited ranges its journal still covers. An image that missed more history gets a full upload.

A world draw with alpha 255 at every vertex uses a blend-disabled pipeline with the same depth test and write. The pixels match source-over at alpha one without the framebuffer read-modify-write. A translucent world batch or mesh keeps blending as a whole. Flat, backdrop and textured layers always blend, because texel alpha is known only when the draw runs. These pipelines build on first use.

`Layer::Backdrop(&batch)` draws a pixel-space batch like `Layer::Flat` but depth-tests at the far plane and writes no depth. Vertex Z is ignored. Placed after opaque world layers, it fills only the pixels they left uncovered. Place it before translucent world layers that should blend over it, because those layers write depth and would occlude a backdrop drawn after them. World geometry exactly at the far plane does not occlude a backdrop. On `Offscreen`, which has no depth, a backdrop draws in array order like `Flat`. Sunward draws its sky this way.

Recording is per swapchain image and is reused only while the draw key stays compatible in layers, bindings, clear color and camera. A nonempty `WorldView` or `TexturedWorldView` layer and indexed layers below the instancing threshold record again each frame because their matrices are pushed as constants. Resizing rebuilds the swapchain. Readback buffers exist only in test builds.

The checked-in SPIR-V files let ordinary builds run without a shader compiler. After editing the GLSL sources in `src/platform/vulkan`, run `./tools/shaders.sh` with `glslc` and `spirv-val` installed. This updates `shaders.manifest` too.

## Compact example builds

On Linux x86-64 with glibc, [compact.sh](../tools/compact.sh) splits debug information into separate files. It needs the pinned nightly toolchain with `rust-src`, plus `jq`, `llvm-objcopy` and the [native development libraries](testing.md#test). The first build recompiles the standard library. The script builds every executable example to `target/compact/`.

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

## Metal in an external host

Enable `metal-host` without the default features when an application
already controls a CAMetalLayer. The host owns the event loop and keeps
the layer attached. Construct a `MetalTarget` on the main thread, then
lend it exclusively to `MetalRenderer::open`. For empty, flat and textured
flat layers, `MetalRenderer::open_flat` skips the depth texture, depth
states and mesh pipeline. A depth-tested layer returns `InvalidGeometry`
before drawable acquisition and leaves the renderer usable.

Pass the backing size,
scale and borrowed composition to each `present`. If the layer has no
drawable, `present` returns `Error::DrawableUnavailable`. Keep the frame
pending and retry on the next display update. Call `finish` before ending
the session to catch asynchronous failures. Device loss ends the session
even when a texture update or `finish` detects it first.

A native Apple build links Metal directly. For a portable executable,
the host loads AppKit, QuartzCore, Metal and libobjc, then supplies
process-lifetime addresses for `objc_getClass`, `sel_registerName`,
`objc_msgSend`, `objc_autoreleasePoolPush`, `objc_autoreleasePoolPop` and
`MTLCreateSystemDefaultDevice`. The resolver must use the Apple C ABI.
The first complete table remains installed for the process. Call this
path only when running on macOS. A host can enable `vulkan-host` in the
same binary for Windows and Linux.
