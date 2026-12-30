# Working on Risco

Risco is a portable Rust drawing library for games and applications. Prioritize correct pixels, low CPU and GPU cost, minimal RAM use and small release binaries. Keep the core small. Callers should pay only for the capabilities they use. Verify that claim with measurements.

## Design rules

- Keep the crate free of third-party Rust dependencies. Isolate native calls in the platform backends. Keep the geometry API usable with `--no-default-features`.
- Trace the existing call path and ownership before changing it. Start with a concrete caller. [Panel](examples/panel.rs) exercises idle drawing and [Prism](examples/prism.rs) exercises animation, retention and partial edits. Check both when changing shared code. Add a workload when neither represents the problem.
- Keep the drawing core independent of the host and renderer. Use Vulkan for Wayland and Win32 windows. On macOS, use AppKit with CPU presentation by default and opt into Metal with `metal`. Keep system APIs behind target gates and optional capabilities behind features. Test the same portable examples on each backend.
- Prefer borrowed data, reusable storage and bounded metadata. Account for the cost of a new field across many batches and every swapchain image. Keep steady drawing allocation-free after warmup. Keep test counters and pixel readback out of shipping builds.
- Reproduce bugs with a focused test before fixing them. Use typed errors for recoverable failures. Validate sizes before allocation and preserve the previous batch on failure. For API changes, update callers, tests and the [public guide](README.md) together.

## Invariants worth testing

- Preserve the 16-byte vertex layout and RGBA bytes through scalar and SIMD transforms. Verify native layouts and pointer lifetimes when changing FFI. Document the safety argument for unsafe code.
- Handles follow a batch across moves. Clearing or removing tracked geometry must prevent a stale handle from editing replacement vertices. Test a rewind followed by a refill to the same length.
- Preserve layer order, projection and depth behavior. Changing a layer between flat and world space can invalidate recorded commands even when vertex counts match.
- A Vulkan image can miss edits. Wait for its fence before writing mapped memory. Fall back to a full upload when history cannot prove the image is current.
- Let idle windows block. Request animation callbacks before presentation. Keep Wayland state alive until native resources are released.

## Verification

Use Cargo from the repository root. For changes to the core or renderers, run the following checks.

```sh
cargo fmt --check
cargo clippy --locked --all-targets --no-default-features -- -D warnings
cargo clippy --locked --all-targets -- -D warnings
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo test --locked --release --all-targets --no-default-features
cargo test --locked --release --all-targets
cargo test --locked --release --all-targets --all-features
```

- For rendering changes, run the [GPU checks](docs/testing.md#gpu-checks) through [tools/graphics.sh](tools/graphics.sh). Ordinary tests skip them. After changing GLSL, run [tools/shaders.sh](tools/shaders.sh) and include the matching SPIR-V.
- For performance changes, run the [instruction and allocation checks](docs/testing.md#drawing-budgets). For rotation changes, also run the [independent LLVM comparison](docs/testing.md#compare-cpu-rotation). Report any checks you could not run and why.
- For any change that can move cost, pixels, sizes or uploads, run the deterministic [budget gate](bench/budgets.md) with `./tools/budget-check.sh --base main` on Linux. It blocks only on exact hashes, allocation counts, Callgrind instructions, binary sizes and upload bytes. Never gate on wall time, FPS or RSS. `tools/budget-check-test.sh` covers the comparison and history logic on fixtures.
- Compare identical inputs and outputs before measuring speed. Use the same build profile, device, driver, frame count and warmup. Alternate the order of runs. Report native CPU time alongside instructions, allocation counts, memory and release bytes. Distinguish submission throughput from display FPS.
- On Windows machines without the Vulkan loader DLL, run the CPU-safe tests and build all targets so the full Windows code still compiles and links. Do not silently drop that coverage. CI also runs the ignored Win32 window tests through [tools/windows-window-tests.sh](tools/windows-window-tests.sh), which supplies an aborting stub `vulkan-1.dll` so the test process can start; that proves the Win32 window/event code on a real window station, never Vulkan presentation. Do not describe Windows CI as GPU coverage: all-features there is compile-and-link only, and the GPU readback suite runs on Linux through `tools/graphics.sh`, outside CI.
- Keep existing budgets meaningful. Investigate a failing limit before changing it. Explain any revised limit with measurements, including the cost to other workloads. Reject optimizations that change output or hide a regression in startup or memory.

Write code, documentation and commit titles in English. Follow the recent Git history. Use one concise imperative title without trailers.
