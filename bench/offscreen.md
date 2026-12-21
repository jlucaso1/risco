# Offscreen benchmark

This benchmark measures two CPU paths into an `Offscreen` target. The batch modes measure the visibility cull in `Offscreen::draw_batch`. A triangle whose box stays strictly past the outermost pixel centers, or whose Z values all sit beyond one plane, returns before the f64 conversion and the color conversion. The direct modes measure `Offscreen::fill_rgb_rect`, which clips opaque integer rectangles and fills each scanline without building or rasterizing triangles. The comparison binary is `bench/offscreen.rs`, built as the `offscreen-bench` example.

## Run

```sh
cargo build --locked --release --no-default-features --example offscreen-bench
taskset -c 2 perf stat -e task-clock,cpu_core/instructions/u,cpu_core/cycles/u -- ./target/release/examples/offscreen-bench many 200
taskset -c 2 perf stat -e task-clock,cpu_core/instructions/u,cpu_core/cycles/u -- ./target/release/examples/offscreen-bench many-direct 200
```

Wrap `perf` itself with `taskset` so the counters report 100.00 percent running time. On a hybrid processor the explicit `cpu_core` events avoid mixing the two PMUs. The binary prints an FNV-1a hash over every frame and the allocation calls and bytes counted after warmup. Check that paired hashes match before comparing timings. Each frame includes a clear, the drawing calls and a hash over all pixels, so the hash pass is part of both numbers in a pair.

## Modes

| Mode | Work |
|---|---|
| `many` | 8,192 rectangles spread over 4608 by 2304 pixels into an 800 by 520 target. Most triangles sit outside the target. Drawn as a triangle batch. |
| `visible` | 1,024 rectangles that all fall inside the target. This is the regression control. Drawn as a triangle batch. |
| `tiny` | The `many` batch into an 8 by 8 target, ten times the iteration count. |
| `mixed` | Boundary rectangles, hostile coordinates, a non-finite vertex, Z crossings and full Z misses into a 64 by 48 target. |
| `resize` | The `many` batch with the target resized between frames. |
| `many-direct` | The same 8,192 rectangles as `many`, drawn with `fill_rgb_rect`. Its hash matches `many`. |
| `visible-direct` | The same 1,024 rectangles as `visible`, drawn with `fill_rgb_rect`. Its hash matches `visible`. |
| `tiny-direct` | The 8,192 rectangles of `tiny` with `fill_rgb_rect` into an 8 by 8 target, ten times the iteration count. Its hash matches `tiny`. |
| `clipped` | 2,048 pseudo-random overlapping rectangles that run off every edge, drawn as a triangle batch. |
| `clipped-direct` | The same rectangles as `clipped`, drawn with `fill_rgb_rect`. Its hash matches `clipped`. |
| `dots` | 1,024 two by two squares drawn as a triangle batch. |
| `dots-direct` | The same squares as `dots`, drawn with `fill_rgb_rect`. Its hash matches `dots`. |
| `gradient` | Eight full-width bands, each a three-stop horizontal gradient drawn as two vertex-colored quads. |
| `circles` | A 32 by 32 grid of radius 6 circles, each a 24-segment fan in one opaque color. |
| `gradient-y` | Eight full-height stripes, each a three-stop vertical gradient drawn as two vertex-colored quads. |

Direct pairs draw the same rectangles in the same order into the same size target after the same clear. Storage differs between the paths. The batch side holds packed vertices for every rectangle. The direct side holds one compact integer rectangle per call in caller owned storage, and this benchmark prepares that storage before warmup. Neither side counts geometry construction in the timed loop.

## Reading the results

Measure an unmodified base and the candidate with the same harness, the same core and alternating order. Report task-clock time, user instructions and cycles beside the allocation counts and the release size. The cull should move the `many`, `tiny` and `resize` modes and leave `visible` within noise. Reject a build whose hashes differ in any mode, including every direct pair. A direct mode that wins on wall time while spending more instructions has moved work out of the timed loop or into the hash pass and needs a closer look before it counts as a gain.
