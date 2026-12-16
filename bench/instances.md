# Indexed instance benchmark

The example submits one `Layer::IndexedWorld` with a fixed number of transforms at 800 by 520. It uses identical geometry, camera and animation for ordinary indexed draws and the optional `instancing` feature.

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
forge run --locked --release --features instancing --example instances -- --count 1024
forge run --locked --release --features vulkan,mesh3d --example instances -- --count 1024
forge run --locked --release --features vulkan,instancing --example instances -- --count 1024
```

Pass `--count` with 1, 4, 16, 48, 256, 1024 or 4096. The default is 256. The optional `--warmup` accepts 0 to 600 frames and defaults to 20. The measured `--frames` accepts 1 to 3600 and defaults to 120. Invalid arguments exit with code 2.

For an external profiler, build once and run the executable directly. Measure application CPU time separately from time spent waiting in the driver. Compare each backend to its own control.

## Output

The binary prints one data line after the window closes, after a
resize abort, or after the frame budget ends. A close or resize
before the budget ends still prints the line, with `complete=0` and
the counts presented so far. Errors from window or present calls
return through `main` and print no data line.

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
  `complete` is 1 only when `presented` equals `frames` and no resize
  aborted the run. `resized` is 1 when a poll reported a new size.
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

Check that the signature matches across backends and with instancing
enabled and disabled before comparing any timing. The signature pins
the config, the mesh and the sampled animation frames including the
last one. Pixels need separate readback outside this binary.

## Reading the results

The loop polls the window and presents without requesting a frame
callback, so it measures unpaced submission throughput rather than
display rate. Present may still block inside the driver or compositor.
Compare identical count, warmup and frame budgets, alternate backend
order between runs, and keep the same machine, driver and display
setup. Report CPU time and memory from outside the binary next to the
printed buckets. A change in `present_ns` with an unchanged checksum
and unchanged pixels points at submission cost. A change in pixels at
an unchanged checksum points at the raster path, not at this workload.
