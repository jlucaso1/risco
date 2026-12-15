# Risco

Risco is a small Rust drawing library for Linux games and applications. It draws two pixel-space layers around a 3D scene. Each nonempty layer submits one triangle batch. The renderer reuses its vertex storage across frames.

Risco uses no third-party Rust crates. Both renderers use native Wayland, xdg-shell and the system `wayland-client` library. OpenGL is the default. It uses `wayland-egl`, `EGL` and desktop `OpenGL` with a compatibility profile. Enable `vulkan` to link the system Vulkan loader instead. Prism prints the active backend and renderer.

## Run the examples

Use Forge with a Rust 2024 toolchain and the development libraries listed above.

```sh
forge run --release --example panel
forge run --release --example prism
```

[Panel](examples/panel.rs) draws a switch and waits for input. [Prism](examples/prism.rs) combines a rotating mesh with a 2D background and controls. Space toggles the switch or pauses the animation. Escape exits.

## Vulkan

```sh
forge run --locked --release --features vulkan --example prism
forge run --locked --release --features vulkan --example panel
```

Both builds use the same scene, camera, input and Wayland event loop. The Vulkan backend targets 64-bit Linux with a graphics queue that can present to Wayland. It selects the first compatible device in loader order. It needs a UNORM surface format, D16 depth and coherent host-visible memory for vertex uploads. The renderer prefers mailbox presentation with one image above the surface minimum when available. FIFO is the fallback. The compositor schedules animation through frame callbacks.

Each swapchain image owns a mapped vertex buffer, a command buffer and synchronization objects. Risco updates the vertices on each draw. It reuses recorded commands while the layer counts, clear color, camera and buffer binding stay the same. A resize rebuilds the swapchain. Readback buffers exist only in test builds.

The checked-in SPIR-V files let ordinary builds run without a shader compiler. After editing the GLSL sources in `src/linux/vulkan`, run `./tools/shaders.sh` with `glslc` and `spirv-val` installed.

## Compact example builds

On Linux x86-64 with glibc, the optional [compact build](tools/compact.sh) keeps debug information in separate files. It needs Forge with the `nightly-2026-11-13` backend, the matching `rust-src` component and `llvm-objcopy`. The first build recompiles the standard library. The regular release build keeps its existing toolchain and settings.

```sh
./tools/compact.sh
./target/compact/prism
./tools/compact.sh vulkan
./target/compact/vulkan/prism
```

Ship the executable and archive its matching `.debug` file. The compact build prints addresses in panic backtraces. For source locations, put the matching file beside the executable and open the executable and core dump in GDB. Keep both files from the same build, since rebuilding can change addresses.

## Driver selection on hybrid Linux systems

A system with several EGL vendors may map multiple drivers before selecting a GPU. If Prism already reports a Mesa hardware renderer, compare it with the following per-process setting on a GLVND installation with that manifest.

```sh
env __EGL_VENDOR_LIBRARY_FILENAMES=/usr/share/glvnd/egl_vendor.d/50_mesa.json forge run --locked --release --example prism
```

Check the renderer name again. Omit the setting if the file is absent, the GPU changes or the renderer falls back to software. This setting excludes other EGL vendors for that process. Risco leaves vendor selection to the system. Measure CPU time alongside memory, since a smaller resident set can still cost more CPU per frame.

For a controlled comparison on Intel, check that the Intel Vulkan manifest exists and that both programs report the same physical GPU. The following command limits Vulkan enumeration to that driver for one run. Omit the override for normal device selection.

```sh
env VK_DRIVER_FILES=/usr/share/vulkan/icd.d/intel_icd.json forge run --locked --release --features vulkan --example prism
```

## Draw a frame

```rust
use risco::{Control, run};

fn main() -> Result<(), &'static str> {
    run(c"Rectangle", [420, 240], |frame, scene| {
        let [w, h] = frame.size;
        scene.clear = [9, 16, 33, 255];
        scene.overlay.rect(w / 2. - 40., h / 2. - 20., 80., 40., [87, 248, 206, 255]);
        Control::Wait
    })
}
```

The callback rebuilds the batches each frame. When the triangle count is known, call `batch.reserve_triangles(count)` before drawing. Each rectangle and quad uses two triangles. The next frame reuses that capacity.

Colors are RGBA bytes. The background and overlay use a top-left origin with positive Y down. The world uses Y up, a perspective camera looking toward negative Z and depth testing for opaque triangles. Camera pitch is in degrees. `RotationY::radians` takes radians.

Return `Control::Animate` to request a compositor frame, `Control::Wait` to redraw on input or configuration changes, or `Control::Exit` to leave the loop. The current keyboard interface covers Space and Escape.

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

This optional executable needs the system Vulkan loader. It samples memory before creating an instance, after enumerating physical devices and after opening one graphics queue on the first device. It creates no swapchain and draws no frames. Use Prism with `--features vulkan` to measure the complete renderer.

## Test

```sh
forge fmt --check
forge clippy --all-targets --all-features -- -D warnings
forge test --locked --all-targets
forge test --locked --all-targets --features vulkan
forge test --locked --no-default-features
```

Run the pixel readback tests in a Wayland session. They cover depth ordering, blending and frame callbacks. The Vulkan test also recreates the swapchain and requires transfer-source support on the surface.

```sh
forge test --locked --release --lib -- --ignored
forge test --locked --release --lib --features vulkan -- --ignored
```
