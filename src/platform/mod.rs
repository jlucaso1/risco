#[cfg(test)]
mod checks;
#[cfg(feature = "input")]
mod input;
mod vulkan;
#[cfg(feature = "wake")]
mod wake;
#[cfg(feature = "wake")]
pub use wake::RedrawHandle;

// The two window backends keep same-named state cells behind identical
// pass-through methods. These macros expand to those methods in each
// backend module, so the bodies exist once. Invocation sites stay
// inside each backend's own impl blocks.
macro_rules! escape_pressed_method {
    () => {
        /// A fresh Escape press closes unless the caller disabled that
        /// with the `input` feature. Without the feature there is no
        /// policy to consult and Escape always closes, as before. The
        /// queued key event is the caller's either way, and a close
        /// already received is never undone here.
        fn escape_pressed(&self) {
            #[cfg(feature = "input")]
            if !self.input.borrow().close_on_escape() {
                return;
            }
            self.close.set(true);
        }
    };
}

#[cfg(feature = "input")]
macro_rules! sync_input_dirty_method {
    () => {
        fn sync_input_dirty(&self) {
            if self.input.borrow_mut().take_dirty() {
                self.dirty.set(true);
            }
        }
    };
}

macro_rules! connection_methods {
    () => {
        /// Buffer size in pixels. The renderer draws and presents at this
        /// size. At scale 1 it equals the logical size. A dimension is 0
        /// when the logical size times the scale does not fit, and
        /// presentation then fails with `InvalidWindow`.
        pub fn size(&self) -> [i32; 2] {
            self.state.pixels.get()
        }

        pub fn logical_size(&self) -> [i32; 2] {
            self.state.logical.get()
        }

        pub fn pixel_size(&self) -> [i32; 2] {
            self.size()
        }

        /// Remove queued input events in arrival order. The queue is not
        /// drained by `wait` or `poll`, so a caller that ignores the return
        /// value of this method keeps the events for the next redraw.
        #[cfg(feature = "input")]
        pub fn drain_input(&self, out: &mut [InputEvent]) -> usize {
            self.state.input.borrow_mut().drain_into(out)
        }

        #[cfg(feature = "input")]
        pub fn dropped_input(&self) -> u32 {
            self.state.input.borrow().dropped()
        }

        /// Set whether a fresh Escape press dispatched after this call
        /// closes the window. A close already received stands.
        #[cfg(feature = "input")]
        pub fn set_close_on_escape(&self, enabled: bool) {
            self.state.input.borrow_mut().set_close_on_escape(enabled);
        }

        #[cfg(feature = "wake")]
        pub fn redraw_handle(&self) -> DrawResult<super::RedrawHandle> {
            if self.state.close.get() {
                return Err(Error::Disconnected);
            }
            self.state.wake.handle()
        }
    };
}

macro_rules! pending_method {
    ($gate:expr) => {
        fn pending(&self) -> Event {
            let s = &self.state;
            if s.close.get() {
                #[cfg(feature = "wake")]
                s.wake.close();
                return Event::Close;
            }
            #[cfg(feature = "input")]
            s.sync_input_dirty();
            if ($gate)(s) {
                return Event::Idle;
            }
            s.dirty.set(false);
            Event::Redraw {
                size: self.size(),
                space_pressed: s.space.replace(false),
            }
        }
    };
}

#[cfg(target_os = "linux")]
mod wayland;
#[cfg(target_os = "linux")]
use wayland::Connection;
#[cfg(target_os = "windows")]
mod win32;
use crate::{DrawResult, Scene};
#[cfg(feature = "input")]
pub use input::{INPUT_QUEUE_CAPACITY, InputEvent, Key, PointerAxis, PointerButton};
use std::{
    ffi::{CStr, c_void},
    marker::PhantomData,
    time::{Duration, Instant},
};
use vulkan::Gpu;
pub(crate) use vulkan::RetainedUpload;
#[cfg(target_os = "windows")]
use win32::Connection;

const NEAR: f64 = 1.;
const FAR: f64 = 64.;
const HALF_HEIGHT: f64 = 0.5;

/// Title and initial size checks shared by both window backends.
/// An empty dimension, an overlong title, or a title that is not
/// valid UTF-8 fails before any native connection is attempted.
pub(super) fn check_window(title: &CStr, [w, h]: [u16; 2]) -> DrawResult {
    if w == 0 || h == 0 || title.to_bytes().len() > 1024 || title.to_str().is_err() {
        return Err(crate::Error::InvalidWindow);
    }
    Ok(())
}

/// Buffer pixels for one logical dimension at scale
/// `numerator / denominator`. Positive values round half away from
/// zero, which matches the fractional scale protocol, and never
/// round a positive dimension down to zero.
/// Non-positive dimensions and a zero numerator pass through
/// unchanged. A product beyond `i32::MAX` returns zero instead.
/// Zero is not a usable size, so the renderer rejects it with
/// `InvalidWindow` before allocating, rather than presenting a
/// buffer whose size is not the logical size times the scale.
fn pixel_dimension(logical: i32, numerator: u64, denominator: u64) -> i32 {
    if logical <= 0 || numerator == 0 || denominator == 0 {
        return logical;
    }
    let rounded =
        (logical as i128 * numerator as i128 + (denominator / 2) as i128) / denominator as i128;
    i32::try_from(rounded).map_or(0, |pixels| pixels.max(1))
}

fn half_width(w: i32, h: i32) -> f64 {
    HALF_HEIGHT * w as f64 / h as f64
}

/// Longest single native wait, in milliseconds. Both backends cap one
/// blocking call here and then recompute the remainder from the same
/// absolute deadline, so a deadline years away never becomes the
/// native infinite sentinel (`poll` -1, `MsgWait` `INFINITE`) and
/// never overflows the native timeout type. 2^31-1 ms is 24.8 days.
const MAX_WAIT_MS: u32 = i32::MAX as u32;

/// Time left until `deadline` at `now`, or `None` once it has passed.
/// Pure, so tests drive it with a controllable clock instead of
/// sleeping. Callers recompute this after every interruption or
/// irrelevant message; the deadline itself never moves.
fn remaining(deadline: Instant, now: Instant) -> Option<Duration> {
    deadline
        .checked_duration_since(now)
        .filter(|left| !left.is_zero())
}

/// One native wait capped at [`MAX_WAIT_MS`] milliseconds, for
/// backends whose timeout takes a duration. The caller recomputes
/// the remainder after a capped wait, so the cap is invisible
/// except as an extra wakeup every 24.8 days.
#[cfg(any(target_os = "linux", test))]
fn capped_wait(left: Duration) -> Duration {
    left.min(Duration::from_millis(u64::from(MAX_WAIT_MS)))
}

/// Native timeout in whole milliseconds for a positive remainder.
/// Rounds up, so a sub-millisecond remainder waits 1 ms instead of
/// spinning on a zero timeout, and caps at [`MAX_WAIT_MS`]. The
/// return can therefore land under 1 ms after the deadline, plus
/// whatever granularity the operating system adds.
#[cfg(any(target_os = "windows", test))]
fn wait_timeout_ms(left: Duration) -> u32 {
    let ms = left
        .as_millis()
        .saturating_add(u128::from(!left.subsec_nanos().is_multiple_of(1_000_000)));
    u32::try_from(ms)
        .unwrap_or(MAX_WAIT_MS)
        .clamp(1, MAX_WAIT_MS)
}

/// Nominal frame period on Windows, in milliseconds. The timed
/// wait and `poll` complete a frame request this long after it
/// was made instead of blocking in the compositor flush, which
/// has no timeout; `wait` still flushes for exact pacing. The
/// value is a fixed approximation of a 60 Hz refresh, so faster
/// panels (78 Hz, 120 Hz) are under-served by timed waits, as
/// the pacing simulation in the tests pins down.
#[cfg(any(target_os = "windows", test))]
const NOMINAL_FRAME_MS: u64 = 16;

/// How a timed wait interacts with an outstanding frame request on
/// Windows, where pacing has a nominal deadline instead of a
/// compositor callback. `Complete` means the nominal frame period
/// has passed and the redraw may be delivered. `Wait` bounds the
/// native wait by both the caller's deadline and the frame deadline,
/// whichever comes first, so the deadline is never overshot waiting
/// for a frame and a frame is never delivered early because the
/// caller's deadline is sooner.
#[cfg(any(target_os = "windows", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FramePacing {
    Complete,
    Wait(u32),
}

#[cfg(any(target_os = "windows", test))]
fn frame_pacing(now_ms: u64, frame_deadline_ms: u64, left: Duration) -> FramePacing {
    if now_ms >= frame_deadline_ms {
        return FramePacing::Complete;
    }
    let frame_left = frame_deadline_ms - now_ms;
    let bounded = u64::from(wait_timeout_ms(left)).min(frame_left);
    FramePacing::Wait(u32::try_from(bounded).unwrap_or(MAX_WAIT_MS).max(1))
}

#[derive(Clone, Copy, PartialEq, Eq)]
/// Instruction from the paint callback to the `run` loop.
pub enum Control {
    /// Present this frame and request one more redraw, paced by the
    /// compositor, for continuous animation.
    Animate,
    /// Present this frame without requesting another, then block in
    /// `wait` until input, a configuration change or an external
    /// redraw asks for one. This is the resting state.
    Wait,
    /// Stop the loop. The scene built in this call is not presented.
    Exit,
}

/// State for one redraw, passed to the paint callback of `run`.
pub struct Frame<'a> {
    /// Buffer size in pixels. Drawing coordinates use this size.
    pub size: [f32; 2],
    /// Surface size in logical coordinates, before buffer scaling.
    /// This equals `size` at scale 1.
    pub logical_size: [f32; 2],
    /// Buffer pixels per logical unit, as preferred by the compositor.
    /// This is 1.0 on 1x displays and with compositors that send no
    /// preferred scale.
    pub buffer_scale: f32,
    /// True once when Space was pressed since the previous redraw.
    pub space_pressed: bool,
    /// Name of the Vulkan device presenting this frame.
    pub renderer: &'a CStr,
    /// Pointer and keyboard events dispatched before this redraw, in
    /// arrival order. The slice is drained from the window queue, so each
    /// event appears in exactly one frame. Escape still closes the window
    /// and its event is not delivered through `run`, because `run` never
    /// exposes the window to change that. Use `with_window` and
    /// `Window::set_close_on_escape` when Escape should reach the
    /// caller instead. Queued input never interrupts an outstanding
    /// frame callback, so animation pacing stays with the compositor.
    #[cfg(feature = "input")]
    pub events: &'a [InputEvent],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
/// Outcome of `Window::wait`, `Window::poll` or `Window::wait_until`.
pub enum Event {
    /// The window needs a redraw, including after a scale change.
    /// Present one frame for it. Requesting another frame first
    /// with `Window::request_frame` is only for continuous
    /// animation; without a request the window rests after the
    /// present until something asks for a redraw again.
    Redraw {
        /// Window size in pixels as [width, height].
        size: [i32; 2],
        /// True once when Space was pressed since the previous redraw.
        space_pressed: bool,
    },
    /// Nothing eligible is pending. `poll` returns this at once and
    /// `wait_until` returns it when its deadline passes. `wait`
    /// never returns it.
    ///
    /// What `Idle` licenses depends on the call that returned it.
    /// From `poll` it licenses nothing: do not present, or an
    /// external loop spins. From `wait_until` it means the
    /// scheduled work is due, and that work may present one frame,
    /// without requesting another, when no frame request is
    /// outstanding and `Window::size` is nonzero in both
    /// dimensions. An outstanding frame request or a zero-sized
    /// (minimized) window also reports `Idle` here: expiry does
    /// not pierce frame pacing and does not invent a drawable
    /// size, so in those states keep the work pending and let the
    /// redraw that the callback or the restore delivers present
    /// it. See `Window::wait_until` for the full contract.
    Idle,
    /// The window was closed. Close takes precedence over a redraw
    /// that is pending at the same time. With the `input` feature,
    /// events queued before the close can still be drained from the
    /// window.
    Close,
}

/// Borrowed native objects of the open window, for suites the core
/// does not implement such as clipboard, drag and drop or a custom
/// text input client. Get one from [`Window::native_handle`]. The
/// pointers stay owned by the core for the whole `with_window`
/// call and must never be destroyed, released or freed by the
/// caller. Use them only on the thread that runs the `with_window`
/// body, between `wait` calls, and destroy anything created from
/// them before the body returns. The handle itself is neither
/// `Send` nor `Sync`, so the type stops it from moving to another
/// thread. The guide states the full contract under external OS
/// integration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeHandle<'a> {
    /// Wayland display and surface proxies on this connection.
    #[cfg(target_os = "linux")]
    Wayland {
        /// The `wl_display` proxy. Bind further globals from a
        /// registry obtained through it.
        display: *mut c_void,
        /// The window `wl_surface` proxy.
        surface: *mut c_void,
        /// Ties the handle lifetime to the borrowed window.
        _borrow: PhantomData<&'a std::rc::Rc<()>>,
    },
    /// The Win32 window handle.
    #[cfg(target_os = "windows")]
    Win32 {
        /// The `HWND` of the window.
        hwnd: *mut c_void,
        /// Ties the handle lifetime to the borrowed window.
        _borrow: PhantomData<&'a std::rc::Rc<()>>,
    },
}

/// Pointer shape requested through [`Window::set_cursor`]. The
/// caller decides when each shape applies, usually from a hit test
/// on pointer motion. The backends resolve the theme image.
#[cfg(feature = "input")]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CursorShape {
    /// Platform default arrow.
    #[default]
    Default,
    /// Pointing hand for links and buttons.
    Pointer,
    /// Text caret for editable text.
    Text,
    /// Move or drag grip.
    Move,
    /// Horizontal resize.
    ResizeEw,
    /// Vertical resize.
    ResizeNs,
    /// Diagonal resize along the north-east to south-west axis.
    ResizeNesw,
    /// Diagonal resize along the north-west to south-east axis.
    ResizeNwse,
    /// No pointer shown over the window.
    Hidden,
}

/// Handle to the open window. Callers get it inside the `with_window`
/// callback, and it stays valid only for that call.
pub struct Window<'a>(&'a Connection);

impl Window<'_> {
    /// Buffer size in pixels. This is the drawing size, and the
    /// renderer presents at this size. A dimension is 0 when the
    /// logical size times the scale does not fit, and presentation
    /// then fails with `InvalidWindow` before allocating.
    pub fn size(&self) -> [i32; 2] {
        self.0.size()
    }

    /// Surface size in logical coordinates, before buffer scaling.
    pub fn logical_size(&self) -> [i32; 2] {
        self.0.logical_size()
    }

    /// Buffer size in pixels. Same value as [`Window::size`].
    pub fn pixel_size(&self) -> [i32; 2] {
        self.0.pixel_size()
    }

    /// Buffer pixels per logical unit, as preferred by the compositor.
    /// This is 1.0 on 1x displays, with v1 compositors and until the
    /// first preferred scale arrives. On compositors from version 3
    /// to 5 without fractional scaling, the scale follows the output
    /// under the surface instead.
    pub fn buffer_scale(&self) -> f32 {
        self.0.buffer_scale()
    }

    /// Borrowed native objects of this window. The returned handle
    /// borrows the window and cannot outlive the `with_window`
    /// call. See [`NativeHandle`] for what the caller may and may
    /// not do with the pointers.
    pub fn native_handle(&self) -> NativeHandle<'_> {
        self.0.native_handle()
    }

    /// Request a pointer shape over this window. The shape applies
    /// at once on Windows. On Wayland it applies through the
    /// cursor-shape protocol when the compositor offers it, using
    /// the serial of the latest pointer enter event, and a request
    /// made before any enter applies on the next one. Without that
    /// protocol only [`CursorShape::Hidden`] applies, through
    /// `wl_pointer.set_cursor` with no surface. Call it from
    /// pointer motion hit tests so the shape follows the content
    /// under the pointer.
    #[cfg(feature = "input")]
    pub fn set_cursor(&mut self, shape: CursorShape) {
        self.0.set_cursor(shape);
    }

    /// Block until input, a configuration change, a requested
    /// frame or an external redraw needs a redraw, or the window
    /// closes. Never returns [`Event::Idle`].
    pub fn wait(&mut self) -> DrawResult<Event> {
        self.0.wait()
    }

    /// Dispatch available platform events without blocking.
    /// [`Event::Idle`] here licenses no present; see [`Event`].
    pub fn poll(&mut self) -> DrawResult<Event> {
        self.0.poll()
    }

    /// Wait like [`Window::wait`], but no longer than `deadline`.
    ///
    /// This is for work that becomes due on a schedule while the
    /// window is otherwise idle: a blinking cursor, a clock, a
    /// periodic refresh. Keep the schedule in absolute time and pass
    /// the next due instant, for example `next += Duration::from_millis(500)`
    /// after each blink, so late returns do not accumulate drift.
    /// No thread, timer or `wake` handle is needed to wait for time.
    ///
    /// The contract:
    ///
    /// - An eligible event that is available before the deadline is
    ///   returned as soon as it arrives, exactly as `wait` returns
    ///   it. Close takes precedence over a pending redraw.
    /// - If nothing eligible arrives, the call returns
    ///   [`Event::Idle`] at the deadline. Expiry never fabricates a
    ///   redraw, but it does license presenting one frame for the
    ///   work that became due, provided no frame request is
    ///   outstanding and `Window::size` is nonzero in both
    ///   dimensions. Present that frame *without* calling
    ///   `request_frame`: a request asks for one more redraw at
    ///   the next refresh, so requesting after every scheduled
    ///   present turns the blink into a refresh-rate loop and the
    ///   window never rests. Without a request, the next
    ///   `wait_until` blocks until its deadline or an eligible
    ///   event, which is the resting state this method exists for.
    ///   If a frame request is outstanding or the size is zero,
    ///   do not present: keep the work dirty and block again with
    ///   the next future deadline (or `wait`), and the redraw
    ///   that the callback or the restore eventually delivers
    ///   presents it. Re-waiting on the same past deadline would
    ///   spin until that redraw arrives.
    /// - A deadline that has already passed performs at most one
    ///   non-blocking dispatch, like `poll`, and returns whatever it
    ///   finds or `Idle`.
    /// - Interruptions and irrelevant platform messages do not move
    ///   the deadline. The remainder is recomputed from the same
    ///   `Instant` after each one, and a flood of messages cannot
    ///   extend the wait past the deadline plus bounded dispatch
    ///   work. Each consultation dispatches a bounded batch, so a
    ///   close queued behind a flood larger than one batch can
    ///   deliver on the next call instead of this one.
    /// - The return can land slightly after the deadline: native
    ///   waits take whole milliseconds, rounded up, and the operating
    ///   system may add its own timer granularity. On Windows the
    ///   default timer resolution can add roughly 15 ms and this
    ///   method does not change the process-wide resolution. Treat
    ///   the deadline as "not before, as soon as practical after",
    ///   never as a hard real-time guarantee.
    /// - A deadline far in the future is waited out in bounded
    ///   native waits that recompute the remainder, never as an
    ///   infinite wait, so events still interrupt it at once.
    ///
    /// Frame pacing still applies. While a frame request is
    /// outstanding, input and external
    /// redraw requests wait for it as they do in `wait`, but the
    /// deadline still bounds the call and expiry returns `Idle`
    /// without consuming the pending redraw. On Windows the timed
    /// wait never blocks in the compositor flush, which has no
    /// timeout; it waits until the earlier of the deadline and the
    /// nominal frame deadline, then delivers the redraw. Continuous
    /// animation that wants exact compositor pacing should keep
    /// using `wait` with `request_frame`.
    pub fn wait_until(&mut self, deadline: Instant) -> DrawResult<Event> {
        self.0.wait_until(deadline)
    }

    /// Get a handle that can request a redraw from another thread.
    /// The first call creates one native signal. Later calls share it.
    /// Returns [`crate::Error::Wake`] if creation fails, or
    /// [`crate::Error::Disconnected`] after the window closes.
    #[cfg(feature = "wake")]
    pub fn redraw_handle(&mut self) -> DrawResult<RedrawHandle> {
        self.0.redraw_handle()
    }

    /// Remove queued input events in arrival order and return how many
    /// were copied. Events beyond `out` stay queued. Call this after
    /// `wait` or `poll` reports a redraw, and also after `Close` to read
    /// events queued before the close, including Escape. Dropped events
    /// and resets under queue pressure are counted by `dropped_input`.
    #[cfg(feature = "input")]
    pub fn drain_input(&mut self, out: &mut [InputEvent]) -> usize {
        self.0.drain_input(out)
    }

    #[cfg(feature = "input")]
    /// Input events dropped or reset under queue pressure since the
    /// window opened. Drops and resets count together.
    pub fn dropped_input(&self) -> u32 {
        self.0.dropped_input()
    }

    /// Choose whether a fresh Escape press closes this window.
    ///
    /// The default is `true`, which is the behavior without this
    /// call and without the `input` feature: the press closes the
    /// window, and its key event stays queued for `drain_input`
    /// after `Close`. Pass `false` to receive Escape as an ordinary
    /// key instead, for example to cancel a drag or open a pause
    /// menu: press, repeat and release arrive as `InputEvent::Key`
    /// like any other key, including `HeldKey` when Escape is
    /// already down as focus arrives, a synthesized release when
    /// focus leaves, and `Reset` under queue pressure. Repeat
    /// delivery follows each platform's rule for every key, so
    /// Wayland queues repeats as further presses and Windows
    /// suppresses them.
    ///
    /// The policy is per window, never global, and applies to
    /// Escape presses dispatched after the call. Call it before the
    /// first `wait`, `poll` or `wait_until` in the `with_window`
    /// body to cover the first press the loop dispatches. A press
    /// dispatched while the window is being created, before the
    /// body runs, still uses the default. It does
    /// not cancel a close that was already received, from Escape
    /// under the old policy, the close button, Alt+F4, `WM_QUIT` or
    /// the compositor, and those sources close the window under
    /// either policy. Toggling while Escape is held is safe:
    /// repeats and the release never close, only the next fresh
    /// press under an enabled policy does. Space and its
    /// `space_pressed` flag are unaffected.
    ///
    /// `run` does not expose the window, so its Escape always
    /// closes. A caller that needs Escape as input drives the
    /// manual `with_window` loop and sets the policy there.
    #[cfg(feature = "input")]
    pub fn set_close_on_escape(&mut self, enabled: bool) {
        self.0.set_close_on_escape(enabled);
    }

    /// Request one more redraw, paced by the compositor.
    ///
    /// Call this immediately before presenting a frame only when
    /// another frame should follow it at the next refresh, as in
    /// continuous animation: the callback itself delivers that
    /// next [`Event::Redraw`], even if nothing else changed.
    /// Presenting never requires a request. An idle or scheduled
    /// present (after a redraw, or after `wait_until` expiry)
    /// must not request, or the callback wakes the loop at
    /// refresh rate and the window never rests. While a request
    /// is outstanding, input, configuration changes and external
    /// redraws wait for it, so their redraw coalesces with the
    /// requested one. A second call while one is outstanding
    /// coalesces into it and still delivers a single redraw.
    pub fn request_frame(&mut self) -> DrawResult {
        self.0.request_frame()
    }
}

/// GPU renderer bound to one window session. Get one from the
/// `with_window` callback. Dropping it ends the session and releases
/// every texture it owns.
pub struct Renderer<'a, const N: usize = 3> {
    gpu: Gpu<'a, N>,
    failed: bool,
}

/// Only loss of the device, context or surface ends the session from a
/// texture operation. Stale handles and invalid images are caller errors
/// and leave the renderer usable.
#[cfg(any(feature = "textures", test))]
fn texture_loss(error: crate::Error) -> bool {
    matches!(error, crate::Error::DeviceLost | crate::Error::SurfaceLost)
}

/// Validate explicit views and instance transforms for layers that
/// would draw. The renderer calls this before clearing, so a bad
/// transform fails before any layer is submitted.
#[cfg(feature = "mesh3d")]
pub(super) fn validate_mesh_layers<const N: usize>(
    scene: &crate::Composition<'_, N>,
) -> DrawResult {
    for layer in &scene.layers {
        match layer {
            crate::Layer::WorldView(batch, view) if !batch.vertices().is_empty() => {
                view.validate().map_err(|_| crate::Error::InvalidCamera)?;
            }
            crate::Layer::IndexedWorld(mesh, instances, view)
                if !instances.is_empty() && !mesh.indices().is_empty() =>
            {
                if let Some(view) = view {
                    view.validate().map_err(|_| crate::Error::InvalidCamera)?;
                }
                for instance in *instances {
                    instance.validate()?;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

impl<const N: usize> Renderer<'_, N> {
    /// Backend name for this session. Returns `unknown` after the
    /// session has ended.
    pub fn name(&self) -> &CStr {
        if self.failed {
            return c"unknown";
        }
        self.gpu.renderer()
    }

    fn check(&self) -> DrawResult {
        if self.failed {
            Err(crate::Error::Presentation)
        } else {
            Ok(())
        }
    }

    #[cfg(feature = "textures")]
    fn latch_loss<T>(&mut self, result: DrawResult<T>) -> DrawResult<T> {
        if let Err(error) = &result
            && texture_loss(*error)
        {
            self.failed = true;
        }
        result
    }

    /// Upload an image into a new GPU texture slot owned by this renderer.
    /// The handle stays valid until [`Renderer::destroy_texture`] or until
    /// this renderer is dropped. Presenting a handle from another renderer
    /// returns `Error::InvalidTexture`.
    #[cfg(feature = "textures")]
    pub fn create_texture(&mut self, image: &crate::Image) -> DrawResult<crate::Texture> {
        self.check()?;
        let result = self.gpu.create_texture(image);
        self.latch_loss(result)
    }

    /// Upload an immutable coverage atlas. Sampling yields white RGB
    /// and glyph coverage in alpha. Hardware without single-channel
    /// filtering gets an RGBA copy. Destroy the handle with
    /// [`Renderer::destroy_texture`] when the font is no longer needed.
    #[cfg(all(feature = "textures", feature = "vector-font"))]
    pub fn create_font_texture(&mut self, font: &crate::VectorFont) -> DrawResult<crate::Texture> {
        self.check()?;
        let result = self.gpu.create_font_texture(font.coverage());
        self.latch_loss(result)
    }

    /// Re-upload an image into its texture when its revision changed since
    /// the last upload. An unchanged revision is a no-op and allocates
    /// nothing. Edits made through `Image::write_rect` or `Image::edit_rect`
    /// upload only their bounding rectangle when this texture's history
    /// still covers them, and the whole image otherwise. The image must be
    /// the one the texture was created from. A font texture created by
    /// `Renderer::create_font_texture` has no image source and rejects
    /// every update here with `Error::InvalidImage`.
    #[cfg(feature = "textures")]
    pub fn update_texture(&mut self, texture: crate::Texture, image: &crate::Image) -> DrawResult {
        self.check()?;
        let result = self.gpu.update_texture(texture, image);
        self.latch_loss(result)
    }

    /// Free a texture slot. Later textures may reuse the slot, but old
    /// handles stay invalid through the generation counter. After a
    /// failed session this does not touch the backend. Dropping the
    /// renderer releases every texture it still owns.
    #[cfg(feature = "textures")]
    pub fn destroy_texture(&mut self, texture: crate::Texture) -> DrawResult {
        self.check()?;
        let result = self.gpu.destroy_texture(texture);
        self.latch_loss(result)
    }

    /// Present one composition. Any failed submission ends the session,
    /// including errors raised after the backend acquired work, so later
    /// calls return `Error::Presentation` without touching it again. Drop
    /// this renderer and reopen the window to start a new session.
    pub fn present(&mut self, frame: &crate::Composition<'_, N>) -> DrawResult {
        self.check()?;
        let result = self.gpu.render(frame);
        self.failed = result.is_err();
        result
    }
}

/// The scoped borrow keeps the platform dispatch state stable until the GPU drops.
pub fn with_window<const N: usize, T>(
    title: &CStr,
    size: [u16; 2],
    body: impl FnOnce(&mut Window<'_>, &mut Renderer<'_, N>) -> DrawResult<T>,
) -> DrawResult<T> {
    Connection::with_window(title, size, |connection| {
        let mut renderer = Renderer {
            gpu: Gpu::open(connection)?,
            failed: false,
        };
        body(&mut Window(connection), &mut renderer)
    })
}

/// Open a window and drive it from a paint callback until the callback
/// returns [`Control::Exit`], the window closes, or a call fails.
///
/// Each redraw resets the scene, keeping retained geometry, and calls
/// `paint` with the frame state. Unless `paint` returns `Exit`, the scene
/// is presented after the callback returns. `Exit` stops the loop without
/// presenting that call's scene. [`Control::Animate`] also requests
/// one more redraw before presentation, for continuous animation.
/// [`Control::Wait`] requests nothing, so the window rests until
/// input, a configuration change or an external redraw.
///
/// An error from `paint`, from waiting, or from presentation stops the
/// loop and is returned. Closing the window ends the loop with `Ok(())`.
/// Escape closes here, because the callback never sees the window;
/// `with_window` plus `Window::set_close_on_escape` is the route to
/// Escape as ordinary input. Title and size are checked before
/// connecting. See [`Window::wait`] and the `Error` variants for the
/// failures that opening can return.
pub fn run(
    title: &CStr,
    size: [u16; 2],
    mut paint: impl FnMut(Frame<'_>, &mut Scene) -> DrawResult<Control>,
) -> DrawResult {
    with_window::<3, _>(title, size, |window, renderer| {
        let mut scene = Scene::default();
        #[cfg(feature = "input")]
        let mut events = [InputEvent::PointerLeave; INPUT_QUEUE_CAPACITY];
        while let Event::Redraw {
            size,
            space_pressed,
        } = window.wait()?
        {
            #[cfg(feature = "input")]
            let count = window.drain_input(&mut events);
            let name = renderer.name();
            let frame = Frame {
                size: size.map(|n| n as f32),
                logical_size: window.logical_size().map(|n| n as f32),
                buffer_scale: window.buffer_scale(),
                space_pressed,
                renderer: name,
                #[cfg(feature = "input")]
                events: &events[..count],
            };
            scene.reset();
            match paint(frame, &mut scene)? {
                Control::Exit => break,
                Control::Animate => window.request_frame()?,
                Control::Wait => {}
            }
            // The frame above borrows the renderer name, so this loop
            // submits through the GPU directly. An error still ends the
            // session here, because it propagates out of with_window.
            renderer.gpu.render(&scene.composition())?;
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::{
        FramePacing, MAX_WAIT_MS, NOMINAL_FRAME_MS, capped_wait, frame_pacing, remaining,
        texture_loss, wait_timeout_ms,
    };
    use crate::Error;
    use std::time::{Duration, Instant};

    #[test]
    fn deadline_arithmetic_with_a_controllable_clock() {
        let base = Instant::now();
        // Past and exactly-now deadlines are expired.
        assert_eq!(remaining(base, base + Duration::from_millis(1)), None);
        assert_eq!(remaining(base, base), None);
        // Sub-millisecond remainders survive and round up to 1 ms,
        // never down to a spinning zero timeout.
        let left = remaining(base + Duration::from_nanos(400_000), base).unwrap();
        assert_eq!(left, Duration::from_nanos(400_000));
        assert_eq!(wait_timeout_ms(left), 1);
        assert_eq!(wait_timeout_ms(Duration::from_nanos(1)), 1);
        assert_eq!(wait_timeout_ms(Duration::from_millis(500)), 500);
        assert_eq!(wait_timeout_ms(Duration::from_micros(500_001)), 501);
        assert_eq!(wait_timeout_ms(Duration::from_secs(60)), 60_000);
        // Interruptions recompute from the same absolute deadline:
        // waking 200 ms into a 500 ms wait leaves 300 ms, not a
        // fresh 500 ms, however often it happens.
        let deadline = base + Duration::from_millis(500);
        for elapsed_ms in [0, 1, 200, 499] {
            let left = remaining(deadline, base + Duration::from_millis(elapsed_ms)).unwrap();
            assert_eq!(left, Duration::from_millis(500 - elapsed_ms));
        }
        assert_eq!(remaining(deadline, deadline), None);
        // Absurd deadlines cap at the bounded native wait instead of
        // wrapping into the infinite sentinel or overflowing.
        let far = remaining(base + Duration::from_secs(100 * 365 * 24 * 3600), base).unwrap();
        assert_eq!(wait_timeout_ms(far), MAX_WAIT_MS);
        assert_eq!(wait_timeout_ms(Duration::MAX), MAX_WAIT_MS);
        assert_eq!(
            capped_wait(Duration::from_millis(500)),
            Duration::from_millis(500)
        );
        assert_eq!(
            capped_wait(Duration::MAX),
            Duration::from_millis(u64::from(MAX_WAIT_MS))
        );
        assert_ne!(MAX_WAIT_MS, u32::MAX, "cap must not be INFINITE");
        assert!(MAX_WAIT_MS <= i32::MAX as u32, "cap must fit poll");
    }

    #[test]
    fn frame_pacing_bounds_the_wait_by_deadline_and_frame() {
        // The generic bounds, once: a far caller deadline wakes
        // for the frame, a near one wakes for the deadline and
        // leaves the frame pending, a sub-millisecond remainder
        // still waits a whole millisecond instead of spinning,
        // and a passed nominal deadline completes at once.
        let frame_deadline = 1_000 + NOMINAL_FRAME_MS;
        assert_eq!(
            frame_pacing(1_000, frame_deadline, Duration::from_millis(500)),
            FramePacing::Wait(16)
        );
        assert_eq!(
            frame_pacing(1_000, frame_deadline, Duration::from_millis(8)),
            FramePacing::Wait(8)
        );
        assert_eq!(
            frame_pacing(1_000, frame_deadline, Duration::from_micros(400)),
            FramePacing::Wait(1)
        );
        assert_eq!(
            frame_pacing(frame_deadline, frame_deadline, Duration::from_secs(60)),
            FramePacing::Complete
        );
        // A tick count near wraparound with a saturated frame
        // deadline still bounds the wait instead of overflowing.
        assert_eq!(
            frame_pacing(u64::MAX - 10, u64::MAX, Duration::from_secs(3600)),
            FramePacing::Wait(10)
        );
        assert_eq!(
            frame_pacing(0, u64::MAX, Duration::MAX),
            FramePacing::Wait(MAX_WAIT_MS)
        );
    }

    /// One simulated timed wait on Windows: a frame was requested
    /// at tick 1000 ms, aligned with a display refresh, and the
    /// caller's deadline is exactly one refresh period later.
    /// Returns the event sequence (`Idle` for expiry, `Redraw`
    /// for frame completion; after an expiry the caller waits
    /// again with a far deadline, as the blink loop does), the
    /// tick at which expiry fired, and how many refreshes had
    /// already passed when the frame completed. The clock only
    /// advances by the waits `frame_pacing` prescribes, in whole
    /// milliseconds like the native tick.
    fn simulate_one_period(hz: u64) -> (Vec<&'static str>, Option<u64>, u64) {
        let period = Duration::from_micros(1_000_000 / hz);
        let frame_deadline = 1_000 + NOMINAL_FRAME_MS;
        let mut now_ms = 1_000;
        let mut elapsed = Duration::ZERO;
        let mut deadline = period;
        let mut events = Vec::new();
        let mut idle_at = None;
        for _ in 0..8 {
            if elapsed >= deadline && idle_at.is_none() {
                events.push("Idle");
                idle_at = Some(now_ms);
                deadline = Duration::from_millis(500);
            }
            match frame_pacing(now_ms, frame_deadline, deadline - elapsed) {
                FramePacing::Complete => {
                    events.push("Redraw");
                    let refreshes = elapsed.as_micros() as u64 / period.as_micros() as u64;
                    return (events, idle_at, refreshes);
                }
                FramePacing::Wait(ms) => {
                    now_ms += u64::from(ms);
                    elapsed += Duration::from_millis(u64::from(ms));
                }
            }
        }
        panic!("{hz} Hz simulation did not complete: {events:?}");
    }

    #[test]
    fn frame_pacing_simulation_distinguishes_refresh_rates() {
        // The nominal 16 ms is a fixed 60 Hz approximation, so a
        // deadline one refresh period out races the frame
        // differently per panel. Assertions are on event order,
        // whole-millisecond ticks and refresh counts, never on
        // sub-millisecond phase.
        //
        // 60 Hz (16.7 ms period): the nominal deadline lands
        // before the first refresh and before the caller's
        // deadline, so the frame wins and no expiry fires.
        let (events, idle_at, refreshes) = simulate_one_period(60);
        assert_eq!(events, ["Redraw"]);
        assert_eq!(idle_at, None);
        assert_eq!(refreshes, 0, "delivered before the first refresh");
        //
        // 78 Hz (12.8 ms period, R36S-class panel): the caller's
        // deadline expires first, rounded up to the 13 ms tick,
        // with the frame still pending; the frame then completes
        // after that refresh has passed, so it can only appear
        // at the following one.
        let (events, idle_at, refreshes) = simulate_one_period(78);
        assert_eq!(events, ["Idle", "Redraw"]);
        assert_eq!(idle_at, Some(1_013));
        assert_eq!(refreshes, 1, "one refresh missed");
        //
        // 120 Hz (8.3 ms period): expiry fires a tick earlier
        // still, and completion at 16 ms lands just before the
        // second refresh, so timed animation runs at every
        // other refresh.
        let (events, idle_at, refreshes) = simulate_one_period(120);
        assert_eq!(events, ["Idle", "Redraw"]);
        assert_eq!(idle_at, Some(1_009));
        assert_eq!(refreshes, 1, "every other refresh");

        // Sustained timed animation: ten back-to-back requests,
        // each completed by the nominal deadline, span the same
        // 160 ms at every rate, while the display refreshes a
        // rate-dependent number of times in that span. At 60 Hz
        // delivery slightly outruns the panel; at 78 Hz and
        // 120 Hz it falls behind, which is the documented price
        // of a bounded wait. Exact pacing stays with `wait`,
        // which blocks in the compositor flush.
        for (hz, expected_refreshes) in [(60, 9), (78, 12), (120, 19)] {
            let period_us = 1_000_000 / hz;
            let mut now_ms = 1_000;
            for _ in 0..10 {
                let frame_deadline = now_ms + NOMINAL_FRAME_MS;
                match frame_pacing(now_ms, frame_deadline, Duration::from_millis(500)) {
                    FramePacing::Wait(ms) => now_ms += u64::from(ms),
                    FramePacing::Complete => panic!("{hz} Hz completed without waiting"),
                }
                assert_eq!(
                    frame_pacing(now_ms, frame_deadline, Duration::from_millis(500)),
                    FramePacing::Complete,
                    "{hz} Hz"
                );
            }
            assert_eq!(now_ms, 1_160, "{hz} Hz: ten nominal periods");
            let refreshes = (now_ms - 1_000) * 1_000 / period_us;
            assert_eq!(refreshes, expected_refreshes, "{hz} Hz");
        }
    }

    #[test]
    fn only_loss_ends_the_session_from_a_texture_operation() {
        assert!(texture_loss(Error::DeviceLost));
        assert!(texture_loss(Error::SurfaceLost));
        for error in [Error::OutOfMemory, Error::Vulkan(-1), Error::Presentation] {
            assert!(!texture_loss(error), "{error:?}");
        }
        #[cfg(feature = "textures")]
        for error in [Error::InvalidImage, Error::InvalidTexture] {
            assert!(!texture_loss(error), "{error:?}");
        }
    }
}
