# Drawing and memory

## Draw a frame

```rust,no_run
use risco::{Control, DrawResult, Rect, run};

fn main() -> DrawResult {
    run(c"Rectangle", [420, 240], |frame, scene| {
        let [w, h] = frame.size;
        scene.clear = [9, 16, 33, 255];
        let bounds = Rect::new(w / 2. - 40., h / 2. - 20., 80., 40.);
        scene.canvas().rect(bounds, [87, 248, 206, 255])?;
        Ok(Control::Wait)
    })
}
```

The callback returns `DrawResult<Control>`. `Control::Animate` asks for another frame, `Control::Wait` redraws on input or configuration changes, `Control::Skip` keeps the last presented frame and presents nothing for wakeups that changed nothing, and `Control::Exit` exits without presenting. Use `?` on drawing and reservation calls. A failed allocation preserves the batch, and a callback error ends the loop before submission. Match `risco::Error` variants such as `OutOfMemory`, `CapacityOverflow`, `InvalidGeometry`, `InvalidCamera` and `DeviceLost` to handle failures.

`scene.canvas()` borrows the overlay. Use `batch.canvas()` for other pixel-space layers. Coordinates are pixels with positive Y down. A translated or transformed canvas borrows its parent and applies a local transform. Dropping the borrow restores the parent coordinates. [Panel](../examples/panel.rs) hit-tests through the cached inverse transform.

`Rect::contains(point)` hit-tests the half-open rectangle `[origin, origin + size)`. Origin edges are inside and far edges are outside. Zero or negative extents and NaN values contain nothing.

`Transform2D` builds from `translation`, `scale` and `rotation`. Rotation takes radians and turns X toward Y. Transforms compose with `*` like `Transform3D`, so `parent * local` applies `local` first, and map points with `apply`. `inverse()` returns the undoing transform or `None` for a singular or non-finite one. Cache it and map pointer positions into local coordinates for hit testing, as [Panel](../examples/panel.rs) does.

Canvas drawing checks points and rectangle sizes in every build. A non-finite point, a negative size or an overflowing edge returns `InvalidGeometry` and appends nothing. Zero width or height stays valid. Raw `Batch` appends store values as given in debug and release builds, so validate before appending on those paths when you need checks.

A batch stores packed triangles with per-vertex RGBA bytes. Reserve ahead with `batch.reserve_triangles(count)?` when the count is known, or append a prepared array once with `batch.triangles(&faces)?`. The batch owns its copy. Vertex counts must fit in `u32`.

## Draw offscreen

`Offscreen` renders flat batches into reusable RGBA8 memory on the CPU, with no display or driver needed. Rows run from the top. Drawing allocates nothing and reuses the buffer across calls.

```rust
use risco::{Batch, DrawResult, Offscreen, Rect};

fn main() -> DrawResult {
    let mut chart = Batch::default();
    chart.canvas().rect(Rect::new(0., 0., 32., 32.), [87, 248, 206, 255])?;
    let mut target = Offscreen::new(64, 48)?;
    target.clear([9, 16, 33, 255]);
    target.draw_batch(&chart);
    assert_eq!(target.pixel(0, 0), Some([87, 248, 206, 255]));
    Ok(())
}
```

Coverage follows pixel centers and the top-left rule. Non-finite triangles and triangles that miss every pixel center or lie beyond Z range [-1, 1] draw nothing. See the [offscreen benchmark](../bench/offscreen.md).

`fill_rgb_rect` draws an opaque integer rectangle without batch construction or rasterization. Negative origins clip against the target. Zero-area and fully outside rectangles change nothing, and extreme values saturate instead of overflowing. Covered pixels become `[red, green, blue, 255]` and replace the destination. Translucent, fractional or transformed rectangles still use `draw_batch`.

```rust
use risco::{DrawResult, Offscreen};

fn main() -> DrawResult {
    let mut target = Offscreen::new(64, 48)?;
    target.clear([9, 16, 33, 255]);
    target.fill_rgb_rect(8, 12, 48, 24, [87, 248, 206]);
    target.fill_rgb_rect(-4, -4, 12, 12, [255, 193, 109]);
    assert_eq!(target.pixel(0, 0), Some([255, 193, 109, 255]));
    assert_eq!(target.pixel(40, 20), Some([87, 248, 206, 255]));
    assert_eq!(target.pixel(8, 40), Some([9, 16, 33, 255]));
    Ok(())
}
```

Vulkan, Metal and `Offscreen` blend straight RGBA input with Porter-Duff source-over. Stored color is `src_rgb * src_alpha + dst_premult * (1 - src_alpha)`, and stored alpha is `src_alpha + dst_alpha * (1 - src_alpha)`. A fully transparent pixel reads back as `[0, 0, 0, 0]`. Low alpha can lose rounding. Convert with `Offscreen::write_straight` before passing pixels to `Image::new`.

`PixelFormat` names the byte layout and alpha form of CPU storage. The default is premultiplied RGBA8, which is what `Offscreen::new` and `SurfaceMut::new` store. `Offscreen::new_with_format` and `SurfaceMut::new_with_format` also accept premultiplied BGRA8 and straight-alpha RGBA8 or BGRA8. Drawing converts at the store, so a caller with a Windows DIB copy or a Wayland shared-memory image draws into it directly instead of converting a copy first. The destination bytes are read in the named format, so no zeroing pass is needed. A transparent source leaves straight storage byte for byte, and an opaque source lands exactly. All four formats carry sRGB-encoded bytes and blend in that encoded space. That matches the `SRGB_NONLINEAR` Vulkan swapchain and the UNORM textures, which have no decode stage. Blending in linear light would change every translucent result. A half blend of black and white encodes to 128 in gamma space and to about 188 in linear light, so the existing hashes would all move, and each fragment would pay a decode and an encode. A caller that needs linear blending on these byte formats has to decode the source and the destination to linear light, blend there, and encode the result back to sRGB bytes itself. Converting the input colors alone does not produce a correctly encoded result, because the stored bytes would still hold linear values in an sRGB format. The byte formats provide no stage for that conversion; the opt-in `pixel` feature below adds a linear-light CPU surface instead. The opt-in `color-space` feature below only tags which space a color is expressed in and leaves every conversion to the consumer.

```rust
use risco::{DrawResult, Offscreen, PixelFormat};

fn main() -> DrawResult {
    // A BGRA8 target for a native presentation buffer. The
    // stored bytes run blue, green, red, alpha, premultiplied.
    let mut target = Offscreen::new_with_format(64, 48, PixelFormat::Bgra8Premultiplied)?;
    target.clear([9, 16, 33, 255]);
    assert_eq!(target.pixel(0, 0), Some([33, 16, 9, 255]));
    Ok(())
}
```

Any non-default format draws through the scalar rasterizer. The `soft` SIMD kernels, strip dispatch and retained plan replay write premultiplied RGBA8 and stay on the default format. The scalar path still converts inside the blend, with no intermediate copy.

`draw_composition` clears to the composition color and draws flat layers in order. A nonempty world or textured layer returns `Error::UnsupportedLayer` and leaves the target untouched. An empty world layer is accepted. With the `soft` feature below, world layers draw with depth instead, and with `soft` and `textures` textured layers draw from CPU texture slots instead. `resize` zeroes the image, reuses storage when capacity fits, and keeps the old target when the new size fails. See the [offscreen example](../examples/offscreen.rs).

Callers that already own compatible memory can draw into it with `SurfaceMut` instead of copying an `Offscreen` frame. Wrap a framebuffer or a subarea of a larger image with width, height and byte stride. The slice may start at any byte offset, the stride may be odd, and no padding is required after the last row. Construction preserves the bytes. Drawing writes only visible pixels and leaves padding untouched. Translucent drawing blends against the contents already there, so zeroing first is not needed. `SurfaceMut::new` reads those contents as premultiplied RGBA8. `SurfaceMut::new_with_format` reads them in the named `PixelFormat`, so straight-alpha and BGRA memory blends correctly in place. With `soft`, `SurfaceMut::new_with_state_and_format` borrows a kept `SoftState` in a named format the same way `new_with_state` does in the default. Its `clear`, `fill_rgb_rect`, `draw_batch` and `draw_composition` match the `Offscreen` calls and allocate nothing after warmup. With `soft`, a `SurfaceMut` allocates its depth buffer and retained stream snapshots on first use and keeps them while it lives. See the [surface example](../examples/surface.rs).

The opt-in `mask` feature adds `draw_batch_masked` to `Offscreen` and `SurfaceMut`, which draws a flat batch through an `AlphaMask`: the mask value at each destination pixel multiplies the fragment alpha of every covered triangle before blending, so 255 draws exactly as `draw_batch`, 0 and every pixel outside the mask draw nothing, and overlapping translucent triangles each pay the mask once. `AlphaMask::new` borrows a one-byte-per-pixel alpha surface with its own width, height and byte stride, placed with `at(x, y)` at any destination offset, negative included; padding bytes are never read. `AlphaMask::rounded_rect(rect, radius)` needs no surface and is an antialiased rounded-rectangle clip, with coverage fading over one pixel at the boundary. Masked drawing is a scalar scan on the calling thread in every `PixelFormat` and allocates nothing. Drawing without a mask keeps the existing paths and cost; composition, world and textured layers have no masked form, so mask flat layers one batch at a time.

```rust
#[cfg(feature = "mask")]
fn main() -> risco::DrawResult {
    use risco::{AlphaMask, Batch, Offscreen, Rect};
    let mut batch = Batch::default();
    batch.canvas().rect(Rect::new(0., 0., 8., 8.), [255, 255, 255, 255])?;
    let mut target = Offscreen::new(8, 8)?;
    target.clear([0, 0, 0, 255]);
    // A circular clip: the corner stays black, the center fills.
    target.draw_batch_masked(&batch, AlphaMask::rounded_rect(Rect::new(0., 0., 8., 8.), 4.));
    assert_eq!(target.pixel(0, 0), Some([0, 0, 0, 255]));
    assert_eq!(target.pixel(4, 4), Some([255, 255, 255, 255]));
    Ok(())
}

#[cfg(not(feature = "mask"))]
fn main() {}
```

The opt-in `tiles` feature streams a document too large to hold as pixels through one tile at a time. `TileGrid::new` cuts a document of any size into tiles, shrinking edge tiles to the document edge; only the tile is bounded, like an `Offscreen` buffer. A `TileRenderer` over the grid retains one packed tile buffer plus one dirty bit per tile, and every tile starts dirty. The caller implements `TileProvider` — a closure with the same signature works — and draws one tile per call into a tile-sized `SurfaceMut` in tile-local coordinates, culling and translating its scene itself; the surface starts transparent, so each call composes the whole tile. `render` asks the provider for dirty tiles only, in row-major order, and hands each composed tile's packed bytes to a sink closure that copies, uploads or stores them before the buffer is reused. `render_rect` streams only the dirty tiles a viewport rectangle touches, and `render_tile` serves one tile on demand, answering `false` for a clean tile so the caller can serve it from its own store. After an edit, `invalidate_rect` dirties exactly the tiles the edit region touches, so the next render redraws only those; with `window` plus `soft-present` or `vulkan-damage`, `invalidate_damage` takes the same `Damage` the present calls take. A tile is marked clean only after the sink accepts it, so a provider or sink error leaves the failed tile dirty and a retry resumes there. `TileRenderer::new_with_format` delivers tiles in any `PixelFormat`. With `soft`, tile surfaces borrow the renderer's kept `SoftState` through `state_mut`, so depth, retained streams, texture slots and the strip pool persist across tiles. A document that fits in one tile is not a special path: the single buffer is the whole image and the sink receives the same bytes an `Offscreen` of that size holds, which the tests pin byte for byte along with assembled tiles against the whole-image render. Callers who never enable the feature compile none of it.

```rust
#[cfg(feature = "tiles")]
fn main() -> risco::DrawResult {
    use risco::{Rect, SurfaceMut, Tile, TileGrid, TileRenderer};
    // A 1,000,000 x 1,000,000 document is 4 TB of pixels. The
    // renderer retains one 256x256 tile plus a dirty bit per tile.
    let grid = TileGrid::new(1_000_000, 1_000_000, 256, 256)?;
    let mut renderer = TileRenderer::new(grid)?;
    assert!(renderer.retained_bytes() < 3 * 1024 * 1024);
    let asked = std::cell::Cell::new(0);
    let mut provider = |tile: Tile, surface: &mut SurfaceMut<'_>| {
        asked.set(asked.get() + 1);
        surface.clear([9, 16, 33, 255]);
        let mut batch = risco::Batch::default();
        // Tile-local drawing: the provider culls and translates
        // its scene to the tile it was asked for.
        batch.canvas().rect(
            Rect::new(0., 0., tile.width as f32, 8.),
            [87, 248, 206, 255],
        )?;
        surface.draw_batch(&batch);
        Ok(())
    };
    // Stream a viewport: only the dirty tiles it touches draw.
    let delivered = renderer.render_rect(0, 0, 512, 512, &mut provider, &mut |_, _| Ok(()))?;
    assert_eq!((delivered, asked.get()), (4, 4));
    // The same viewport again redraws nothing.
    let delivered = renderer.render_rect(0, 0, 512, 512, &mut provider, &mut |_, _| Ok(()))?;
    assert_eq!((delivered, asked.get()), (0, 4));
    // An edit dirties its tile; only that tile redraws.
    assert_eq!(renderer.invalidate_rect(10, 10, 4, 4), 1);
    let delivered = renderer.render_rect(0, 0, 512, 512, &mut provider, &mut |_, _| Ok(()))?;
    assert_eq!((delivered, asked.get()), (1, 5));
    Ok(())
}

#[cfg(not(feature = "tiles"))]
fn main() {}
```

The opt-in `pixel` feature adds `Surface<P>`, an owned CPU surface whose pixel format is a compile-time type implementing the `Pixel` trait, beside the runtime `PixelFormat` enum above. The default `Surface` is `Surface<Rgba8>`, the premultiplied RGBA8 storage `Offscreen` uses, and it draws through the same rasterizer, soft SIMD kernels and retained plans included, landing identical bytes for the same clear and batch sequence. `Bgra8`, `Rgba8Straight` and `Bgra8Straight` are the other byte layouts as types and delegate the same way. `Rgba16` stores premultiplied `u16` channels in encoded space and `Rgba32F` stores premultiplied `f32` channels in linear light, decoding encoded vertex and clear colors before they blend, so a half blend of black and white stores 0.5 there. Wider and consumer formats draw through a generic scan with the same coverage, top-left and Z-clip rules as the byte rasterizer, converting each fragment into the format working space before source-over; with the `blend` and `mask` features the separable blend modes and coverage masks composite in that working space too. `Surface<P>` carries the whole `Offscreen` surface contract in its format: `draw_composition` with flat, backdrop, world, world-view and indexed layers under `soft`, textured layers and texture slots under `textures`, strip threads under `soft` and `std`, a caller executor under `soft-executor`, plus `fill_rgb_rect`, `write_straight` and `resize`. Feature gates and validation match `Offscreen`: an invalid camera or texture handle and an unsupported layer return their error before the clear, depth ties resolve to the first draw, and the output is identical for every thread count. Textured, masked and blended draws stay on the calling thread, as they do on `Offscreen`. On a wide surface the proven interior span of a uniform flat triangle blends through a portable SIMD kernel under `soft`, exact against the scalar blend lane for lane, and gradient interiors step the fragment color across the proven span instead of re-evaluating coverage per pixel. `write_straight` on `Rgba32F` encodes linear channels back to sRGB bytes. A consumer format, such as an alpha-less CMYK print pixel, implements the channel count, the premultiplied conversions and an associated draw state, and instantiates only the generic scan and its own conversions: nothing is dispatched dynamically, and callers who never enable the feature compile none of it. Naming `SoftState` as the draw state, or embedding one in a custom state through `DrawState`, gives a consumer format the world, textured and threaded paths; a stateless format draws flat and backdrop layers and rejects a nonempty world or textured layer with `Error::UnsupportedLayer`, as a target without `soft` does.

```rust
#[cfg(feature = "pixel")]
fn main() -> risco::DrawResult {
    use risco::{Batch, Rect, Rgba32F, Surface};
    let mut batch = Batch::default();
    batch.canvas().rect(Rect::new(0., 0., 8., 8.), [255, 255, 255, 128])?;
    // Linear-light storage: half-alpha white over black is 0.5.
    let mut target = Surface::<Rgba32F>::new(8, 8)?;
    target.clear([0, 0, 0, 255]);
    target.draw_batch(&batch);
    let pixel = target.pixel(4, 4).unwrap().0;
    assert!((pixel[0] - 128. / 255.).abs() < 1e-6);
    // The default surface is premultiplied RGBA8, byte for byte
    // the storage `Offscreen` uses.
    let mut bytes: Surface = Surface::new(8, 8)?;
    bytes.clear([9, 16, 33, 255]);
    assert_eq!(bytes.pixel(0, 0).unwrap().0, [9, 16, 33, 255]);
    Ok(())
}

#[cfg(not(feature = "pixel"))]
fn main() {}
```

Vulkan A2 swapchain formats store four alpha levels. Each layer rounds to one of those levels, so differences from the CPU result can accumulate. Window transparency also depends on the compositor and the surface format.

### Soft renderer

The opt-in `soft` feature adds a slim-plan SIMD rasterizer to `Offscreen` and `SurfaceMut` and lets `draw_composition` draw world layers on the CPU. Without the feature both types keep the scalar behavior above, and a nonempty world layer returns `Error::UnsupportedLayer` as before. The feature needs the pinned nightly, because the kernels use portable SIMD (`core::simd`). It adds no dependencies and no OS integration. The core stays usable with `--no-default-features`, and `soft` joins that build only when named.

Each general triangle first becomes a validated plan with ordered nodes, edge steps, fixed-point color steps and a blend mode (opaque, constant alpha, or general). The plan constructor is the only way to build one, and it rejects thin slivers, extreme per-pixel steps and shared straight colors. Rejected triangles stay on the scalar path. In a dynamic batch the first rejection turns the rest of that batch scalar. In a retained stream only the rejected triangles replay scalar. Wide accepted triangles rasterize through portable SIMD kernels. Lane width is 16 or 8 on x86_64 with `std` (AVX-512F, then AVX2, by runtime detection), the compile-time target width on x86_64 without `std`, and 4 lanes elsewhere, which is NEON on aarch64 and SSE2 on baseline x86_64. Interior spans are proven covered before a kernel touches them, and fringe pixels stay on the scalar path. Color output is near-identical to the scalar renderer, differing by at most one byte step per channel: accumulators resync from direct f64 evaluation at least every 128 pixels and the plan guards bound every step, which keeps the blended value within a few hundred Q16 units (under 0.01 byte) of the direct value, so rounding can differ by at most one. Coverage and depth ties stay exact. There is no other pixel approximation in either path.

With `soft`, `World`, `WorldView` and `IndexedWorld` layers project with the same near and far camera math as the Vulkan pipelines and depth-test with strict LESS against a depth buffer cleared to 1 at composition start. SIMD, fringe and scalar paths store identical f32 depths, so an exact tie always resolves to the first draw. Color interpolates perspective-correct, as Vulkan varyings do. Depth interpolates the post-divide NDC values affinely in screen space, as Vulkan does. `Backdrop` tests at the far-plane step below the clear value and writes no depth, as on the GPU. An invalid camera or view returns `Error::InvalidCamera` before the target is touched. Two limits differ from Vulkan clipping and are part of the narrow contract. A triangle with any vertex at or behind the camera plane draws nothing, instead of clipping at the near plane. Fragments outside depth [0, 1] are discarded per pixel.

With `soft` and `textures`, `TexturedFlat`, `TexturedWorld` and `TexturedWorldView` layers draw on the CPU too. `Offscreen::create_texture`, `SurfaceMut::create_texture` and `SoftState::create_texture` copy an `Image` into a slot owned by the target state, `create_font_texture` in the same three places copies a vector font coverage atlas at one byte per texel, and with `font-atlas` the same three places copy and replace a font provider coverage page through `create_provider_texture` and `update_provider_texture` at one byte per texel. Handles follow the GPU rules: a handle from another renderer or state, a destroyed slot and a stale generation all return `Error::InvalidTexture` before the composition clear. `update_texture` refreshes a slot from its source image with the same partial-rectangle plan as the GPU upload, and `destroy_texture` frees the slot. Sampling mirrors the Vulkan sampler state: linear filtering with clamp to edge and no mipmaps. Filtering runs on straight texel values, the interpolated tint multiplies every channel including alpha, and the product composites source-over the destination in its storage format, converting at the store as the scalar paths do, so textured layers work in every `PixelFormat`. Flat UVs interpolate affinely in screen space and clip against the flat Z range. World UVs and tints interpolate perspective-correct through inverse w, depth tests strict LESS and writes depth, and fragments outside depth [0, 1] are discarded, all as plain world layers do. UVs outside [0, 1] clamp to the edge texels. A triangle with a non-finite position or UV draws nothing. Textured layers draw on the calling thread and read the batch vertices directly, so retained and dynamic batches behave the same, steady draws allocate nothing after the slot copy, and the pixels do not depend on the strip thread count. Against the Vulkan renderer the same composition matches within one byte step per channel where the swapchain format allows it, and within the readback tolerance the GPU checks already declare where it does not. The `textured` mode of the [soft benchmark](../bench/soft.md) measures the path end to end.

With `soft` and `std`, `Offscreen::with_threads` and `SurfaceMut::with_threads` (or `set_threads` on an existing target) split each batch draw over horizontal row strips on a persistent worker pool. The default is one thread, which is the single-thread path above. Counts of 2 or more spawn the pool once, clamped at 64 participants including the caller, and steady draws allocate nothing. Strips write disjoint pixel and depth rows, and draws keep triangle order inside each strip, so translucent blending and depth ties resolve exactly as in the single-thread path and the output bytes are identical for every thread count. Small targets below 64 rows and empty batches stay single-threaded. The pool uses only `std` threads and condition variables, so no dependency is added. Callers pick the count, so nothing oversubscribes silently; `threads()` reports the active count.

With the `soft-executor` feature, which implies `soft`, a caller with its own job system supplies the strip executor instead: implement `SoftExecutor`, then install it with `Offscreen::with_executor` or `set_executor` (the same pair exists on `SurfaceMut`, and `SoftState::set_executor` keeps one executor across borrowed surfaces). Risco hands the executor one participant closure per strip job; the executor invokes it once per participant index, concurrently on its own threads, and returns after every invocation finished. Participants grab disjoint row chunks from a shared counter, so scheduling cannot change the output bytes, and steady draws allocate nothing after the install. The participant count is read once at install, clamped at 64; a count of 0 or 1 keeps draws single-threaded. One executor can be shared across targets through `Arc`. Installing an executor replaces the `std` pool and `set_threads` replaces the executor, so the last install wins. Without the `std` feature no worker pool code is compiled at all: an embedder on `soft-executor` alone links no `std` thread spawning or core-count probing from risco, and the strip dispatch runs entirely on threads the caller owns. An executor whose workers sleep between frames can report `workers_parked` so medium batches stay on the calling thread instead of paying the wake, matching the parked `std` pool gate.

A retained batch (`Batch::retain`) reuses its plan stream across draws. The key is exact. The renderer stores a snapshot of the batch vertices and replays the plans only when the snapshot, the target size and, for world layers, the projection bits all match. An edit, a truncation or a same-length refill fails the match and rebuilds. Dynamic batches build plans per draw. After warmup both paths allocate nothing. A retained stream allocates its snapshot and plan list on its first build, and a world composition allocates its depth buffer on its first use. Retained streams share a 64 MiB budget for snapshots, plans and world band indexes, across at most four entries. An entry that alone exceeds the budget is never retained and draws through the dynamic path on every draw instead. Existing budgets measure the scalar build, so the gate numbers in this repository do not change when `soft` is off. Measure the soft paths with the [soft benchmark](../bench/soft.md), which prints an FNV-1a hash per mode. The hash must match across thread counts and between soft builds. It need not match the scalar renderer, which can differ by one byte step per channel as described above.

The sunward example presents through the CPU renderer with `--soft`. It opens the same window and reuses the same session and painter. The loop renders into an `Offscreen` split over row strips on the available cores (at most sixteen) and presents the stored premultiplied pixels with `Window::present_premultiplied`, so no Vulkan device is created and no straight-alpha conversion pass runs. `Window::present_pixels` remains for straight-alpha frames. `Window::present_with_format` presents a packed frame in any `PixelFormat`, converting inside the presentation copy, so a BGRA or straight-alpha frame needs no conversion pass of the caller's own. For direct rendering, `Window::begin_cpu_frame` keeps its premultiplied RGBA8 contract. `Window::begin_cpu_frame_with_format` asks for one premultiplied layout by name and returns `None` when the backend cannot offer it directly. On Wayland that means the shared-memory format the compositor advertised, ABGR8888 for RGBA8 bytes or ARGB8888 for BGRA8 bytes. `CpuFrame::format` reports the layout the frame was granted, so the caller builds its surface in that layout and fills the buffer with no copy at all. Straight layouts return `Error::UnsupportedFormat` there, because a presentation buffer reads its bytes as premultiplied. Windows returns `None` for direct frames and keeps the copied route. A caller that knows what changed since the previous presented frame can name it: `Window::present_pixels_with_damage`, `Window::present_premultiplied_with_damage` and `Window::present_with_format_and_damage` take a `Damage`, either `Damage::Full`, which is the plain present, or `Damage::Rects` with `DamageRect` values in buffer pixels. Rectangles clamp to the frame, may overlap, and an empty slice presents a frame that changed nothing. Outside the rectangles the frame must be pixel-identical to the previous successfully presented frame at the same size, so the first frame, a frame after a resize and a frame after a failed present go out full. On Wayland the whole frame still copies into the shared-memory buffer and the rectangles reach the compositor as buffer damage, so it recomposites only what changed. On Windows only the rectangles copy into the presentation bitmap and blit. `CpuFrame::present_with_damage` narrows the compositor damage the same way, but the caller still fills the whole buffer, because the buffer half holds the frame from two presents ago. A backend that detects a replaced presentation buffer, on a resize or a layout switch, widens the damage to the whole frame itself. The Vulkan route takes the same damage under the opt-in `vulkan-damage` feature: `Renderer::present_with_damage` and `ExternalRenderer::present_with_damage` name the regions that changed since the previous presented frame, and the whole composition still renders, because damage there narrows only the presentation engine's update through `VK_KHR_incremental_present`, enabled at device creation where the device offers it. Where the extension is absent, and on a borrowed device whose host enablement cannot be queried, the frame presents whole with the same pixels and no error. The first frame on a swapchain and the first after a resize or swapchain recreation widen to the whole frame on their own. Empty damage widens too, because the extension encodes zero rectangles as the whole image, and more than 64 rectangles collapse to their bounding box, which bounds the retained conversion storage. Callers who never enable the feature compile none of it, and the plain `Renderer::present` keeps its path. Raster and presentation are separate features. `soft` gates the SIMD rasterizer and world layers in the core. `soft-present` gates only the CPU window presentation in the platform layer, so a caller that wants a CPU-presented window over the scalar renderer pays no nightly SIMD code, and a caller that wants only the rasterizer compiles no presentation code:

```sh
cargo run --locked --features="app cpu soft-present" --example sunward -- --soft
```

`--unlocked` works on both sunward routes, GPU and `--soft` alike, because the pacing choice lives in the shared window loop plumbing rather than in either presenter. On the soft route the two-buffer pool still bounds the rate at buffer release, so the gain there is the callback off the loop rather than a guaranteed multiple of refresh. Every 300 presented frames the soft route prints one stats line with the frame count, fps and an FNV-1a hash of the presented pixels. Check a soft run in `nvtop` or with MangoHud: the process should show no GPU load and no Vulkan overlay, unlike a plain sunward run. MangoHud does not appear on the `--soft` route at all, which is expected rather than a bug: MangoHud is a Vulkan layer overlay, and the soft route never initializes Vulkan. Building sunward without the `soft` feature excludes the CPU presentation route from the binary. On Wayland the route needs a compositor with `wl_shm`. Each commit is flushed without a roundtrip, and a buffer is rewritten only after its `wl_buffer.release` event. On Windows it blits through GDI.

## Draw without a window

The drawing core needs no window, GPU or `std`. Store batches and draw into memory you own with `--no-default-features --features drawing`. The default enables `std` and `window`, and `window` alone enables `std`. It adds `std` pieces such as the `std::error::Error` implementation for `Error`. Without it the crate builds as `no_std` with `alloc`, for targets such as `wasm32-unknown-unknown` and `thumbv7em-none-eabihf`. [portable-check.sh](../tools/portable-check.sh) compiles the library and a minimal external consumer for both targets in CI, so a change that needs `std` in the core fails the build there.

There are two ways to get pixels out. Export packed vertices to a renderer you own, or draw into borrowed memory with `SurfaceMut`.

```rust
use risco::{Batch, DrawResult, Rect};

fn main() -> DrawResult {
    let mut chart = Batch::default();
    chart.canvas().rect(Rect::new(0., 0., 32., 32.), [87, 248, 206, 255])?;
    // Each vertex is 16 bytes, position first, then straight RGBA.
    // Hand the slice to your own renderer, or copy it into storage
    // you own and reuse the batch next frame.
    let vertices = chart.vertices();
    assert_eq!(vertices.len(), 6);
    assert_eq!(vertices[2].position, [32., 32., 0.]);
    Ok(())
}
```

```rust
use risco::{DrawResult, SurfaceMut};

fn main() -> DrawResult {
    // Caller memory with padding after each row, as a display
    // driver or a canvas backing store hands over. Stride is the
    // byte distance between row starts.
    let stride = 8 * 4 + 4;
    let mut framebuffer = vec![0u8; stride * 4];
    let mut surface = SurfaceMut::new(&mut framebuffer, 8, 4, stride)?;
    surface.clear([9, 16, 33, 255]);
    for row in 0..4 {
        let padding = &framebuffer[row * stride + 32..row * stride + stride];
        assert!(padding.iter().all(|byte| *byte == 0));
    }
    Ok(())
}
```

Convert with `Offscreen::write_straight` before passing pixels to a straight-alpha surface such as a web canvas. `Batch::set_vertex_limit` caps how many vertices a batch may hold, so a caller with a fixed memory budget gets `Error::CapacityOverflow` instead of unbounded growth. The cap is off by default.

Rounding and square root in `no_std` builds match the `std` results exactly. Sine, cosine, arc cosine and hypotenuse are polynomial approximations there and can differ from the `std` results by a few ulp. Large angles reduce in fixed point, so accuracy holds for every finite `f32` angle the rotation builders accept. Desktop builds always use the `std` results.

## Clip drawing to a rectangle

`canvas.clipped(rect)` returns a borrowed canvas that cuts triangles, quads and rectangles at `rect`. The rectangle is in pixel space. Dropping the borrow restores the parent canvas. Nesting `clipped` calls intersects the rectangles, and disjoint rectangles clip everything away.

```rust
use risco::{Batch, Rect};

fn main() -> risco::DrawResult {
    let mut batch = Batch::default();
    let track = Rect::new(100., 100., 112., 64.);
    let mut canvas = batch.canvas();
    canvas.rect(track, [56, 74, 104, 255])?;
    canvas
        .clipped(track)
        .translated(100., 100.)
        .rect(Rect::new(80., 8., 48., 48.), [238, 245, 255, 255])?;
    assert!(batch.vertices()[6..]
        .iter()
        .all(|v| v.position[0] <= 212.));
    Ok(())
}
```

Nested clips intersect in pixel coordinates. Local transforms apply before clipping. Empty or nonfinite clip bounds hide the contents. A clip rectangle with negative dimensions spans its two corners.

A clipped triangle can produce up to five triangles, a quad up to ten. The clipped view omits `track_rect` because clipping can change the vertex count.

Triangles tessellated outside the library enter through `clipped.triangles(&faces)`, the checked counterpart of raw `Batch::triangles`. The view transform applies to X and Y before clipping. Z and straight RGBA colors stay in f64 through every clip plane and round only when the final vertex is emitted. Fully inside triangles keep their attributes, fully outside triangles are dropped, and only emitted vertices can grow the allocation. A non-finite vertex or a failed allocation returns an error and leaves the batch unchanged.

## Draw antialiased shapes

The opt-in `vector` feature adds `line`, `polyline`, `fill_circle`, `fill_rounded_rect`, `quadratic_bezier` and `cubic_bezier` methods to `Canvas`. The feature needs no renderer, so the same calls work with `--no-default-features` and `Offscreen`. Shapes emit ordinary packed vertices into the batch, and the renderer draws them with no shader change.

```sh
cargo run --locked --release --no-default-features --features vector --example vector
```

```rust
#[cfg(feature = "vector")]
fn main() -> risco::DrawResult {
    use risco::{Batch, Offscreen, Point, Rect};

    let mut batch = Batch::default();
    let mut canvas = batch.canvas();
    canvas.line(Point { x: 4., y: 20. }, Point { x: 60., y: 20. }, 3., [238, 245, 255, 255])?;
    canvas.fill_circle(Point { x: 32., y: 44. }, 10., [87, 248, 206, 255])?;
    canvas.fill_rounded_rect(Rect::new(48., 34., 32., 20.), 6., [178, 132, 255, 255])?;
    canvas.quadratic_bezier(
        Point { x: 4., y: 66. },
        Point { x: 32., y: 50. },
        Point { x: 60., y: 66. },
        3.,
        [255, 214, 64, 255],
    )?;
    let mut target = Offscreen::new(84, 76)?;
    target.clear([9, 16, 33, 255]);
    target.draw_batch(&batch);
    assert_eq!(target.pixel(32, 44), Some([87, 248, 206, 255]));
    Ok(())
}

#[cfg(not(feature = "vector"))]
fn main() {}
```

Each edge gets a one-pixel feather centered on the nominal edge. Alpha reaches the input value half a pixel inside the edge and zero half a pixel outside it. Feather vertices carry input RGB with zero alpha, so blending keeps the input color instead of darkening toward black.

Line, polyline and Bezier strokes have round caps. Adjacent segments share one cross section at each join, so a translucent stroke blends once there. Self-intersections and exact reversals can blend twice. Miter joins stop at four times the half width. Tessellation targets a 0.125 pixel edge tolerance under fixed caps. A filled circle uses at most 512 segments, a rounded corner or stroke cap at most 64, and a Bezier stroke at most 512. Past those caps the error can exceed 0.125 pixels.

Points must be finite, stroke widths positive and finite, and radii finite and non-negative. Invalid calls return `Error::InvalidGeometry` and leave the batch unchanged. An empty polyline, a zero circle radius and a zero-area rounded rectangle draw nothing. Duplicate points collapse, and a zero-length line draws a dot. Each call reserves its triangles before writing the first vertex. The methods live on `Canvas` itself, so compute pixel coordinates before the call when a view transform is in use.

## Paint with gradients, textures and custom shaders

The opt-in `paint` feature adds generic `*_paint` counterparts to the canvas fill and stroke calls: `rect_paint`, `triangle_paint`, `quad_paint` and, with `vector`, `line_paint`, `polyline_paint`, `fill_circle_paint`, `fill_rounded_rect_paint`, `quadratic_bezier_paint` and `cubic_bezier_paint`, on the plain, transformed and clipped canvases. A paint implements the `Paint` trait, `fn sample(&self, point: Point) -> Color`, or is a closure with that shape. The calls are generic over the paint type, so sampling monomorphizes and inlines with no vtable, allocation or per-pixel cost: the paint is sampled at each emitted vertex, the sampled straight RGBA bytes land in the batch, and every renderer interpolates them like vertex colors. `Solid(color)` and a bare `Color` are paints, and they emit exactly the vertices the solid calls emit. Callers who never enable the feature compile none of it.

```rust
#[cfg(feature = "paint")]
fn main() -> risco::DrawResult {
    use risco::{Batch, Offscreen, Point, Rect};

    // A consumer shader: any closure or type implementing `Paint`.
    let checker = |point: Point| {
        if ((point.x / 8.) as i32 + (point.y / 8.) as i32) % 2 == 0 {
            [238, 245, 255, 255]
        } else {
            [56, 74, 104, 255]
        }
    };
    let mut batch = Batch::default();
    batch
        .canvas()
        .rect_paint_grid(Rect::new(0., 0., 16., 16.), &checker, 4, 4)?;
    let mut target = Offscreen::new(16, 16)?;
    target.clear([9, 16, 33, 255]);
    target.draw_batch(&batch);
    assert_eq!(target.pixel(2, 2), Some([238, 245, 255, 255]));
    assert_eq!(target.pixel(10, 2), Some([56, 74, 104, 255]));
    Ok(())
}

#[cfg(not(feature = "paint"))]
fn main() {}
```

Sampling happens in the coordinate space of the call: batch coordinates on `Canvas`, local coordinates on a transformed or clipped view, so a paint moves with its shape. A paint that is affine over the whole shape is exact at any tessellation, apart from byte rounding at the sampled vertices. A piecewise or nonlinear paint is approximated by the tessellation of the shape, which the antialiased shapes already emit densely; `rect_paint_grid(rect, paint, columns, rows)` subdivides a rectangle at two triangles per cell when a paint needs denser samples. Feather vertices keep the sampled RGB and scale the sampled alpha, matching the solid feather. A sample point can repeat within one call, so `sample` should be a pure function of the point.

`TexturePaint` borrows straight RGBA pixels and maps them onto a rectangle in drawing coordinates, nearest or bilinear with clamped edges, for image fills through the same calls. It is a CPU paint sampled at vertices, not a GPU texture: per-pixel image detail still belongs to `TexturedBatch`, or to a finer `rect_paint_grid`.

The `paint` feature also adds `LinearGradient` and `RadialGradient` paints over borrowed `GradientStop` slices. A linear gradient projects each point onto its start-to-end axis, clamping past either end. Its ramp is only piecewise affine, so vertex sampling is exact only on a shape that stays within one segment between consecutive stops (or one clamped end region); a shape crossing an intermediate stop or a clamp boundary interpolates across the kink, and a rectangle spanning a red-blue-red ramp through `rect_paint` renders solid red because every corner samples red. Subdivide such shapes, ideally with grid lines on the stop positions. A radial gradient falls off from its centre to its radius and follows the tessellation, so a rectangle wants `rect_paint_grid` for a smooth falloff while a filled circle already fans through its centre. Stops must be nonempty, finite and sorted by offset; repeated offsets make hard stops, which subdivision only approximates inside a crossing cell: reproducing one exactly takes geometry split at the stop. Channels interpolate as straight RGBA, matching vertex colors.

## Blend beyond source-over

The opt-in `blend` feature adds the W3C separable blend modes — multiply, screen, overlay, darken, lighten, color-dodge, color-burn, hard-light, soft-light, difference and exclusion — as the closed `BlendMode` enum, plus a compile-time `Blend` trait for custom modes. The formulas run per channel in the encoded byte space Risco already blends in, with source-over alpha compositing, so a transparent source leaves the backdrop unchanged. A batch carries its mode; `SourceOver` is the default and keeps every existing fast path, and callers who never enable the feature compile none of it.

```rust
#[cfg(feature = "blend")]
fn main() -> risco::DrawResult {
    use risco::{Batch, BlendMode, Offscreen};

    let mut target = Offscreen::new(64, 64)?;
    target.clear([200, 100, 50, 255]);
    let mut batch = Batch::default();
    batch.rect(8., 8., 48., 48., [30, 180, 90, 255])?;
    batch.set_blend_mode(BlendMode::Multiply);
    target.draw_batch(&batch);
    assert_eq!(target.pixel(32, 32), Some([24, 71, 18, 255]));
    Ok(())
}

#[cfg(not(feature = "blend"))]
fn main() {}
```

A non-source-over batch draws flat and backdrop layers on `Offscreen` and `SurfaceMut` through the scalar rasterizer, in every `PixelFormat`, with the same coverage and interpolation as source-over. CPU world layers reject it with `Error::UnsupportedBlend` before drawing, because the soft world kernel is source-over only, and textured batches stay source-over. A custom mode implements `Blend` on a zero-sized type and draws through `draw_batch_with_blend`; the call is generic over the type, so the function inlines with no vtable or allocation. `composite` exposes the same per-pixel arithmetic for callers blending their own buffers.

The opt-in `blend-gpu` feature, which enables `blend` and `window`, draws the same modes in flat, backdrop and world layers on the Vulkan renderer through `VK_EXT_blend_operation_advanced`, with the depth test and write of the layer's space and the same encoded-space formula and source-over alpha compositing as the CPU path. Advanced blending precision can be as low as 16-bit floating point, so a GPU pixel can land a step from the CPU byte. Support is per device: the extension must offer coherent operations, so overlapping fragments blend in primitive order like basic blending, and a non-premultiplied source, because fragment colors are straight over premultiplied storage. Advanced blending recovers the straight backdrop color from the stored alpha, so a device with that support takes an 8-bit alpha swapchain format over the 10-bit A2 formats, whose two alpha bits quantize coverage past use; a surface offering only A2 formats reports no support. `Renderer::blend_modes_supported` reports it. Without the feature, on a device without that support, or on borrowed Vulkan handles whose host enablement cannot be queried, presenting a blended batch returns `Error::UnsupportedBlend` before drawing and the session stays usable, so the caller can fall back to source-over or a CPU target; fixed-function blending cannot express these modes over a translucent backdrop, and nothing draws them silently source-over. Callers who never enable `blend-gpu` compile none of the GPU path, and a blended pipeline builds only on the first draw in its space and mode.

## Color-space tags

The opt-in `color-space` feature names the space a straight RGBA color is expressed in, without converting anything. `Srgb`, `Linear` and `DisplayP3` are zero-sized tag types, `ColorSpaceTag` is the closed runtime enum of the same three names, and `TaggedColor<S>` wraps a `Color` in four bytes with its space in the type, so an sRGB color and a linear color cannot be mixed by accident. A space outside the closed set, such as Lab or CMYK, is a consumer type implementing the `ColorSpace` trait; the core never learns its name. The tags select no primaries, transfer curve or white point in the core, and storage, interpolation and blending keep the encoded-space behavior above: a batch still carries plain bytes, and converting between spaces is the consumer's work, supplied as a `ConvertColor` implementation or a closure. Callers who never enable the feature compile none of it, and enabling it without naming a tag changes no drawing path.

```rust
#[cfg(all(feature = "color-space", feature = "paint", feature = "blend"))]
fn main() -> risco::DrawResult {
    use risco::{
        Batch, BlendMode, Color, ConvertedBlend, ConvertedPaint, DisplayP3, Linear, Offscreen,
        Rect, Solid, Srgb, TaggedColor,
    };

    // A fake consumer conversion: swap red and blue. A real one
    // would carry the consumer's primaries and transfer curve.
    let swap_rb = |color: Color| [color[2], color[1], color[0], color[3]];
    let paint = ConvertedPaint::new(Solid([200, 100, 50, 255]), DisplayP3, Srgb, swap_rb);
    let mut batch = Batch::default();
    batch.canvas().rect_paint(Rect::new(0., 0., 4., 4.), &paint)?;
    let mut target = Offscreen::new(4, 4)?;
    target.clear([0, 0, 0, 255]);
    target.draw_batch(&batch);
    assert_eq!(target.pixel(1, 1), Some([50, 100, 200, 255]));

    // Typed colors convert only through a consumer converter, and
    // a blend function can run on consumer-decoded channels.
    let encoded: TaggedColor<Srgb> = TaggedColor::new([200, 100, 50, 255]);
    let linear: TaggedColor<Linear> = encoded.convert(&swap_rb);
    assert_eq!(linear.color(), [50, 100, 200, 255]);
    let blend = ConvertedBlend::new(BlendMode::Screen, Srgb, Linear, |c| c * c, |c| c.sqrt());
    let mut batch = Batch::default();
    batch.rect(0., 0., 4., 4., [64, 64, 64, 255])?;
    target.clear([163, 163, 163, 255]);
    target.draw_batch_with_blend(&blend, &batch);
    assert_eq!(target.pixel(1, 1), Some([170, 170, 170, 255]));
    Ok(())
}

#[cfg(not(all(feature = "color-space", feature = "paint", feature = "blend")))]
fn main() {}
```

`ConvertedPaint` (with `paint`) converts each sample at the emitted vertex, where paint sampling already happens, so the batch carries bytes in the target space. `ConvertedBlend` (with `blend`) evaluates the blend function on channels the consumer decodes and re-encodes, which suits a per-channel transfer curve; the source-over compositing around the function stays in the encoded space. `composite_converted` converts whole colors around `composite` for pixels the consumer owns, at the byte boundary its converters define. Alpha is not part of a color space, so every adapter restores the input alpha after conversion. `AnyTaggedColor` carries the runtime tag beside the color for metadata that arrives as a value, and converts to a `TaggedColor` only when the tag matches.

## Update a retained layer

Risco clears transient batches before each callback and keeps their capacity. Call `retain()` after drawing geometry that should survive frame resets. [Prism](../examples/prism.rs) tracks a rectangle for its progress bar and saves a mark before the pause controls.

```rust
use risco::{Batch, DrawResult, Rect};

fn main() -> DrawResult {
    let mut ui = Batch::default();
    let bar = ui.canvas().track_rect(Rect::new(8., 8., 0., 4.), [87, 248, 206, 255])?;
    let end = ui.mark()?;
    ui.rect(8., 24., 12., 12., [255; 4])?;
    ui.retain();
    ui.set_width(bar, 96.)?;
    ui.set_color(bar, [255, 193, 109, 255])?;
    ui.rewind(end)?;
    ui.rect(8., 24., 16., 12., [240; 4])?;
    ui.retain();
    Ok(())
}
```

A handle follows its batch when the batch moves. Clearing or truncating through tracked geometry invalidates all handles for that batch, and a stale or foreign handle returns `Error::InvalidHandle`. Appending, or shortening above tracked geometry, makes the batch transient until the next `retain()`. That retain uploads only the changed suffix. Clearing the batch, or shortening through tracked geometry, drops batch identity, so the next retain uploads the whole batch. [Timeline](../examples/timeline.rs) keeps its title and footer as that prefix and redraws only its status line after an edit. `set_width` takes a finite, non-negative width. Zero resets the bar to the degenerate rectangle from `track_rect`. A bad width returns `InvalidGeometry` and leaves the bar unchanged.

`set_rect` moves and resizes a tracked rectangle in batch coordinates, keeps its colors and resets depth to zero. `set_color` recolors every vertex. `translate` shifts the rectangle and keeps colors and depth. All three validate before writing, return `InvalidGeometry` on bad geometry with every vertex unchanged, and add no upload range when the values are already set.

Track a whole run at once with `canvas.track_rects(iter)`. It returns a `RectRun` and appends every rectangle or none. Bad geometry or a failed allocation rolls back to the state before the call, so earlier handles stay valid. `run.get(index)` returns the handle at each position or `None` past the end. Geometry appended after the run stays unreachable through it. [Timeline](../examples/timeline.rs) stores one run handle for its visible cells.

Use `batch.edit(start..end)` to edit raw vertices in place. An invalid range returns `None`. Calling `vertices_mut()` marks the entire batch for upload. Both methods preserve retention. Keep tracked rectangles axis-aligned when editing their vertices directly.

## Draw indexed meshes

The opt-in `mesh3d` feature adds `Transform3D` and `Mesh` and builds with `--no-default-features`. `Transform3D` is a column-major 4 by 4 matrix. Points transform as `M * p`, and `a * b` applies `b` first. Builders cover translation, scale and axis rotations in radians. `checked` and `validate` reject non-finite entries and non-affine matrices. `look_at(eye, target, up)` rejects degenerate rigs with `InvalidCamera`.

```sh
cargo run --locked --release --features mesh3d --example mesh
```

[Mesh](../examples/mesh.rs) draws 48 instances of one octahedron over a floor grid. Space pauses the motion.

`Mesh::new(vertices, indices)` copies packed `Vertex` values and `u32` indexes, three per triangle, and checks every index and vertex position once. A bad count, an out-of-range index or a non-finite position returns `InvalidGeometry` and builds nothing. Counts past the renderer draw limits return `CapacityOverflow`. The mesh is immutable after construction, so one mesh serves every instance and every frame. Transforms must be affine, with bottom row exactly `(0, 0, 0, 1)`, so the CPU and GPU paths cannot disagree.

`Layer::IndexedWorld(&mesh, &instances, None)` draws the mesh under the composition camera. `Some(view)` supplies an explicit view instead. Draw order follows the instance slice and depth testing matches `Layer::World`. Each swapchain image reuses its mesh slot while the mesh id and offsets match. Instance matrices are not part of the slot and stream every frame.

The renderer submits a large group as one GPU draw per layer. Vulkan groups 256 or more instances, and smaller groups keep the per-instance path. The threshold comes from the [instances benchmark](../bench/instances.md). Each instance streams a 64-byte matrix through a mapped buffer reused per swapchain image after its fence completes. Streams up to 1 MiB per image prefer host-visible device memory. The instanced shader and buffers build on first use, which can raise first-frame time and memory.

```sh
cargo run --locked --release --features mesh3d --example instances -- --count 1024
```

`Layer::WorldView(&batch, &view)` draws a plain batch with an explicit view in place of the composition camera. `Camera::view()` returns the transform for the existing `distance` and `pitch_degrees` fields. Use `look_at` views for yaw, roll or target-driven rigs. A non-finite view returns `InvalidCamera` at present time, and a non-finite instance returns `InvalidGeometry`.

Two CPU paths expand a mesh into a `Batch`. `batch.mesh_instance(mesh, transform)` and `batch.mesh_instances(mesh, instances)` append transformed triangles in index order, then instance order, after checking every transform and reserving space once. A rejected call leaves the batch unchanged. Expansion also feeds `Offscreen`, where nonempty `IndexedWorld` and `WorldView` layers return `UnsupportedLayer`.

## Draw textures

The [textures example](../examples/textures.rs) uploads an RGBA image, draws it under a flat overlay and changes its colors on Space.

```sh
cargo run --locked --release --features window,textures --example textures
```

`Image::new(width, height, pixels)` copies packed straight RGBA bytes, top row first. `Image::from_vec` adopts a `Vec<u8>` without copying when capacity equals length. Excess capacity is released on adoption and that shrink can copy once, so reserve exactly for the no-copy path. Straight bytes are not premultiplied like `Offscreen` storage. Convert with `Offscreen::write_straight` first. Dimensions must be nonzero and the byte count must be exactly four per pixel. This ownership needs only the `image` feature and runs on the CPU. For a GPU texture, enable `textures` and create it once with `renderer.create_texture(&image)`. The renderer checks the device size limit. The soft CPU renderer takes the same call on the target, `target.create_texture(&image)`, with slot rules that mirror the GPU ones. See the soft renderer section above.

Add the handle to a `TexturedBatch` with `draw_image` or `draw_image_region`. Each vertex stores position, tint and UV in 24 bytes. Consecutive draws with the same texture share one draw call. Sampling is linear with clamped edges, and UV runs from (0, 0) at the top left to (1, 1) at the bottom right. Use `Layer::TexturedFlat` for blended images or `Layer::TexturedWorld` for depth testing. With the `mesh3d` feature, `Layer::TexturedWorldView(&batch, &view)` draws textured world geometry under an explicit view instead of the composition camera, like `WorldView` for plain batches. Build the geometry once and let the view move, so a spinning object costs no vertex rebuild per frame.

After editing `image.pixels_mut()`, call `renderer.update_texture(texture, &image)`. Unchanged images skip the upload. A different image returns `Error::InvalidImage`. `renderer.destroy_texture(texture)` waits for device idle and invalidates the handle. A stale or foreign handle returns `Error::InvalidTexture`.

Use `batch.canvas()` on a `TexturedBatch` to position or crop images. The clip is fixed in destination pixels. The transform applies to the image and interpolation preserves its UV mapping at the cut edges.

```rust
#[cfg(feature = "textures")]
fn crop(batch: &mut risco::TexturedBatch, image: risco::Texture) -> risco::DrawResult {
    use risco::Rect;
    batch.canvas()
        .clipped(Rect::new(0., 0., 64., 64.))
        .translated(-32., 0.)
        .draw_image(image, Rect::new(0., 0., 128., 64.), [255; 4])
}
```

For a smaller upload or a CPU-only region edit, use `image.write_rect(ImageRect::new(x, y, width, height), pixels)` for tight rows or `image.edit_rect(rect, |row| ...)` once per row. Both validate the rectangle and byte count before changing any pixel and return `Error::InvalidImage` on bad input. The image keeps the last two edited rectangles. `update_texture` uploads the smallest rectangle covering every edit since that texture's last upload, separately per texture. A texture that missed more edits than the history holds takes a full upload. Editing through `pixels_mut()` counts as the whole image. Vulkan retains up to 4 MiB of staging storage for updates, and creating a static texture leaves it unchanged.

Enable `external-image` to draw frames another producer owns, such as a video decoder or a camera, without adopting their pixels. `ExternalImage::new(width, height, stride_bytes, format, pixels)` borrows straight-alpha RGBA8 or BGRA8 rows with any stride at or past the tight row size, and `ImageLease::new(image, release)` lends the frame with a release callback that runs exactly once, on explicit `release()` or on drop, including error and panic paths. Consumers borrow the lease and never release it. On the CPU, `target.draw_external_image(&lease, dst, tint)` samples the leased rows in place with the same bilinear clamp-to-edge rule as soft textures: no slot copy and no allocation. On Vulkan, `renderer.create_external_texture(&lease)` and `renderer.update_external_texture(texture, &lease)` copy the leased rows straight into the existing staging storage, swizzling BGRA during that copy, so no owned `Image` or intermediate frame is built; the slot size is fixed at creation and the format may change between frames. The upload completes before the call returns, so the producer may reuse the frame afterwards. This is a lease plus direct upload, not DMA-BUF, D3D shared-handle or Vulkan external-memory import; a protected frame that must never become a sampleable texture stays with the platform compositor.

Enable `image-decode` for bounded image intake with no third-party decoder. `probe_image(bytes)` reads only the header and reports format and dimensions for PNG, JPEG, WebP, GIF, BMP and PPM/PGM, rejecting truncated or inconsistent headers without allocating. `decode_image(bytes, limits)` decodes uncompressed BMP and binary PPM/PGM into straight RGBA under `DecodeLimits`, which cap width, height and pixel count before any allocation. Formats that need a real codec, such as JPEG and PNG backdrops, plug in through the object-safe `ImageDecoder` trait: `decode_image_with(&decoder, bytes, limits)` checks probed dimensions against the limits before the decoder runs and validates the returned image against both, so a consumer decoder backed by a platform codec or FFmpeg inherits the same bounds for a recognized format. When `probe_image` returns `None` for an unknown format there is no probed size to check first, so the decoder itself must check its own header dimensions against the `DecodeLimits` it receives before allocating its output; the validation after it returns cannot undo an allocation it already made. Whoever enables neither feature compiles none of it.
