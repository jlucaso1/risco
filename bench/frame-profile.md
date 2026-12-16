# Vulkan frame profile

An ignored test in `src/platform/checks/profile.rs` times one retained
grid batch through the Vulkan present path. It runs only under
`cfg(test)`. There is no feature flag and no shipping code path for it.
The meters it reads already live in `src/platform/checks.rs`. They count
recorded draws, binds, upload copies and bytes, capacity growth, and
bytes requested per heap. The GPU interval comes from the existing
timestamp queries.

## Opt in

The test is expensive and assumes hardware, so a plain ignored run
skips it. Without `RISCO_FRAME_PROFILE=1` the test prints
`RISCO_FRAME_PROFILE_SKIPPED` and returns. Set the variable to run the
profile. It fails on a software renderer.

## Run

Run it under a private headless display wrapper from your environment.
Pass the driver manifest through `VK_DRIVER_FILES`. Add validation
layers only for a correctness run, not for a timing sample.

```sh
timeout 120 <display-wrapper> env DISABLE_GAMESCOPE_WSI=1 \
    VK_DRIVER_FILES="$VK_DRIVER_FILES" \
    RISCO_FRAME_PROFILE=1 \
    forge test --locked --lib --release --features vulkan \
    platform::checks::profile::vulkan_frame_profile \
    -- --ignored --nocapture --test-threads=1
```

The test needs a Wayland compositor and GPU readback. Keep the timeout.
A timeout is a failed run, not a slow measurement.

For correctness under validation layers, add the layer path and
instance layer settings from your environment in the same command
shape. Report validation-off timing samples and validation-on
correctness runs separately. Do not mix the two number sets.

## Workload

The batch holds 128 by 128 rects. That is 98,304 vertices in one layer.
The window opens at 320 by 240. The row reports the actual framebuffer
extent and window size, so scaled runs stay readable.

Buckets run in order. The test fails closed if the window size or
the framebuffer extent changes at any point. The row reports the
actual framebuffer extent.

- `cold` covers the first use of each swapchain image. Each such frame
  uploads the full batch and records commands once. Acquisition order
  is not assumed to cycle. The test tracks state in one array indexed
  by image and searches within a frame cap. If the cap ends before
  every available image is cold, the test prints
  `RISCO_FRAME_PROFILE_INCOMPLETE reason=cold` and stops. No profile
  row follows. A repeat frame for a known image must record nothing
  and upload nothing.
- `retained` presents the unchanged batch 24 times. It records nothing
  and uploads nothing.
- `edited` changes six vertices before each of 12 frames. It records
  nothing and uploads only the edited range per image.
- A settle pass then presents flat frames until each available image
  shows a post-edit frame with no upload and no record. If the frame
  cap ends first, the test prints `RISCO_FRAME_PROFILE_INCOMPLETE
  reason=edit_settle` and stops before the rerecord, GPU, and readback
  passes. No profile row follows.
- `rerecord` moves the camera on a world layer for 12 frames. Each
  frame records again.

Two passes stay separate from those buckets. The GPU pass renders 16
frames and reads the timestamp interval after each one. Reading the
queries waits on that frame fence, so the pass is serialized and its
CPU phases are not reported. Meters drain after the pass so its draws
and heap requests cannot leak into the readback bucket. The readback
pass renders 3 frames through `render_pixels` and checks one pixel.
Its wall time and its internal readback phase sit outside the profile
buckets.

One test-build fact applies to every pass. Command recording in test
builds appends a readback copy after the render pass on every frame,
replayed with reused recordings too. That copy runs even when nobody
calls `pixels()`. It can extend fence waits and GPU completion times
in all buckets. The second GPU timestamp sits before the copy, so the
GPU interval excludes it. CPU phase waits do not.

## Output

A complete run prints one `RISCO_FRAME_PROFILE` line to stderr.
Fields carry the renderer name, timestamp support, framebuffer extent,
observed and available image counts, and per heap requested byte
deltas from the start of the workload to the end. An incomplete search
prints `RISCO_FRAME_PROFILE_INCOMPLETE` instead, with the reason and
the observed and available counts, and stops.

Each bucket reports frame count, record count, recorded draw calls and
vertices, bind counts, upload bytes and copies, allocated capacity
bytes, and heap delta bytes. Phase fields follow the pattern
`<bucket>_<phase>_n`, `_p50_ns`, `_p95_ns`, `_p99_ns`, and `_worst_ns`
for acquire, fence, prepare, record, submit, present, and readback.

The sampler holds at most one sample per phase per frame. A second sample for a phase in one frame fails the run.

Phase meanings follow the code paths.

- `acquire` wraps `vkAcquireNextImageKHR`. A blocking wait for a free
  image lands here.
- `fence` wraps the wait at the start of frame preparation for the
  acquired image.
- `prepare` covers upload and recording decisions after that wait. It
  ends before command recording starts.
- `record` wraps command buffer recording when it happens. Reused
  recordings have no sample.
- `submit` wraps fence reset and `vkQueueSubmit`.
- `present` wraps `vkQueuePresentKHR`. It measures submission to the
  compositor, not display time.
- `readback` covers the test only fence wait and host copy in
  `pixels`. It appears only in the readback bucket.

The GPU fields use the prefix `gpu_`. The interval runs from the top
of the pipe to the bottom of the pipe at the end of the render pass.
`gpu_serialized=1` marks the fence wait that the query read performs
each frame. `gpu_supported=0` means the device reported no usable
timestamps and the `gpu_` fields are zeroes, not measurements.

Percentile ranks come from the shared `bench/profile.rs` module,
included into this test build. Ranks use nearest rank over the bucket
samples.

The test fails closed on meter inconsistencies. It asserts one sample
per required phase per profile frame, no readback samples in the
profile buckets, exact record and upload behavior per tracked image
state, unchanged window and framebuffer extent, and a supported pass
count when timestamps exist.
