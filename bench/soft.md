# Soft benchmark

This benchmark measures the `soft` feature paths in `Offscreen`. The
binary is `bench/soft.rs`, built as the `soft-bench` example. It needs
the pinned nightly and both the `soft` and `mesh3d` features.

## Run

```sh
forge build --locked --release --no-default-features --features soft,mesh3d --example soft-bench
taskset -c 2 ./target/release/examples/soft-bench ui 200
taskset -c 2 ./target/release/examples/soft-bench mesh-retained 200
```

The binary warms up for 20 frames, resets the allocation counter,
then times the requested frames including the per-frame FNV-1a hash
over all pixels. It prints milliseconds per frame, the hash and the
allocation calls and bytes counted after warmup. Run each mode at
least twice and alternate order when comparing builds. Check that
hashes match between builds before comparing timings. A hash change
against the scalar build is a correctness failure, not a tuning
result. The unit tests in `src/offscreen.rs` pin soft against scalar
byte equality per lane width.

## Modes

| Mode | Work |
|---|---|
| `ui` | 1,024 opaque rectangles inside the target, drawn as one flat batch. The rect-span path draws these in both builds. |
| `flat` | A 20 by 13 grid of vertex-colored 40 pixel triangles. General triangles with no rect or uniform shortcut. |
| `grad` | Eight full-width three-stop horizontal gradient bands as vertex-colored quads. |
| `mesh-dynamic` | A sphere of about 1,700 triangles re-expanded from its mesh with a rotating transform every frame, then drawn as a world layer. Expansion time is inside the measurement. |
| `mesh-retained` | The same sphere expanded once, retained, and drawn as a world layer every frame. After the first frame the plan stream replays. |

Frames are 800 by 520 unless a mode says otherwise. CPU time here is
single-threaded. Compare against a software Vulkan device (llvmpipe)
with the same frame size and draw state when you need a GPU-side
reference. State the ICD, its thread count environment and the CPU
beside any ratio. Ratios measured on a shared machine describe that
machine only.
