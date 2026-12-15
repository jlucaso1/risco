# Risco

Risco is a small Rust drawing library for Linux games and applications. It draws two pixel-space layers around a 3D scene. Each nonempty layer submits one triangle batch. The renderer reuses its vertex storage across frames.

The library has no third-party Rust crates. Its native Wayland backend links to the system libraries `wayland-client`, `wayland-egl`, `EGL` and `OpenGL`. It needs xdg-shell and desktop OpenGL with a compatibility profile. The driver chooses the device. Check the renderer printed by Prism to distinguish hardware from software rendering.

## Run the examples

Use Forge with a Rust 2024 toolchain and the development libraries listed above.

```sh
forge run --release --example panel
forge run --release --example prism
```

[Panel](examples/panel.rs) draws a switch and waits for input. [Prism](examples/prism.rs) combines a rotating mesh with a 2D background and controls. Space toggles the switch or pauses the animation. Escape exits.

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

This optional executable needs the system Vulkan loader. It samples memory before creating an instance, after enumerating physical devices and after opening one graphics queue on the first device. It creates no swapchain and draws no frames. The examples use EGL and OpenGL.

## Test

```sh
forge fmt --check
forge clippy --all-targets --all-features -- -D warnings
forge test --locked --all-targets
forge test --locked --no-default-features
```

Run the pixel readback test in a Wayland session with EGL. It verifies depth ordering, the overlay and a compositor frame callback.

```sh
forge test --locked --release --lib -- --ignored
```
