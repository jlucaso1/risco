# Vulkan scale benchmark

This benchmark asks where the three-range retained upload history in `src/platform/vulkan/frame.rs` stops paying off as object counts grow. It is an ignored test in the private `frame::scale` submodule, and it also checks an environment switch before doing any work. Normal test runs and the ignored GPU checks skip it. It needs no display and no GPU.

## Run

Run the release benchmark from the repository root.

```sh
mkdir -p target
env RISCO_SCALE_BENCH=1 forge test --locked --release --lib platform::vulkan::frame::scale::scale_benchmark -- --ignored --nocapture --test-threads=1 > target/scale-output.txt
grep -E '^(sweep|equal,|objects,)' target/scale-output.txt > target/scale.csv
```

Without `RISCO_SCALE_BENCH=1` the test returns at once and prints nothing, so the usual `--lib -- --ignored` GPU pass does not run it. The sweeps are fixed constants in the test. Every upload, the initial seed writes included, is checked against a full copy of its batch outside the timed windows, on the same live buffers that the timed cycles write. There is no separate replay.

With `RISCO_SCALE_BENCH=budget` the test runs only the eleven rows gated by [tools/budgets.json](../tools/budgets.json), which `tools/budget-check.sh` measures on both sides of a pull request. The byte columns in those rows are exact. Keep the row list in the test and the budget file in sync.

```sh
mkdir -p target
env RISCO_SCALE_BENCH=budget forge test --locked --release --lib platform::vulkan::frame::scale::scale_benchmark -- --ignored --nocapture --test-threads=1 > target/scale-budget-output.txt
```

## What it measures

Each scenario retains its batches, uploads them once to every simulated image, then repeats edit and write cycles. One simulated image receives each cycle in rotation, so an image writes several edit cycles after its previous write.

| Pattern | Edits per cycle |
|---|---|
| `idle` | None |
| `moving` | The first 6 vertices of every batch |
| `distant2` | The first 3 and last 3 vertices of every batch |
| `distant3` | The first, middle and last 3 vertices of every batch |
| `overlapping` | Ranges 0..9 and 6..15 of every batch |
| `three_rects` | Three fixed 6-vertex rectangles at global positions 0, the midpoint and the end of the whole vertex stream |
| `fullmark` | One vertex through `vertices_mut()` in every batch |

The equal sweep holds the total at 49,152 vertices and splits it across 1, 2, 4, 8, 16, 64, 256 and 1024 batches. The object sweep fixes 48 vertices per batch and grows the count to 8192 objects, which caps the simulated destinations at about 31 MB.

Output columns are build and upload nanoseconds per cycle (medians over five measured rounds after one warmup round, excluding the full-copy checks between cycles), copied bytes per cycle, full uploads per cycle, copy writes per cycle, measured peak live bytes, measured setup allocations, calculated workload bytes and destination bytes.

## Simulated work versus driver work

The write loop calls the production `Upload::write` with heap destinations. The timings cover edit marking, slot checks and the copies into those heap buffers, plus the test-only upload counter. They do not cover the fence wait in `Frame::prepare`, writes to mapped Vulkan memory, command recording, queue submission or GPU execution. Read the byte counts as exact for this decision logic, and read the times as the CPU copy loop only.

Allocation numbers come from a counting global allocator in the test module. It is active only during each scenario setup window, on the single test thread the documented command uses, and it records allocation calls and requested bytes. `peak_live_bytes_measured` is the highest requested live total seen in that window. It includes the batch outer vector and the slot vector, so it sits above the calculated workload. `workload_bytes_calculated` is a plain formula, total vertex bytes plus destination bytes, reported as calculated rather than measured.

The harness drives one `Upload` slot per batch per image directly. It does not build a production composition, so production costs outside `Upload::write`, such as layer counting and possible command recording in `Frame::prepare`, are absent.

## Reading the results

The three fixed edits cover 288 bytes. The journal retains three ranges, so even with a single batch the next image needs only those 288 bytes. A fourth distinct range evicts the oldest, and images older than the floor fall back to a full upload. With two or more batches in this sweep, no batch receives more than two distinct ranges. Each image needs only 288 bytes. Compare those rows with `idle` at the same batch count to see how much time goes into walking slots.

In `distant3`, every batch gets three edits in three distant ranges. The journal retains all three, so each image copies 144 bytes per batch instead of the whole batch, and splitting the scene cannot save any copies. More layers can also increase draw count. Run the `sparse_grid` GPU test for a separate check of the pixels, recorded draws and bytes written to mapped buffers.

The `sparse_grid` GPU test shows the same split on real Vulkan uploads. With 16,384 rectangles and three edits per frame, a reused image uploads 1,572,864 bytes with one layer and 288 bytes with two layers or 64 layers. Those GPU counts are mapped-buffer writes counted by the test checks, separate from the simulated heap copies above. Zero new recordings on a reused image does not mean no GPU draws. The recorded commands still draw. Only the recording step is skipped.

If one retained layer repeatedly collects three or more distant edits between image reuses, consider splitting it by update locality. Keep regions that change together in one batch and put independently edited regions in separate batches, within the layer budget. The split only helps when the edits land in different batches. It says nothing about frame rate, since neither measurement covers fence waits, submission, or GPU execution.
