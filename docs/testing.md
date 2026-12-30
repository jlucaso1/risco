# Performance and testing

## Compare CPU rotation

```sh
cargo run --locked --release --no-default-features --example compare
```

This Linux x86-64 benchmark needs Clang and taskset. Linux perf supplies task time, user instructions and cycles when counters are available. It builds [the Rust worker](../bench/rotate.rs) with Forge and [the standalone LLVM IR worker](../bench/rotate.ll) with Clang. Neither worker opens a window.

Each worker rotates 131,072 vertices 1,024 times. Input is a little-endian header with a u32 pass count and two f32 coefficients, sine then cosine. Each vertex is 16 bytes with three f32 coordinates and four color bytes. Output is only the transformed vertices.

The driver checks every output byte before timing, alternates run order on one CPU, and reports five-run medians after warmup. Wall time includes startup and file I/O. Counters come from separate runs. Memory is a snapshot as output begins. Files stay in the printed comparison directory.

## Measure Vulkan initialization

```sh
cargo run --locked --release --no-default-features --features std --example vulkan
```

This optional executable needs the system Vulkan loader. It samples memory before creating an instance, after enumerating physical devices and after opening one graphics queue on the first device. It creates no swapchain and draws no frames. Use Prism to measure the complete renderer.

## Test

The [AppKit workflow](../.github/workflows/macos.yml) checks the Intel build and runs native examples and a signed bundle on macOS. The [window check](../tools/appkit-check.rs) reads back a 2× CPU image, hides and restores the application, and invokes menu actions without clipboard support. It checks scaling even on a 1× display. Metal runs when the runner has a device. The [portable host workflow](../.github/workflows/portable-host.yml) separately tests CPU and Metal in a universal executable on Apple silicon.

[CI](../.github/workflows/ci.yml) checks Ubuntu 26.04 and Windows with the pinned nightly from [rust-toolchain.toml](../rust-toolchain.toml) (`nightly-2026-11-13`). The pin replaces the numeric MSRV that `Cargo.toml` used to carry. The CI jobs install it through rustup with the `clippy` and `rustfmt` components. Build with that toolchain. Install `libwayland-dev` and `libvulkan-dev` for graphics builds, plus `libfreetype-dev` for `vector-font`. The Wayland keymap translation used for text input loads the system `libxkbcommon.so.0` at runtime only when present, so it adds no build dependency. CPU-only builds need none of them. CI installs `fonts-dejavu-core`, and local font tests skip when no supported system font is present. Run the package check from a clean checkout.

Run `./tools/shaders.sh --check` with `glslc` and `spirv-tools`. It diffs the sources and checked-in artifacts against `shaders.manifest`, so a swapped or stale binary fails. It validates a fresh compilation without comparing bytes, since glslc versions differ. This leaves the working tree unchanged.

Run the same checks locally with Cargo, Bash and jq.

Forge was the project build tool until 2026-12-20. Its backend codegen measured far slower than LLVM on AVX2 paths. Identical rustc invocations except the backend showed a minimal portable `Simd<u32, 8>` AVX2 loop at 1.90x instructions, 9.20x cycles and 9.27x wall time under Forge. Product draws on the soft renderer measured depth 0.620 ms under LLVM against 2.085 ms under Forge (3.36x), flat 0.416 against 0.601, mesh-retained 1.229 against 1.575 and mesh-dynamic 1.455 against 1.981, with identical hashes. The soft-bench binary measured 687K under LLVM against 782K under Forge, while a clean Forge build finished faster (0.56 s against 1.94 s). The likely cause is the backend gate passing only asm target features without codegen target features. That limitation belonged to the pinned v0.2.3 release. The fix merged upstream in [0xtlt/forge#1668](https://github.com/0xtlt/forge/pull/1668) (commit c05fdd0) and [0xtlt/forge#1697](https://github.com/0xtlt/forge/issues/1697) was closed as completed. It awaits a release containing the fix. The cargo/LLVM switch stands on reproducibility and the measured performance above. Reevaluate Forge when a release with the fix ships. Historical Forge numbers elsewhere in this repository stay as dated records of their measurement day.

```sh
./tools/ci.sh
```

The script reads the Cargo feature graph. On Linux it checks the bare library, CPU features, the default window build and all features. On Windows it runs the CPU-safe tests without the Vulkan loader and FreeType DLLs, then the ignored Win32 window tests. Those drive a real window station and never call Vulkan, so the script supplies an aborting stub `vulkan-1.dll` just so the test process can start. That proves the Win32 window and event code on Windows and nothing about Vulkan presentation, which no CI job exercises. Windows then builds all targets with every feature, linking import stubs without loading them, so that coverage is compile-and-link only. Declare example `required-features` in `Cargo.toml`, and update the script exclusions when a feature needs a separate native runtime.

Window builds use this guide for doctests. Run the GPU and instruction checks below separately on suitable hardware.

### Drawing budgets

Normal tests run the [Prism workload](../bench/budgets.rs) without a display. The first 800 by 520 frame has a budget of three Rust allocations and 64,800 requested bytes. Drawing into a reserved batch, rotating vertices, animating and changing the pause label must allocate nothing on the drawing thread. Compile-time assertions bound the sizes of `Vertex`, `Batch` and `Scene`.

On Linux x86-64 with AVX, use Valgrind Callgrind to check instruction counts. These commands keep symbols only for the test build.

```sh
cargo test --locked --release --example prism --config profile.release.strip=false -- --ignored --nocapture
```

The limits cover 32,000 rectangles, 64 rotations of 3,000 vertices, 256 animated frames and 64 pause changes. They were measured with Forge 0.2.1 (the build tool until 2026-12-20, see the dated note below) and Valgrind 3.26. Compiler changes can affect these counts. Compare both revisions with the same tools before changing a limit.

See the [Vulkan scale benchmark](../bench/scale.md) for a deterministic comparison of sparse and dense edits across up to 8,192 batches.

### Budget gate

CI also runs a deterministic budget gate on every pull request. The Budgets job builds `main` and the candidate in the same job and compares frame hashes, steady-state allocations, Callgrind instruction counts, stripped binary and `.text` sizes, the no-default-features library archive, and exact upload bytes from the scale benchmark. A metric past its budget in [tools/budgets.json](../tools/budgets.json) fails the check until the regression is fixed or the budget is updated in the same pull request with a justification. Wall time and resident memory never gate, because shared runners cannot reproduce them. Each merge on `main` appends its measurements to `bench/budget-history.jsonl` and updates the badge above. See the [budget gate guide](../bench/budgets.md). Run it locally on Linux with `./tools/budget-check.sh --base main`.

### Miri checks

Miri covers the CPU-only paths. It needs a nightly toolchain with the `miri` component installed through rustup. The normal test suite keeps the same deterministic property tests for the batch, canvas, clipping, offscreen and text arithmetic, so the native commands above cover them without Miri.

```sh
cargo +nightly miri test --locked --no-default-features --lib
cargo +nightly miri test --locked --no-default-features --features text --lib
```

One coverage test samples 40 by 40 pixel centers for every case, which dominates an interpreted run. Under `cfg(miri)` it runs 2 cases instead of the full 400 cases the native suite runs.

Graphics paths stay outside Miri because they call native libraries. The native suite compares scalar and SIMD rotation bit for bit, except that both sides need only produce some NaN where the result is NaN.

### GPU checks

Run the GPU tests in a Wayland session on Linux. The native AppKit check uses the same reference scene on Metal. Run the full Vulkan suite here under a private compositor. It covers the callback loop and a five-layer composition, depth, blending, clipping, resize, layer order and draw counts. The 48-frame test reads pixels after presentation work. Vulkan requires transfer-source support. Each reused image in the retained fixture needs one 96-byte update and no new vertex buffer or command recording. A grid test changes three cells among 16,384 rectangles in one, two and 64 retained layers and checks that Vulkan copies only 288 vertex bytes per reused image. The extended checks cover partial texture updates, indexed meshes, camera changes and nested Vulkan devices. The glyph readback test requires a system font such as DejaVu Sans.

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

For per-phase Vulkan timing, use the opt-in profile in [bench/frame-profile.md](../bench/frame-profile.md). It runs only with `RISCO_FRAME_PROFILE=1` and splits acquire, fence, prepare, record, submit and present for one retained grid workload.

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
