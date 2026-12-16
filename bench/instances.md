# Indexed instance benchmark

The example submits one `Layer::IndexedWorld` with a fixed number of transforms at 800 by 520. The renderer chooses individual draws or hardware instancing for each layer. Use the same count in both builds when comparing revisions.

The mesh is an octahedron subdivided once. It has 18 shared vertices
and 32 triangles. Vertex colors come from the normalized position, so
every build produces the same bytes. Instances sit in a centered grid
in the frustum at the world origin. The camera has distance 12 and
pitch 0. Each instance rotates on two axes and drifts inside its grid
cell. Animation follows the submitted frame number only, never wall
time, so the final presented frame is the same on every run with the
same arguments.

## Run

```sh
forge run --locked --release --features mesh3d --example instances -- --count 1024
forge run --locked --release --features vulkan,mesh3d --example instances -- --count 1024
```

Pass `--count` with 1, 4, 16, 48, 256, 1024 or 4096. The default is 256. The optional `--warmup` accepts 0 to 600 frames and defaults to 20. The measured `--frames` accepts 1 to 3600 and defaults to 120. Invalid arguments exit with code 2.

For an external profiler, build once and run the executable directly. Measure application CPU time separately from time spent waiting in the driver. Compare each backend to its own control.

## Output

The binary prints one data line after the window closes, after a
resize abort, or after the frame budget ends. A close or resize
before the budget ends still prints the line, with `complete=0` and
the counts presented so far. The exit code is part of the gate. A
complete run exits 0. Any incomplete run, including early close,
resize, unfinished warmup and software rendering, prints the line
and exits 1, so a caller that only checks the exit code cannot
mistake an aborted run for a measurement. Errors from window or
present calls return through `main` and print no data line.

The run starts with a blocking `wait` that ignores unusable sizes
until the first redraw reports a positive width and height. The main
loop then polls without pumping a busy wait. A poll that reports a
different size sets `resized=1`, stops before presenting at the new
size and prints `complete=0`. Timings never mix two window sizes.

Before the timed frames the binary presents frame 0 once as an
uncounted preamble. Warmup frames are absolute frames 1 to `warmup`.
Measured frames are `warmup + 1` to `warmup + frames`. The preamble
sits outside warmup and measured totals even when warmup is zero.

```text
instances-v1 renderer=opengl renderer_name=... count=256 warmup=20 frames=120 presented=120 warmup_presented=20 complete=1 resized=0 width=800 height=520 vertices=18 indices=96 prep_ns=... cold_ns=... first_present_ns=... geometry_ns=... present_ns=... geometry_ns_per_frame=... present_ns_per_frame=... checksum=016x
```

Field meanings follow.

- `renderer` is `opengl` or `vulkan`, chosen at compile time by the
  `vulkan` feature. `renderer_name` is the backend string from
  `Renderer::name`, with every byte outside `[A-Za-z0-9._-]` replaced
  by an underscore so the line stays one whitespace separated record.
- `count`, `warmup` and `frames` echo the request. `presented` counts
  measured frames that reached `present`, `warmup_presented` counts
  warmup frames and the preamble present counts in neither. Total
  presents on a finished run are 1 plus warmup plus frames.
  `complete` is 1 only when `presented` equals `frames`, all warmup
  frames presented, no resize or early close aborted the run and the
  renderer is not a software fallback. `resized` is 1 when a poll
  reported a new size. `early_close` is 1 when the window closed
  before the budget ended. `software` is 1 when `renderer_name`
  contains llvmpipe, softpipe, swrast or software. `outcome` is one
  of `complete`, `early_close`, `resized`, `software_rendering` or
  `incomplete`. `commit` echoes the `RISCO_COMMIT` environment
  variable when the external runner sets it, otherwise `unknown`.
  A row never claims a commit it did not run against.
- `width` and `height` are the buffer size the run started with.
  Layout uses the requested 800 by 520 aspect.
- `prep_ns` covers mesh construction, layout and signature work before
  the window opens. `cold_ns` runs from just before `with_window` to
  the preamble present return and includes window and GPU setup, the
  transform allocation, the blocking first size wait and the preamble
  frame. `first_present_ns` is that preamble present call alone and
  never enters the measured totals, including at warmup zero.
- `geometry_ns` sums transform updates over measured frames only.
  `present_ns` sums `Renderer::present` calls over measured frames
  only. The per-frame fields divide those totals by `presented`.
  Poll time and loop overhead sit in neither bucket. Present calls
  include driver and compositor waits, so these numbers measure CPU
  submission and blocking, never GPU execution time.
- Per-frame samples also give nearest-rank distributions for geometry,
  present and frame, where frame is geometry plus present for the same
  frame. `geometry_p50_ns`, `geometry_p95_ns`, `geometry_p99_ns` and
  `geometry_worst_ns` follow the same pattern for `present_*` and
  `frame_*`. Rank is ceil(p/100 * n) clamped to 1..=n, so on short
  runs p95, p99 and worst coincide. Sample storage is reserved before
  the timed loop, so recording a sample allocates nothing.
  Distributions never include the preamble, warmup or an aborted
  frame that did not reach `present`.
- `alloc_calls` and `alloc_bytes` count requested allocations on the
  calling thread during measured frames only, from the benchmark-only
  counting allocator in this binary. The counter resets at the first
  measured frame and is read after the loop. `alloc_measured` is 0 when the
  run aborted before any measured frame, in which case the counts are
  0 and carry no meaning. Driver-thread allocations are not counted.
- `rss_kib` and `hwm_kib` are resident and peak resident memory in
  KiB from `/proc/self/status`, read once after the loop.
  `mem_source` is `proc_self_status`, or `unavailable` with both
  counts 0 off Linux. These are process totals, including driver
  mappings the process owns, not renderer heap accounting.

## Checksum

`checksum` is a bounded 64-bit FNV-1a signature printed as 16
lowercase hex digits. It is not a hash of the whole run. The hashed
sequence is the string `risco-instances-v1`, the count, warmup and
frame counts as little-endian u64 values, the camera distance and
pitch as f32 bit patterns, each mesh vertex position and color byte,
each mesh index as a little-endian u32 widened to u64, and then the
matrices of sampled frames only. Sampled frames are the first, middle
and last measured frames, namely `warmup + 1`, their midpoint and
`warmup + frames`, deduplicated when the budget is small. Each sampled
frame contributes its absolute frame number and every instance matrix
element in instance order as f32 bit patterns. Changing warmup shifts
the sampled frames and the config bytes, so the signature changes.
Signature work runs before the window opens and costs at most three
frames of transform generation. It never covers pixels, present
results or wall time.

Check that the signature matches across backends and revisions before comparing any timing. The signature pins
the config, the mesh and the sampled animation frames including the
last one. Pixels need separate readback outside this binary.

## Sunward replay

`--replay` runs the fixed demo route (two ticks per frame) from
`examples/sunward/replay.rs`. It prints the legacy summary line
(`Sunward ... Won frames=744 hearts=2 build_us=... present_us=...`,
means over all presented frames, as before) followed by one
`sunward-replay-v1` line. Frame 1 is the cold frame, the next 30 are
warmup. The gate is exact, not "any win". `complete=1` requires 744
total frames, 713 measured, `Phase::Won`, 2 hearts, all 6 shards, no
early close, resize or software renderer. Anything else exits 1.
Buckets split simulation (`sim_*`) from scene build (`scene_*`).
`build_*` sums them, `frame_*` is build plus present, and `wait_*` is
compositor pacing outside the frame sample. `state_checksum` covers
every `Game` field, including `cooldown`, `dash` and `invulnerable`.
No allocation counts are measured in the replay binary, so
interactive runs pay no benchmark cost. The test
`replay_reuses_geometry_after_warmup` covers steady-state allocation
in a test build instead.

## Running headless

`tools/graphics.sh` is the tracked headless runner for the ignored
`platform::checks` tests. It does not run this binary, so an instances
run still uses a local wrapper in the same shape. The command below
uses the same `gamescope` defaults as `tools/graphics.sh`:

```sh
(
  set -eu
  forge build --locked --release --features mesh3d --example instances
  mkdir -p target
  runtime=$(mktemp -d /tmp/risco-instances.XXXXXXXX)
  trap 'rm -rf -- "$runtime"' EXIT
  status_file="$runtime/instances.code"
  set +e
  RISCO_COMMIT=$(git rev-parse HEAD) timeout --kill-after=10s 180s \
    env -u DISPLAY -u WAYLAND_DISPLAY -u WAYLAND_SOCKET \
        -u PULSE_SERVER -u PIPEWIRE_REMOTE -u PIPEWIRE_SOCKET \
        XDG_RUNTIME_DIR="$runtime" GRAPHICS_STATUS="$status_file" \
    gamescope --backend headless --expose-wayland \
    -w 800 -h 520 -W 800 -H 520 -r 60 -- \
    bash -c 'target/release/examples/instances --count 48 --warmup 20 --frames 120; echo $? >"$GRAPHICS_STATUS"'
  wrapper_status=$?
  set -e
  echo "wrapper exit: $wrapper_status (timeout and compositor only, not the child)"
  test "$wrapper_status" = 0
  test -s "$status_file"
  child_status=$(cat "$status_file")
  echo "child exit: $child_status"
  test "$child_status" = 0
)
```

The subshell runs with `set -eu` and removes the private runtime
through its trap. The child writes its exit code to a fresh file in
that runtime, and the tests enforce both the wrapper status and the
child status, so a missing file or a failed child fails the snippet
even when the wrapper succeeds. Set driver variables such as
`VK_DRIVER_FILES` in the calling environment when the host needs
them. Validate every row before comparing timings. A usable row has
`complete=1`, the expected `outcome` and `presented` count, matching
`commit`, `mem_source=proc_self_status`, a hardware renderer, and a
16-hex `checksum` or `state_checksum`. Across backends at one config,
checksums and the Sunward measured count must match exactly. Record
load average. No competitive timing claims under concurrent load.

## Not measured here

Neither binary can split `Renderer::present` into acquire, fence
wait, upload, command recording and submit, report GPU execution
time, or count recorded draws, reused commands, transferred bytes
and per-heap requested bytes. `present_*` therefore stays a CPU
submission plus blocking bucket. Compositor pacing appears only as
the Sunward `wait_*` bucket and as blocking inside `present_*` for
instances, which requests no frame callback and measures unpaced
submission throughput.

For the Vulkan split, use [frame-profile.md](frame-profile.md). That
test-only profile covers one retained grid workload, not these
binaries.

## Reading the results

Compare identical count, warmup and frame budgets, alternate backend
order between runs, and keep the same machine, driver and display
setup. Small counts such as 16 and 48 stand in for Sunward-sized
instance groups. The 96-index mesh here is still denser than
Sunward's smallest groups, so read small-count rows as submission
cost, not as a Sunward prediction. Report CPU time and memory from
outside the binary next to the printed buckets. A change in
`present_ns` with an unchanged checksum and unchanged pixels points
at submission cost. A change in pixels at an unchanged checksum
points at the raster path, not at this workload.
