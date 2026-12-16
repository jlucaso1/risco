# Offscreen culling benchmark

This benchmark measures the visibility cull in `Offscreen::draw_batch`. A triangle whose box stays strictly past the outermost pixel centers, or whose Z values all sit beyond one plane, returns before the f64 conversion and the color conversion. The comparison binary is `bench/offscreen.rs`, built as the `offscreen-bench` example.

## Run

```sh
forge build --locked --release --no-default-features --example offscreen-bench
taskset -c 2 perf stat -e task-clock,cpu_core/instructions/u,cpu_core/cycles/u -- ./target/release/examples/offscreen-bench many 200
```

Wrap `perf` itself with `taskset` so the counters report 100.00 percent running time. On a hybrid processor the explicit `cpu_core` events avoid mixing the two PMUs. The binary prints an FNV-1a hash over every frame and the allocation calls and bytes counted after warmup. Check that the frame hashes match before comparing timings.

## Modes

| Mode | Work |
|---|---|
| `many` | 8,192 rectangles spread over 4608 by 2304 pixels into an 800 by 520 target. Most triangles sit outside the target. |
| `visible` | 1,024 rectangles that all fall inside the target. This is the regression control. |
| `tiny` | The `many` batch into an 8 by 8 target, ten times the iteration count. |
| `mixed` | Boundary rectangles, hostile coordinates, a non-finite vertex, Z crossings and full Z misses into a 64 by 48 target. |
| `resize` | The `many` batch with the target resized between frames. |

## Reading the results

Measure an unmodified base and the candidate with the same harness, the same core and alternating order. Report task-clock time, user instructions and cycles beside the allocation counts and the release size. The cull should move the `many`, `tiny` and `resize` modes and leave `visible` within noise. Reject a build whose hashes differ in any mode.
