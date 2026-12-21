# Budget gate

Every pull request is measured against `main` in the same CI job, with the same pinned nightly toolchain. A regression past the budget in [tools/budgets.json](../tools/budgets.json) fails the Budgets check. The only ways past a failure are to fix the regression or to update the budget in the same pull request with a written justification of what the cost buys. Silence is not an option.

The gate blocks only on deterministic metrics. Each workload runs twice per side and the script exits with an error if the two runs differ in any value. Wall time, frames per second and resident memory never gate, because a shared runner cannot reproduce them. The manual timing protocols in [offscreen.md](offscreen.md), [scale.md](scale.md) and the README GPU checks still govern investigations. The gate makes sure those investigations happen when the numbers move.

## Run it locally

Linux only. The script needs Cargo on the pinned nightly, `jq`, `valgrind`, `readelf` and Git.

```sh
./tools/budget-check.sh --base main
```

The base ref defaults to `main`. The candidate is the current tree, committed or not. Output lands in `target/budgets/`.

- `measurements.json` holds every absolute value for both sides.
- `report.json` holds one row per metric with the verdict.
- `report.md` is the same report as a table.

Exit codes are 0 for `ok` and `attention`, 1 for `exceeded`, and 2 for a script failure such as a nondeterministic repeat run or a missing tool.

To check only the comparison logic against a measurements file, without building anything, run the compare mode. `tools/budget-check-test.sh` covers that mode plus the history script on fixtures, and `tools/ci.sh` runs it.

```sh
./tools/budget-check.sh --compare-only target/budgets/measurements.json
./tools/budget-check-test.sh
```

## What is measured

| Metric | Source | Budget form |
|---|---|---|
| Frame hash per offscreen mode | `offscreen-bench` FNV-1a over every frame | Equal to base, or a declared exemption |
| Allocations after warmup | `offscreen-bench` counting allocator | At most the configured calls and bytes, currently zero |
| Instructions per offscreen mode | Callgrind total over the whole binary | Paired percent and absolute delta over base |
| Binary and `.text` bytes | `panel`, `prism`, `sunward`, `offscreen-bench` release builds | Paired percent and absolute delta over base |
| Library archive bytes | No-default-features `librisco.rlib` | Paired percent and absolute delta over base |
| Upload bytes, full uploads and copy writes per frame | Scale benchmark rows through production `Upload::write`, no GPU | Exact values per row |

Instructions and sizes use paired budgets because absolute values depend on the machine architecture and the exact toolchain. The same job builds base and candidate, so the delta is the signal. Upload bytes and allocation counts are exact logic values, so their budgets are absolute. The allocation budget is zero today because every measured mode already runs at zero after warmup.

Offscreen modes are `many`, `visible`, `tiny`, `mixed`, `resize`, `clipped`, `dots`, `gradient`, `circles` and `gradient-y`. Instruction counts cover `many`, `visible`, `clipped`, `dots`, `gradient`, `circles` and `gradient-y`, which are the modes whose cost matters. `mixed` is a correctness deck with hostile geometry, so it contributes hash and allocation rows only.

Both sides build at one scratch path, sequentially, with a clean tree and `CARGO_INCREMENTAL=0` each time. Build path and leftover target state must not move a size or an instruction count. Upload rows come from the scale benchmark `budget` subset. A base older than that subset prints no rows, so the script falls back to the full sweep and filters the same rows from it.

## Update a budget

The owner of `tools/budgets.json` is the Risco maintainers. Each field has a different update rule.

- Instructions and sizes. Raise `block_pct`, `attention_pct` or `min_delta` only with measurements from the failing pull request in the PR body. State the paired delta, what bought the cost, and why the cheaper design was rejected.
- Allocations. Raise `max_calls` or `max_bytes` only when the new allocation is structural, and record which mode allocates and why warmup cannot absorb it.
- Upload rows. The eleven rows in the budget file must match `BUDGET_ROWS` in `src/platform/vulkan/frame/scale.rs`. Change both in the same PR, with the new byte counts derived from the journal logic, not only observed. The gate checks the candidate against these declared values. It does not also require the values to stay equal to the base, so a deliberate upload change with an updated budget passes on the budget alone.
- Pixel changes. A hash mismatch fails until `accepted_pixel_changes` carries one entry per affected mode with `fnv`, `cg_fnv` and a non-empty `reason`. Get the new hashes from a failing report. An entry without a reason never applies.

A budget change merged without the matching justification in the PR body is a review failure, even when the check goes green. Tighten limits when the history shows room. A limit that flakes is a defect in the gate, and the fix is to widen that limit with evidence, never to retry until it passes.

## What is not gated

Wall-clock frame time and FPS are excluded. They vary between runs on the same machine by more than the budgets in this file, so any threshold on them would flake. Instruction counts carry the performance signal instead.

Resident memory is excluded for the same reason. Page counts depend on the loader, the address space layout and neighboring load. Allocation calls and bytes, upload bytes and archive sizes cover the memory side deterministically.

Sunward replay timing is excluded. It needs a window and a Vulkan device, and its buckets are wall times. Its state checksum stays a correctness property of the replay test itself. GPU upload counters in the platform checks also stay outside this gate because they need a display and a device. The scale benchmark covers the same journal logic through heap destinations with exact byte counts.

Known limits. Scenes outside the measured decks, such as editor, timeline and Sunward interaction paths, are not covered. Their binary sizes are measured, but their instruction counts are not. The gate scripts and budgets are part of the pull request diff, so weakening them takes a visible change that review must reject. History recording starts with the first push to `main` after this gate merges. Until that push runs, the badge reads `collecting`.

## How CI reports it

The Budgets job runs in parallel with the CI job. Both sides compile fresh with plain Cargo on the pinned nightly, so the pair stays comparable. Until 2026-12-20 the project built through Forge, and a restored Forge store unit entering only one side of the pair used to move sizes and instruction counts on identical code. Forge backend compiles also diverged between sides on CI runners even with `--no-store`. That history is why the gate compiles fresh on both sides instead of restoring any build cache. The report appears in the job summary on the Checks tab and as a workflow artifact. No pull request comment is posted.

On a push to `main`, the Budget history job appends the merge measurement to `bench/budget-history.jsonl`, regenerates `bench/budget-history.md` and `bench/budget-badge.json`, and commits all three with a `[skip ci]` message. The README badge reads the JSON file. When the drift from the first recorded entry for an architecture passes the `drift` limits in the budget file, the job updates a single bot-owned `Budget drift detected` issue and creates it if needed. When every metric is back within the limits, the job closes that issue with a comment citing the latest history entry. If drift passes the limits again, the job reopens the same issue instead of creating a second one. A rerun with an unchanged drift table adds no comment. Drift never blocks a pull request retroactively. It exists to catch many small accepted increases that add up.

## Prove it locally

Run the gate twice with `--base main` on an unmodified tree. Every deterministic value must repeat exactly and every paired percent must be zero. Then inject a regression in a scratch edit, for example an extra allocation in the offscreen draw path or a wider clear color, and confirm that the matching row reports `exceeded`. Revert the edit before committing.

```sh
./tools/budget-check.sh --base main
./tools/budget-check.sh --base main
```
