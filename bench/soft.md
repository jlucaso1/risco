# Soft benchmark

This benchmark measures the `soft` feature paths in `Offscreen`. The
binary is `bench/soft.rs`, built as the `soft-bench` example. It needs
the pinned nightly and the `soft`, `mesh3d`, `std` and `textures`
features (the thread-count switches need `std`, and the textured mode
needs texture slots).

## Run

```sh
cargo build --locked --release --no-default-features --features soft,mesh3d,std,textures --example soft-bench
taskset -c 2 ./target/release/examples/soft-bench ui 200
taskset -c 2 ./target/release/examples/soft-bench mesh-retained 200
taskset -c 2-3 ./target/release/examples/soft-bench mesh-retained 200 2
taskset -c 2 ./target/release/examples/soft-bench textured 200
```

The optional third argument sets the strip thread count (1 is the
single-thread path). Hashes must match for every count, byte for
byte.

The binary warms up for 20 frames, resets the allocation counter,
then times the requested frames. It prints total milliseconds per
frame (clear, draw and the per-frame FNV-1a hash over all pixels),
draw-only milliseconds per frame (clear and draw, plus mesh
expansion in `mesh-dynamic`, excluding the hash pass), the hash and
the allocation calls and bytes counted after warmup. Compare
draw-only numbers against a software Vulkan device timed by submit
and fence wait, which carries no readback in its loop. Run each mode
at least twice and alternate order when comparing builds. Check that
hashes match between soft builds and across thread counts before
comparing timings. A hash change between soft builds, or between
thread counts of one build, is a correctness failure, not a tuning
result. Do not compare a soft hash against the scalar renderer.
Soft output can differ from scalar by one byte step per channel, so
the hashes will differ without either build being wrong. The bench
needs the `soft` feature, and a no-soft build of it cannot draw the
world modes at all, since the scalar renderer rejects world layers.
The scalar reference for every mode is the in-crate unit tests,
which draw the same decks through the scalar path by disabling the
SIMD dispatch and compare bytes within one step per channel.
Compare soft-bench hashes across soft builds and thread counts to
catch regressions between soft revisions.

## Modes

| Mode | Work |
|---|---|
| `ui` | 1,024 opaque rectangles inside the target, drawn as one flat batch. The rect-span path draws these in both builds. |
| `flat` | A 20 by 13 grid of vertex-colored 40 pixel triangles. General triangles with no rect or uniform shortcut. |
| `grad` | Eight full-width three-stop horizontal gradient bands as vertex-colored quads. |
| `mesh-dynamic` | A sphere of about 1,700 triangles re-expanded from its mesh with a rotating transform every frame, then drawn as a world layer. Expansion time is inside the measurement. |
| `mesh-retained` | The same sphere expanded once, retained, and drawn as a world layer every frame. After the first frame the plan stream replays. |
| `depth` | Eight opaque quads at increasing eye distances, retained and drawn nearest first. The nearest spans the view and later quads shrink under perspective. Every later fragment at a covered pixel fails the depth test. |
| `fallback` | Flat triangles the plan guards reject or the scalar paths own: shared-color translucent, Z-crossing, and subpixel-width steep gradients. |
| `textured` | A 32 by 26 grid of 25 by 20 tiles, each sampling a 16 by 16 texel sub-rectangle of a 256 by 256 atlas at a rotating tint, plus one tilted textured world quad over the center. Textured layers draw on the calling thread in every thread count, so the hash must still match across counts. |

Frames are 800 by 520 unless a mode says otherwise. The default
thread count is 1. Compare against a software Vulkan device (llvmpipe)
with the same frame size and draw state when you need a GPU-side
reference. State the ICD, its thread count environment and the CPU
beside any ratio. Ratios measured on a shared machine describe that
machine only.
