# Windows and events

## Drive the window yourself

Use `with_window` to control when to process events and present a frame. The window and renderer live inside the callback. The layer count is a const generic. Pick the maximum at compile time and use `Layer::Empty` to leave slots unused. The composition borrows batches, so changing their order needs no vertex copies on the CPU.

```rust,no_run
use risco::{Batch, Camera, Composition, DrawResult, Event, Layer, Rect, with_window};

fn main() -> DrawResult {
    with_window::<4, _>(c"Layers", [420, 240], |window, renderer| {
        let mut panel = Batch::default();
        panel.canvas().rect(Rect::new(20., 20., 96., 48.), [87, 248, 206, 255])?;
        panel.retain();
        let mut hud = Batch::default();
        hud.rect(28., 28., 16., 16., [255; 4])?;
        hud.retain();
        let mut visible = true;
        while let Event::Redraw { space_pressed, .. } = window.wait()? {
            visible ^= space_pressed;
            let icon = if visible { Layer::Flat(&hud) } else { Layer::Empty };
            renderer.present(&Composition {
                clear: [9, 16, 33, 255],
                camera: Camera::default(),
                layers: [Layer::Flat(&panel), Layer::Empty, icon, Layer::Empty],
            })?;
        }
        Ok(())
    })
}
```

Presenting never requires a frame request. Call `window.request_frame()?` just before presenting only when another frame should follow, as in continuous animation. Under the default `Pacing::Compositor` the request completes on the compositor frame callback and delivers that next `Event::Redraw`, so the loop presents one frame per refresh period with submission still overlapping execution. Without a request the window rests after the present. A window opened with `Pacing::Unlocked` completes the request on that present alone, with no callback, so a loop that keeps requesting presents ahead of refresh until it stops requesting. `window.poll()?` returns `Event::Idle` when there is no work, and `Idle` licenses no present. On Linux, `poll` needs a Wayland client library with `wl_display_dispatch_timeout`. Space sets `space_pressed`. A failed presentation ends the session, and later calls return `Presentation` until you reopen the window. `Display` names the cause in one short line per variant.

A manual loop can take Escape as ordinary input, for example to cancel a drag or open a pause menu. Call `window.set_close_on_escape(false)` before the first wait. Escape presses and releases then arrive as `InputEvent::Key`. AppKit and Wayland report repeats as additional presses. Windows suppresses repeated physical key events. The policy is per window and applies only to presses dispatched after the call. It never cancels a close already received. Toggling while Escape is held is safe, because repeats and releases never close. Only the next fresh press under an enabled policy does. `run` never exposes the window, so its Escape always closes.

```rust,no_run
#[cfg(feature = "input")]
fn main() -> risco::DrawResult {
    use risco::{Event, INPUT_QUEUE_CAPACITY, InputEvent, Key, Scene, with_window};
    with_window::<3, _>(c"Pause", [640, 400], |window, renderer| {
        window.set_close_on_escape(false);
        let mut scene = Scene::default();
        let mut events = [InputEvent::Reset; INPUT_QUEUE_CAPACITY];
        let mut paused = false;
        while let Event::Redraw { .. } = window.wait()? {
            for &event in window.drain_input(&mut events) {
                if event
                    == (InputEvent::Key {
                        key: Key::ESCAPE,
                        pressed: true,
                    })
                {
                    paused = !paused;
                }
            }
            scene.clear = if paused { [20, 24, 40, 255] } else { [9, 16, 33, 255] };
            renderer.present(&scene.composition())?;
        }
        Ok(())
    })
}
#[cfg(not(feature = "input"))]
fn main() {}
```

Input coordinates, scroll values and the event queue are described under [Pointer and keyboard input](windows.md#pointer-and-keyboard-input).

### Wait with a deadline

Work that becomes due on a schedule, such as a blinking cursor every 500 ms or a clock every minute, does not need a timer thread or the `wake` feature. `window.wait_until(deadline)?` waits like `wait()` but returns `Event::Idle` when the deadline passes with nothing eligible pending. Keep the schedule in absolute time so a late return does not drift the phase:

```rust,no_run
use risco::{DrawResult, Event, Rect, Scene, with_window};
use std::time::{Duration, Instant};

fn main() -> DrawResult {
    with_window(c"Cursor", [420, 240], |window, renderer| {
        let mut scene = Scene::default();
        let mut cursor_on = true;
        let mut next_blink = Instant::now() + Duration::from_millis(500);
        loop {
            match window.wait_until(next_blink)? {
                Event::Close => break,
                Event::Redraw { size, .. } => {
                    if size[0] <= 0 || size[1] <= 0 {
                        continue;
                    }
                    // Present even when the cursor state did not change.
                }
                Event::Idle => {
                    // The blink is due. While minimized, keep it pending
                    // for the restore redraw. The schedule still advances.
                    cursor_on = !cursor_on;
                    next_blink += Duration::from_millis(500);
                    let size = window.size();
                    if size[0] <= 0 || size[1] <= 0 {
                        continue;
                    }
                }
            }
            scene.reset();
            scene.clear = [9, 16, 33, 255];
            let color = if cursor_on { [240, 240, 240, 255] } else { [40, 40, 60, 255] };
            scene.overlay.canvas().rect(Rect::new(20., 20., 8., 40.), color)?;
            // No request_frame here, so the next wait_until blocks
            // until the blink or an eligible event.
            renderer.present(&scene.composition())?;
        }
        Ok(())
    })
}
```

An event that arrives before the deadline returns at once, and close takes precedence over a pending redraw. A passed deadline performs at most one non-blocking dispatch, like `poll()`. Interruptions recompute the remainder from the same `Instant` and never extend the wait. Expiry licenses presenting one frame for due work with no frame request outstanding and a nonzero size.

The return can land slightly after the deadline. Native waits round up to whole milliseconds, and the operating system can add timer granularity, about 15 ms on Windows by default. Risco does not change the process-wide timer resolution. Frame pacing still applies while a request is outstanding. On Windows the timed wait waits for the earlier of the deadline and the nominal frame deadline, and never blocks in the compositor flush.

Flat layers use pixel coordinates with positive Y down. World layers share a depth buffer and use the composition camera by default, with positive Y up and a view toward negative Z. `Camera::new(distance, pitch_degrees)` rejects a zero or negative distance and any non-finite value with `InvalidCamera`. Presentation validates the camera only when a nonempty layer uses it. Flat-only frames do not consult the camera. `RotationY::radians` takes radians and `RotationY::degrees` takes degrees. Use `scene.composition()` for the default background, world and overlay order.

### Redraw from another thread

Enable `wake` to let a worker wake an idle `with_window` loop. It enables `window` and works with or without `input`. The first `window.redraw_handle()?` creates one shared signal for that window. Clone the handle for other threads, and keep the window and renderer on the original thread.

Publish the data first, then call `request_redraw()`. For a stream of events, drain your own queue on each redraw. Several requests can share one `Event::Redraw` with each other or with native input.

```rust,no_run
#[cfg(feature = "wake")]
fn main() -> risco::DrawResult {
    use risco::{Batch, Event, Scene, with_window};
    with_window(c"Worker", [420, 240], |window, renderer| {
        let redraw = window.redraw_handle()?;
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        std::thread::spawn(move || {
            let mut batch = Batch::default();
            let result = batch.rect(24., 24., 96., 48., [87, 248, 206, 255]).map(|()| batch);
            if tx.send(result).is_ok() {
                let _ = redraw.request_redraw();
            }
        });
        let mut scene = Scene::default();
        while let Event::Redraw { .. } = window.wait()? {
            if let Ok(result) = rx.try_recv() {
                scene.overlay = result?;
            }
            renderer.present(&scene.composition())?;
        }
        Ok(())
    })
}
#[cfg(not(feature = "wake"))]
fn main() {}
```

Both `wait()` and `poll()` deliver the redraw. If a frame request is already outstanding, the redraw waits for it too. After `Event::Close`, outstanding handles return `Error::Disconnected`. A failed signal operation returns `Error::Wake`.

## Window size and scale

Drawing coordinates are buffer pixels. `Frame::size`, `Window::size` and the `size` in `Event::Redraw` report the buffer size, and the renderer presents at that size. `logical_size` reports surface size in logical units, and `buffer_scale` reports buffer pixels per logical unit. At scale 1 the two sizes are equal.

The initial size passed to `run` or `with_window` uses logical units. AppKit measures its view in points and converts it to backing pixels when the scale changes. On Windows the window thread requests per-monitor DPI awareness while the window is open, and a DPI change resizes the client area and schedules a redraw. With fractional scaling, Risco rounds buffer dimensions to the logical window. Otherwise it uses the preferred integer scale. On compositor versions 3 to 5 it follows the last output the surface entered, up to eight outputs. Older compositors can start at 1x before the enter event moves the window.

Moving to a display with a different preferred scale marks the window dirty. The next redraw reports the new pixel size with the logical size unchanged, and the next present uses it. Callbacks still pace animation, so a scale change does not spin the loop.

Callers that placed content at fixed logical positions multiply those positions by `frame.buffer_scale` to draw at the same place at every scale.

## Choose the frame and state

By default the window asks the compositor for server-side decorations. On Wayland that means negotiating the decoration protocol before the first commit. Without that step a compositor such as KWin treats the client as self-decorating and draws no title bar, no minimize or maximize button and no close button at all. With it the window looks like a normal KDE application, with the compositor theme, task bar grouping and keyboard shortcuts. Windows always had the standard caption frame.

Use `WindowOptions` when the game wants something else. A fullscreen borderless game sets `fullscreen` and draws no frame of its own. A tool with a custom title bar sets `Decorations::ClientSide` and draws one. A fixed-size panel sets `resizable` to false. A benchmark or a latency-sensitive loop that should present ahead of the refresh rate sets `pacing` to `Pacing::Unlocked` and otherwise changes nothing, since the same `request_frame` calls complete on the presented frame instead of the callback. The plain `run` and `with_window` calls are the same options with defaults, so existing code keeps the decorated window and gains the buttons it was missing.

```rust,no_run
use risco::{Decorations, WindowOptions, run_with_options};

fn main() -> risco::DrawResult {
    let mut options = WindowOptions::new(c"My Game", [1280, 720]);
    // Match the basename of the shipped desktop file. KWin uses
    // this to group the window in the task bar and find its icon.
    options.app_id = Some(c"org.example.MyGame");
    options.decorations = Decorations::ClientSide;
    options.min_size = Some([960, 540]);
    run_with_options(options, |frame, scene| {
        scene.clear = [9, 16, 33, 255];
        // frame.window_state reports maximized, fullscreen and
        // activated as the compositor last configured them.
        let _ = frame.window_state;
        Ok(risco::Control::Animate)
    })
}
```

Conflicting choices fail before any window opens. Maximized plus fullscreen is rejected, a minimum above the maximum is rejected, and explicit bounds beside `resizable` false are rejected. Setting `resizable` false fixes both bounds at the initial size.

The manual loop adjusts a live window. Every setter is a request the compositor may refuse, so read the result back with `window_state()`, `decorations()` or `capabilities()` on the next redraw instead of assuming the request landed.

```rust,no_run
#[cfg(feature = "input")]
fn toggle(window: &mut risco::Window<'_>, fullscreen: bool) -> risco::DrawResult {
    window.set_fullscreen(fullscreen)?;
    window.set_title(c"My Game")?;
    window.set_min_size(Some([960, 540]))?;
    Ok(())
}
```

A client-side title bar needs three calls while handling a press on it. `window.start_drag()` moves the window, `window.start_resize(edge)` resizes from an edge, and `window.show_window_menu(position)` asks for the compositor menu. On Wayland each call must answer a real button or key press, because the compositor matches the request to that press serial. Without a press the call returns `InvalidWindow`. The [window example](../examples/window.rs) draws a bar with its own close, maximize and minimize buttons and wires all three calls plus F9 for server decorations and F11 for fullscreen.

Two limits belong to the compositor and no API can move them. Wayland gives the client no say in the initial position and no say in the fullscreen output or mode. The `app_id` option also has no Windows equivalent and is ignored there. Everything else in `WindowOptions` and the `Window` setters works on both systems.

## External OS integration

Enable `clipboard-image` for `window.set_clipboard_image(&image)` and `window.clipboard_image()`. The latter returns `Ok(None)` if no supported representation is available. The transfer cap is 4 MiB. Wayland transfers uncompressed `image/bmp`, Windows uses DIBV5 and AppKit writes PNG and reads PNG or TIFF. This feature enables `clipboard` and `image-decode`.

Enable `clipboard` for text copy and paste through the window: `window.set_clipboard_text(text)` publishes a selection and `window.clipboard_text(&mut buffer)` reads one into a reused buffer, returning `false` when no usable text selection exists. Payloads cap at 4 MiB and invalid text returns `Error::Clipboard`; the window stays usable. Wayland uses the data device of the window seat and needs a recent input serial, so copy from a key or button handler. Windows uses `CF_UNICODETEXT`. AppKit uses the general pasteboard. Committed text still arrives as `InputEvent::Text`, and physical Ctrl+C, Ctrl+V, Ctrl+X and Ctrl+A presses still arrive as `Key` events for the caller to interpret. Whoever does not enable `clipboard` compiles none of it. The core implements no drag and drop or accessibility. A caller that needs them gets `window.native_handle()` inside the `with_window` body and talks to the platform itself. On Wayland the handle carries the `wl_display` and the surface. On Windows it carries the `HWND`. On macOS it borrows the `NSWindow` and its view on the main thread. The handle borrows the window, so the type stops it from outliving the call, and the pointers stay valid until `with_window` returns.

The contract has four rules. Use the pointers only on the thread that runs the `with_window` body, between `wait` calls. Never destroy, release or resize an object the core owns. Create peer objects from the display or the window yourself, and destroy each one before the body returns. Dispatch stays with the core, because its loop owns the connection. An extra `wl_display_roundtrip` on the window thread between waits only flushes queued requests and dispatches pending events into the same queues, which is how a paste reads its pipe after asking for it.

[External](../examples/external.rs) walks the route that remains external. It keeps a text buffer, copies and pastes through the core `clipboard` feature, asks for the text or pointer shape by hit test, lays out from `window.buffer_scale()`, and wakes an idle loop after a worker thread publishes text. It needs the manual loop, so `run` users who need a handle or a cursor shape switch to `with_window` as they already do for Escape as input.

```sh
cargo run --locked --release --features clipboard,wake --example external
```

## Embedding in a foreign window and loop

Enable `embed` to lend Risco to a window and event loop the host already owns, such as a game engine editor view, a `winit` application, or a native shell that creates its own surface. The host keeps the window, the loop and every native object. Risco dispatches nothing, blocks on nothing, and destroys nothing the host owns. There is no loop and no thread in this mode. The host asks for frames and Risco presents them, so an idle embedded view rests instead of polling. Whoever does not enable `embed` compiles none of it.

Wrap the window once, in buffer pixels, and keep it alive longer than the renderer. The mirrored fields match the `raw-window-handle` values field for field, so a host built on that crate maps them in one match with `.get()` on each `NonZeroPtr`, and no Risco dependency on the crate is needed.

```rust,ignore
use risco::{ExternalRenderer, ExternalWindow, Scene};

let window = unsafe { ExternalWindow::wayland(display, surface, [640, 360])? };
let mut renderer = ExternalRenderer::open(&window)?;
let mut scene = Scene::default();
// Per host turn: on configure or resize call renderer.resize(size),
// on damage call renderer.damage(), then present only when the
// host loop asks for a frame.
if renderer.needs_present() {
    renderer.present(&scene.composition())?;
}
drop(renderer);
drop(window);
```

On Windows the constructor is `ExternalWindow::win32(hinstance, hwnd, size)`. Both constructors are `unsafe` because raw pointers cannot prove liveness in safe code. Each rejects a null pointer or a nonpositive dimension with `InvalidWindow` and wraps nothing. The contract is that the pointers stay live on the calling thread for the whole borrow, and the surface carries no other Vulkan surface while the renderer lives.

Resizes and damage come from the host. `renderer.resize([w, h])` records buffer pixels and marks damage, and the next present rebuilds the swapchain at the new size. A zero dimension rests the window until its restore resize. Presenting at a zero size returns `InvalidWindow` without ending the session, so a restore resize resumes. `renderer.damage()` marks a repaint with no size change. `needs_present()` is true from construction and after damage or resize, false after a successful present, and false at a zero size. Presenting never focuses, raises or shows the window, so an embedded panel presents without stealing input from the host.

A host that already owns Vulkan can lend its handles instead of letting Risco create instance, device and surface. Bundle them once with `unsafe BorrowedVulkan::new(instance, physical_device, device, queue, queue_family, surface)`, where a null queue is accepted and queue 0 of the family is taken from the device. `ExternalRenderer::open_borrowed(&window, borrowed)` builds Risco swapchain and pipelines on them and destroys none of them. A device without swapchain support, or a queue family that cannot present the surface, returns `NoDevice` and creates nothing. Drop the renderer before destroying any borrowed handle. The surface must be the Vulkan face of the same host window.

[Embed](../examples/embed.rs) is a minimal foreign host with its own Wayland loop, made from raw libwayland calls in the example. It presents after the first configure, rests through idle turns with no present, presents on host damage, presents after a host resize, then drops the renderer before the window and exits. The Win32 host in the same file does the same over its own message loop and is compile-checked by Windows CI, which never presents on Vulkan there.

```sh
cargo run --locked --release --features embed --example embed
```

## Pointer and keyboard input

With `ime`, call `window.set_ime_cursor(Some([x, y, width, height]))?` with a caret in buffer pixels. Collect each `TextPreedit` preview separately from `TextCommit`. Concatenate the inline UTF-8 chunks while `more()` is true. Selection offsets refer to the complete preview in bytes. An empty preview, lost focus or a reset clears the composition. Pass `None` to restore scalar delivery. Wayland uses text-input-v3 when advertised, Windows uses IMM and AppKit uses NSTextInputClient.

With a focused caret, `InputEvent::Edit` reports Cut, Copy, Paste and Select All. Use `clipboard` to transfer the selected text. The application owns the selection and chooses when to delete it. On AppKit these commands come from the responder chain. The Linux and Windows backends recognize Control shortcuts.

On macOS, the application owns process lifetime. Closing the last window returns control to the caller. Return from `main` to exit, or open another session on the main thread. Hiding or minimizing a window suspends presentation without closing it. The application menu routes Quit through the window close action so GPU resources can finish before the application returns.

The optional `gestures` feature adds `InputEvent::Gesture` with a phase and a swipe, transform or scroll. Multiply successive scale ratios and add clockwise radians. A Wayland seat needs the pointer gestures protocol. Device and system gesture settings determine which events the application receives.

Enable `input` for pointer motion, buttons, scrolling, physical keys and focus events. [Editor](../examples/editor.rs) reads `frame.events` on each redraw. A manual loop can call `window.next_input()` until it returns `None`, or use `window.drain_input(&mut events)` for a whole slice. Both can drain remaining events after `Close`. See the [composition example](../examples/composition.rs).

Coordinates are buffer pixels with positive Y down, matching flat layers and `Frame::size`. Wayland reports surface-local logical coordinates, and Risco scales them to buffer pixels. `Key` holds Linux evdev codes on all three systems, and physical keys from each platform translate to those values. Use text events for characters. Command maps to `LEFT_META` or `RIGHT_META`.

Scroll values use buffer pixels, positive down and right on all three systems. Wayland multiplies the protocol value by the same buffer factor as positions. Windows defines 120 raw units as 15 logical pixels times the buffer scale and converts smaller deltas proportionally. Windows reports wheel up as positive, so vertical deltas are negated.

Committed text arrives as `InputEvent::Text(char)`, one Unicode scalar per event. Windows sends it from `WM_CHAR`. Wayland sends it from a text-input commit string, split per scalar, and also translates key presses through the compositor keymap when no input method commit has arrived, so plain typing works on a session without an input method. A commit repeating the scalar a press just produced is dropped instead of delivered twice. AppKit supplies characters from the current keyboard layout. Enable `ime` and set a caret for composition previews. Control scalars other than `'\r'`, `'\n'` and `'\t'` are dropped, and the physical key still arrives as its own `Key` event, so act on one form per key and not both.

`window.set_cursor(shape)` requests a pointer shape for hit tests on motion. Windows applies every shape. Wayland applies shapes through the cursor-shape protocol when the compositor offers it, and `CursorShape::Hidden` through an empty cursor. Without cursor-shape, shapes other than Hidden do nothing, and the compositor default shows instead.

The queue holds 64 events and coalesces consecutive motion. Under pressure it drops motion and scroll first. If a key or button transition cannot fit, the queue resets, and holding more than 32 keys or 32 buttons also generates `InputEvent::Reset`. Cancel active drags and clear held input on reset. `window.dropped_input()` counts drops and resets the count. Focus loss emits releases before the leave event. Keys already down at focus arrive as `InputEvent::HeldKey` state before `KeyboardEnter`, not as fresh presses.
