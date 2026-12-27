#[cfg(test)]
mod checks;
#[cfg(feature = "clipboard")]
mod clipboard;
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
    ($apply:ident) => {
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

        /// Remove queued input events in arrival order. The queue is not
        /// drained by `wait` or `poll`, so a caller that ignores the return
        /// value of this method keeps the events for the next redraw.
        #[cfg(feature = "input")]
        pub fn drain_input<'a>(&self, out: &'a mut [InputEvent]) -> &'a [InputEvent] {
            let count = self.state.input.borrow_mut().drain_into(out);
            &out[..count]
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

        pub fn set_min_size(&self, size: Option<[u16; 2]>) -> DrawResult {
            check_bound(size)?;
            let minimum = size.map_or([0, 0], |size| [i32::from(size[0]), i32::from(size[1])]);
            self.$apply(minimum, self.state.max_size.get())
        }

        pub fn set_max_size(&self, size: Option<[u16; 2]>) -> DrawResult {
            check_bound(size)?;
            let maximum = size.map_or([0, 0], |size| [i32::from(size[0]), i32::from(size[1])]);
            self.$apply(self.state.min_size.get(), maximum)
        }

        #[cfg(test)]
        pub fn with_window<T>(
            title: &CStr,
            size: [u16; 2],
            use_window: impl FnOnce(&Self) -> DrawResult<T>,
        ) -> DrawResult<T> {
            Self::with_window_options(&WindowOptions::new(title, size), use_window)
        }
    };
}

#[cfg(target_os = "windows")]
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

/// Title and initial size checks shared by both window backends.
/// An empty dimension, an overlong title, or a title that is not
/// valid UTF-8 fails before any native connection is attempted.
pub(super) fn check_window(title: &CStr, [w, h]: [u16; 2]) -> DrawResult {
    if w == 0 || h == 0 {
        return Err(crate::Error::InvalidWindow);
    }
    check_title(title)
}

/// The title checks shared by window creation and `Window::set_title`.
pub(super) fn check_title(title: &CStr) -> DrawResult {
    if title.to_bytes().len() > 1024 || title.to_str().is_err() {
        return Err(crate::Error::InvalidWindow);
    }
    Ok(())
}

/// Who draws the window frame. The compositor draws it for
/// [`Decorations::ServerSide`](Self::ServerSide), which is the
/// title bar with minimize, maximize and close controls that KWin
/// and other compositors give normal applications. The window draws
/// it for [`Decorations::ClientSide`](Self::ClientSide), which
/// leaves the whole frame to the game or application. A compositor
/// may enforce a different mode than the one requested. Query
/// [`Window::decorations`] for the mode in effect.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Decorations {
    /// The compositor draws the title bar and its controls.
    #[default]
    ServerSide,
    /// The window draws its own frame, or none at all.
    ClientSide,
}

/// How a continuous animation loop is paced after
/// [`Window::request_frame`] asks for one more redraw. The choice is
/// fixed when the window opens, through [`WindowOptions::pacing`],
/// because the GPU presenter reads it to pick the swapchain present
/// mode before the first frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Pacing {
    /// The compositor paces the loop. A frame request completes
    /// on its frame callback (on the compositor flush on Windows),
    /// so a continuous loop presents one frame per refresh period
    /// while the async present queue still overlaps submission
    /// with execution. A callback the compositor drops fails open
    /// after a grace period instead of wedging the window. This
    /// is the default.
    #[default]
    Compositor,
    /// Presentation itself paces the loop, with no compositor frame
    /// callback in between. On Wayland a frame request creates no
    /// callback object at all and completes on the next presented
    /// frame, so the loop runs at swapchain acquisition pace, which
    /// is ahead of the refresh rate under mailbox presentation. The
    /// GPU presenter prefers mailbox here too, and falls back to
    /// immediate presentation, which can tear, only when mailbox is
    /// unavailable and immediate is offered. The compositor discards
    /// the frames it does not show, CPU and GPU cost rise with the
    /// extra presents, and a compositor that applies commits lazily
    /// may misbehave when presented to at an extreme rate. A
    /// workload that stops requesting frames rests exactly as it
    /// does under [`Pacing::Compositor`].
    Unlocked,
}

/// Creation choices for one window. Build with
/// [`WindowOptions::new`], assign the fields that differ, and pass
/// the result to [`with_window_options`] or [`run_with_options`].
/// Every field set here is validated before any native connection
/// opens, so a rejected option set creates no window. Sizes are
/// logical units, like the size the plain `run` and `with_window`
/// calls always took.
pub struct WindowOptions<'a> {
    /// Window title. The creation title checks apply.
    pub title: &'a CStr,
    /// Application identifier for grouping and icon lookup. On
    /// Wayland this should match the basename of the application's
    /// desktop file without the extension, for example
    /// `org.example.Game` beside `org.example.Game.desktop`. The
    /// compositor uses it to group windows in the task bar and to
    /// find their icon. `None` sends `risco`, the identifier the
    /// plain entry points have always used. Windows has no
    /// equivalent and ignores the value.
    pub app_id: Option<&'a CStr>,
    /// Initial size in logical units. Both dimensions must be
    /// nonzero.
    pub size: [u16; 2],
    /// Smallest size the compositor should offer, in logical
    /// units. `None` leaves the dimension unconstrained. A zero
    /// dimension is rejected instead of reading as unconstrained.
    pub min_size: Option<[u16; 2]>,
    /// Largest size the compositor should offer, in logical
    /// units. `None` leaves the dimension unconstrained.
    pub max_size: Option<[u16; 2]>,
    /// Whether the user may resize the window by its edges. The
    /// default is `true`. `false` fixes the window at `size` by
    /// setting both size bounds to it and refuses explicit bounds.
    pub resizable: bool,
    /// Who draws the window frame. The default,
    /// [`Decorations::ServerSide`], asks the compositor for its
    /// title bar and controls. [`Decorations::ClientSide`] asks
    /// for none, for a game that draws its own frame or none.
    pub decorations: Decorations,
    /// Start maximized. The compositor may still refuse. Setting
    /// both this and `fullscreen` is rejected.
    pub maximized: bool,
    /// Start fullscreen. On Wayland the compositor picks the
    /// output and any mode. On Windows the window fills the
    /// monitor without a frame. Setting both this and
    /// `maximized` is rejected.
    pub fullscreen: bool,
    /// How a frame request paces a continuous loop. The default,
    /// [`Pacing::Compositor`], keeps the compositor frame callback
    /// in the loop. [`Pacing::Unlocked`] presents ahead of refresh
    /// at swapchain pace and costs more CPU and GPU time doing it.
    pub pacing: Pacing,
}

impl<'a> WindowOptions<'a> {
    /// Options for a decorated, resizable window of `size` with no
    /// size bounds beyond `resizable`. Assign fields to differ.
    pub fn new(title: &'a CStr, size: [u16; 2]) -> Self {
        Self {
            title,
            app_id: None,
            size,
            min_size: None,
            max_size: None,
            resizable: true,
            decorations: Decorations::ServerSide,
            maximized: false,
            fullscreen: false,
            pacing: Pacing::Compositor,
        }
    }

    /// Check every field, including the size bound pair and the
    /// maximized and fullscreen pair. A failure returns
    /// [`crate::Error::InvalidWindow`] and leaves nothing open.
    pub fn validate(&self) -> DrawResult {
        check_window(self.title, self.size)?;
        if let Some(app_id) = self.app_id
            && (app_id.to_bytes().is_empty()
                || app_id.to_bytes().len() > 1024
                || app_id.to_str().is_err())
        {
            return Err(crate::Error::InvalidWindow);
        }
        for bound in [self.min_size, self.max_size] {
            if let Some(size) = bound
                && (size[0] == 0 || size[1] == 0)
            {
                return Err(crate::Error::InvalidWindow);
            }
        }
        if let (Some(min), Some(max)) = (self.min_size, self.max_size)
            && (min[0] > max[0] || min[1] > max[1])
        {
            return Err(crate::Error::InvalidWindow);
        }
        if !self.resizable && (self.min_size.is_some() || self.max_size.is_some()) {
            return Err(crate::Error::InvalidWindow);
        }
        if self.maximized && self.fullscreen {
            return Err(crate::Error::InvalidWindow);
        }
        Ok(())
    }
}

/// Effective size bounds for validated options, as signed logical
/// dimensions. A zero dimension means unconstrained, which is how
/// both backends store the pair. A fixed window bounds itself.
pub(super) fn options_bounds(options: &WindowOptions<'_>) -> ([i32; 2], [i32; 2]) {
    if !options.resizable {
        let size = [i32::from(options.size[0]), i32::from(options.size[1])];
        return (size, size);
    }
    let bound = |size: Option<[u16; 2]>| {
        size.map_or([0, 0], |size| [i32::from(size[0]), i32::from(size[1])])
    };
    (bound(options.min_size), bound(options.max_size))
}

/// Validate one runtime size bound against the bound already in
/// effect. A zero dimension is unconstrained on that axis. The
/// pair is rejected before anything is sent, because a Wayland
/// compositor treats a minimum above the maximum as a protocol
/// error and drops the connection.
pub(super) fn check_bound_pair(minimum: [i32; 2], maximum: [i32; 2]) -> DrawResult {
    for axis in 0..2 {
        let (min, max) = (minimum[axis], maximum[axis]);
        if min < 0 || max < 0 || (min > 0 && max > 0 && min > max) {
            return Err(crate::Error::InvalidWindow);
        }
    }
    Ok(())
}

/// Validate one optional runtime bound. `Some` needs both
/// dimensions nonzero, matching creation.
pub(super) fn check_bound(size: Option<[u16; 2]>) -> DrawResult {
    match size {
        Some([w, h]) if w > 0 && h > 0 => Ok(()),
        Some(_) => Err(crate::Error::InvalidWindow),
        None => Ok(()),
    }
}

/// Window state reported by the compositor in its latest
/// configuration. The bits mirror the `xdg_toplevel.state`
/// values. Windows derives the same bits from its own messages,
/// where a bit with no counterpart stays clear.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WindowState(u32);

impl WindowState {
    /// The window is maximized.
    pub const MAXIMIZED: Self = Self(1 << 0);
    /// The window is fullscreen.
    pub const FULLSCREEN: Self = Self(1 << 1);
    /// The window is being resized by the user.
    pub const RESIZING: Self = Self(1 << 2);
    /// The window is the active one. On Wayland this does not by
    /// itself mean keyboard or pointer focus.
    pub const ACTIVATED: Self = Self(1 << 3);
    /// The window's left edge is tiled against another window.
    pub const TILED_LEFT: Self = Self(1 << 4);
    /// The window's right edge is tiled against another window.
    pub const TILED_RIGHT: Self = Self(1 << 5);
    /// The window's top edge is tiled against another window.
    pub const TILED_TOP: Self = Self(1 << 6);
    /// The window's bottom edge is tiled against another window.
    pub const TILED_BOTTOM: Self = Self(1 << 7);
    /// Repaint is suspended, for example while occluded or locked.
    pub const SUSPENDED: Self = Self(1 << 8);

    /// Whether the window is maximized.
    pub const fn is_maximized(self) -> bool {
        self.0 & Self::MAXIMIZED.0 != 0
    }

    /// Whether the window is fullscreen.
    pub const fn is_fullscreen(self) -> bool {
        self.0 & Self::FULLSCREEN.0 != 0
    }

    /// Whether the user is resizing the window.
    pub const fn is_resizing(self) -> bool {
        self.0 & Self::RESIZING.0 != 0
    }

    /// Whether the window is the active one.
    pub const fn is_activated(self) -> bool {
        self.0 & Self::ACTIVATED.0 != 0
    }

    /// Whether the left edge is tiled.
    pub const fn is_tiled_left(self) -> bool {
        self.0 & Self::TILED_LEFT.0 != 0
    }

    /// Whether the right edge is tiled.
    pub const fn is_tiled_right(self) -> bool {
        self.0 & Self::TILED_RIGHT.0 != 0
    }

    /// Whether the top edge is tiled.
    pub const fn is_tiled_top(self) -> bool {
        self.0 & Self::TILED_TOP.0 != 0
    }

    /// Whether the bottom edge is tiled.
    pub const fn is_tiled_bottom(self) -> bool {
        self.0 & Self::TILED_BOTTOM.0 != 0
    }

    /// Whether repaint is suspended.
    pub const fn is_suspended(self) -> bool {
        self.0 & Self::SUSPENDED.0 != 0
    }

    /// Whether no state bit is set.
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Whether every bit of `other` is set in this state.
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// Map `xdg_toplevel.state` wire values to bits. Unknown
    /// values are ignored, so a newer compositor cannot break an
    /// older build.
    #[cfg(any(target_os = "linux", test))]
    pub(crate) fn from_wire(values: &[u32]) -> Self {
        let mut state = Self(0);
        for &value in values {
            state.0 |= match value {
                1 => Self::MAXIMIZED.0,
                2 => Self::FULLSCREEN.0,
                3 => Self::RESIZING.0,
                4 => Self::ACTIVATED.0,
                5 => Self::TILED_LEFT.0,
                6 => Self::TILED_RIGHT.0,
                7 => Self::TILED_TOP.0,
                8 => Self::TILED_BOTTOM.0,
                9 => Self::SUSPENDED.0,
                _ => 0,
            };
        }
        state
    }

    /// Set one bit. Internal bookkeeping for the Windows backend,
    /// which derives the state from messages instead of an array.
    #[cfg(target_os = "windows")]
    pub(crate) const fn with_bit(mut self, bit: Self, set: bool) -> Self {
        if set {
            self.0 |= bit.0;
        } else {
            self.0 &= !bit.0;
        }
        self
    }
}

impl core::ops::BitOr for WindowState {
    type Output = Self;

    fn bitor(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

impl core::ops::BitOrAssign for WindowState {
    fn bitor_assign(&mut self, other: Self) {
        self.0 |= other.0;
    }
}

/// Window operations the compositor advertised support for. On
/// Wayland these are the `xdg_toplevel.wm_capabilities` values,
/// present only with compositor protocol version 5 or later.
/// Windows reports the operations its window style allows. A
/// request outside this set is ignored by the compositor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WindowCapabilities(u32);

impl WindowCapabilities {
    /// Showing the window menu is supported.
    pub const WINDOW_MENU: Self = Self(1 << 0);
    /// Maximizing is supported.
    pub const MAXIMIZE: Self = Self(1 << 1);
    /// Fullscreen is supported.
    pub const FULLSCREEN: Self = Self(1 << 2);
    /// Minimizing is supported.
    pub const MINIMIZE: Self = Self(1 << 3);

    /// Whether the window menu can be shown.
    pub const fn can_show_window_menu(self) -> bool {
        self.0 & Self::WINDOW_MENU.0 != 0
    }

    /// Whether the window can be maximized.
    pub const fn can_maximize(self) -> bool {
        self.0 & Self::MAXIMIZE.0 != 0
    }

    /// Whether the window can go fullscreen.
    pub const fn can_fullscreen(self) -> bool {
        self.0 & Self::FULLSCREEN.0 != 0
    }

    /// Whether the window can be minimized.
    pub const fn can_minimize(self) -> bool {
        self.0 & Self::MINIMIZE.0 != 0
    }

    /// Whether no capability is advertised.
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Whether every bit of `other` is advertised.
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// Map `xdg_toplevel.wm_capabilities` wire values to bits.
    /// Unknown values are ignored.
    #[cfg(any(target_os = "linux", test))]
    pub(crate) fn from_wire(values: &[u32]) -> Self {
        let mut capabilities = Self(0);
        for &value in values {
            capabilities.0 |= match value {
                1 => Self::WINDOW_MENU.0,
                2 => Self::MAXIMIZE.0,
                3 => Self::FULLSCREEN.0,
                4 => Self::MINIMIZE.0,
                _ => 0,
            };
        }
        capabilities
    }
}

impl core::ops::BitOr for WindowCapabilities {
    type Output = Self;

    fn bitor(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

impl core::ops::BitOrAssign for WindowCapabilities {
    fn bitor_assign(&mut self, other: Self) {
        self.0 |= other.0;
    }
}

/// Edge or corner a user drags to resize a window. Pass one to
/// the resize call available with the `input` feature.
#[cfg(feature = "input")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResizeEdge {
    /// Top edge.
    Top,
    /// Bottom edge.
    Bottom,
    /// Left edge.
    Left,
    /// Right edge.
    Right,
    /// Top-left corner.
    TopLeft,
    /// Top-right corner.
    TopRight,
    /// Bottom-left corner.
    BottomLeft,
    /// Bottom-right corner.
    BottomRight,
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

/// Whether a Windows frame request is due for nominal completion.
/// Compositor pacing waits for the nominal frame deadline.
/// Unlocked pacing is due at once: the caller presents right after
/// requesting, so the completion is consulted after that present
/// and presentation backpressure, not the deadline, sets the rate.
#[cfg(any(target_os = "windows", test))]
fn frame_request_due(unlocked: bool, now_ms: u64, frame_deadline_ms: u64) -> bool {
    unlocked || now_ms >= frame_deadline_ms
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
    /// Keep the last presented frame on screen and present nothing
    /// this call. For callbacks that woke only to find nothing
    /// changed, such as pointer motion over a static scene. No
    /// frame is requested. Before the first present it behaves
    /// like [`Control::Wait`], so the window never stays blank.
    Skip,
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
    /// Compositor state for this frame, such as maximized,
    /// fullscreen or activated. Query it to adapt drawing or to
    /// pause work the compositor suspended.
    pub window_state: WindowState,
    /// Name of the Vulkan device presenting this frame.
    pub renderer: &'a CStr,
    /// Pointer and keyboard events dispatched before this redraw, in
    /// arrival order. The slice is drained from the window queue, so each
    /// event appears in exactly one frame. Escape still closes the window
    /// and its event is not delivered through `run`, because `run` never
    /// exposes the window to change that. Use `with_window` and
    /// `Window::set_close_on_escape` when Escape should reach the
    /// caller instead. Queued input never interrupts an outstanding
    /// frame request that no present has completed, so animation
    /// pacing stays with presentation instead of forcing redraws.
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
/// does not implement such as drag and drop or a custom text
/// input client. Get one from [`Window::native_handle`]. The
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

    /// Decoration mode in effect, as last reported by the
    /// compositor. `None` means no mode has been reported. That
    /// happens on Wayland compositors without the decoration
    /// protocol, where the window keeps drawing its own frame.
    /// The compositor may enforce a mode other than the one
    /// [`set_decorations`](Self::set_decorations) requested, so
    /// read this before drawing a custom title bar.
    pub fn decorations(&self) -> Option<Decorations> {
        self.0.decorations()
    }

    /// Ask for a decoration mode. On Wayland the request goes to
    /// the compositor, which answers with the mode it enforces
    /// through [`decorations`](Self::decorations) and a redraw.
    /// Without the decoration protocol the request changes
    /// nothing and still returns `Ok`. On Windows the caption
    /// style changes at once, unless the window is fullscreen,
    /// where the request applies when fullscreen ends.
    pub fn set_decorations(&mut self, decorations: Decorations) -> DrawResult {
        self.0.set_decorations(decorations)
    }

    /// Change the window title. The checks match creation. An
    /// invalid title returns [`crate::Error::InvalidWindow`] and
    /// the old title stays in effect.
    pub fn set_title(&mut self, title: &CStr) -> DrawResult {
        self.0.set_title(title)
    }

    /// Set the smallest size the compositor should offer, or
    /// clear it with `None`. Sizes are logical units. A bound
    /// above the maximum in effect is rejected with
    /// [`crate::Error::InvalidWindow`] before anything is sent,
    /// and the previous bounds stay in effect. The change applies
    /// on the next presented frame, and this call schedules one
    /// redraw so an idle window applies it without waiting for
    /// unrelated drawing.
    pub fn set_min_size(&mut self, size: Option<[u16; 2]>) -> DrawResult {
        self.0.set_min_size(size)
    }

    /// Set the largest size the compositor should offer, or
    /// clear it with `None`. See [`set_min_size`](Self::set_min_size)
    /// for the validation contract.
    pub fn set_max_size(&mut self, size: Option<[u16; 2]>) -> DrawResult {
        self.0.set_max_size(size)
    }

    /// Allow or fix the window size. `false` sets both bounds to
    /// the current logical size and removes the resize edges on
    /// Windows. `true` clears both bounds. Either way custom
    /// bounds set with [`set_min_size`](Self::set_min_size) or
    /// [`set_max_size`](Self::set_max_size) are discarded.
    pub fn set_resizable(&mut self, resizable: bool) -> DrawResult {
        self.0.set_resizable(resizable)
    }

    /// Ask to maximize or restore the window. On Wayland the
    /// compositor decides and reports the result through
    /// [`window_state`](Self::window_state) on the next redraw.
    /// On Windows the window maximizes at once. Maximizing a
    /// fullscreen Windows window leaves fullscreen first.
    pub fn set_maximized(&mut self, maximized: bool) -> DrawResult {
        self.0.set_maximized(maximized)
    }

    /// Ask to enter or leave fullscreen. On Wayland the
    /// compositor picks the output and any mode, and reports the
    /// result through [`window_state`](Self::window_state). On
    /// Windows the window fills its monitor without a frame and
    /// restores its old placement on exit.
    pub fn set_fullscreen(&mut self, fullscreen: bool) -> DrawResult {
        self.0.set_fullscreen(fullscreen)
    }

    /// Ask the compositor to minimize the window. There is no
    /// matching un-minimize request. The compositor restores the
    /// window from its task bar or switcher.
    pub fn minimize(&mut self) -> DrawResult {
        self.0.minimize()
    }

    /// Compositor state from the latest configuration. Read it
    /// after a redraw to learn whether the window is maximized,
    /// fullscreen, being resized or suspended.
    pub fn window_state(&self) -> WindowState {
        self.0.window_state()
    }

    /// Operations the compositor advertised for this window.
    /// `None` means the compositor reported none, which is the
    /// case on Wayland before protocol version 5.
    pub fn capabilities(&self) -> Option<WindowCapabilities> {
        self.0.capabilities()
    }

    /// Recommended maximum window geometry from the compositor,
    /// in logical units. A zero dimension means no bound was
    /// reported. On Windows this is the monitor work area. Use
    /// it to keep a new window size inside the visible area.
    pub fn configure_bounds(&self) -> [i32; 2] {
        self.0.configure_bounds()
    }

    /// Start a user-driven move of the window. Call this while
    /// handling a pointer or keyboard press on a custom title
    /// bar, so the compositor can match the request to that
    /// press. On Wayland the request fails with
    /// [`crate::Error::InvalidWindow`] when no press serial has
    /// been seen yet. On Windows the call enters the system move
    /// loop and returns when it ends. The compositor may ignore
    /// the request for a maximized or fullscreen window.
    #[cfg(feature = "input")]
    pub fn start_drag(&mut self) -> DrawResult {
        self.0.start_drag()
    }

    /// Start a user-driven resize from one edge or corner. The
    /// contract matches [`start_drag`](Self::start_drag).
    #[cfg(feature = "input")]
    pub fn start_resize(&mut self, edge: ResizeEdge) -> DrawResult {
        self.0.start_resize(edge)
    }

    /// Ask the compositor to show its window menu at a position
    /// in buffer pixels, like pointer event positions. Call this
    /// from a menu key press or a secondary button press on a
    /// custom title bar. On Windows the system menu opens there.
    /// The compositor decides whether a menu appears at all.
    #[cfg(feature = "input")]
    pub fn show_window_menu(&mut self, position: [f32; 2]) -> DrawResult {
        self.0.show_window_menu(position)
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
    /// outstanding with no frame presented since it, input and
    /// external redraw requests wait for it as they do in `wait`, but the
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

    /// Remove queued input events in arrival order and return the
    /// drained slice of `out`. Events beyond `out` stay queued. Call
    /// this after `wait` or `poll` reports a redraw, and also after
    /// `Close` to read events queued before the close, including
    /// Escape. Dropped events and resets under queue pressure are
    /// counted by `dropped_input`.
    #[cfg(feature = "input")]
    pub fn drain_input<'a>(&mut self, out: &'a mut [InputEvent]) -> &'a [InputEvent] {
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

    /// Publish `text` as the clipboard selection, replacing any
    /// previous one. Call it while handling the press that asked
    /// for the copy, such as Ctrl+C, Ctrl+X or a copy button:
    /// Wayland matches the request to the latest input serial
    /// and can refuse it without one, which returns
    /// [`crate::Error::Clipboard`]. The text is offered as
    /// `text/plain;charset=utf-8` and `text/plain` on Wayland
    /// and as `CF_UNICODETEXT` on Windows. An accepted Wayland
    /// submission is served from the stored copy until another
    /// selection replaces it or the window closes, so later
    /// edits to the caller's string do not change what pastes.
    ///
    /// Success is not the same proof on both platforms. On
    /// Windows the system takes ownership of the published
    /// block. The Wayland protocol has no acceptance reply and
    /// no event names the source a selection came from, so
    /// there success means only that the request was submitted
    /// and no cancellation had been observed when the roundtrip
    /// after it answered, never confirmed ownership: a
    /// compositor may silently ignore a stale serial and leave
    /// the previous selection in place, and a source surviving
    /// the roundtrip does not distinguish that from acceptance.
    /// The previous selection is kept alive and serving until
    /// the compositor cancels it, so a silently ignored
    /// submission leaves it pasteable instead of clearing the
    /// clipboard. Do not destroy the only copy of the text on
    /// success alone, as a cut that clears its field would;
    /// keep it until ownership is confirmed independently of
    /// this call, because neither this result nor reading the
    /// selection back through this window proves acceptance.
    ///
    /// Payloads over 4 MiB of UTF-8 and text with an embedded
    /// NUL, which a Windows reader would truncate at, fail
    /// with [`crate::Error::Clipboard`] before the clipboard
    /// is touched and leave the previous selection in place.
    /// Requires the `clipboard` feature.
    #[cfg(feature = "clipboard")]
    pub fn set_clipboard_text(&mut self, text: &str) -> DrawResult {
        self.0.set_clipboard_text(text)
    }

    /// Read the clipboard selection as text into `out`, reusing
    /// its buffer, and report whether a usable text selection
    /// existed. `Ok(false)` means the clipboard is empty or
    /// holds no text this backend can read, and `out` is left
    /// unchanged; an empty text selection is `Ok(true)` with
    /// `out` cleared. Call it while handling the press that
    /// asked for the paste, such as Ctrl+V. Pasting this
    /// window's own selection returns the text it published,
    /// through the compositor when it offers the selection
    /// back and from the stored copy when it does not, so that
    /// answer alone does not prove the compositor accepted the
    /// selection; see [`Window::set_clipboard_text`]. A
    /// payload over 4 MiB of UTF-8, invalid text, a stalled
    /// owner or a refused transfer fails with
    /// [`crate::Error::Clipboard`] and leaves `out` unchanged;
    /// the wait for the owner is bounded and display events
    /// keep dispatching during it, so input queued meanwhile
    /// still arrives through `drain_input`. The physical
    /// Ctrl+C, Ctrl+V, Ctrl+X and Ctrl+A presses arrive as
    /// `InputEvent::Key` like any other key and never also as
    /// `InputEvent::Text`, so a handler can act on the press
    /// without the chord typing into the field. Requires the
    /// `clipboard` feature.
    #[cfg(feature = "clipboard")]
    pub fn clipboard_text(&mut self, out: &mut String) -> DrawResult<bool> {
        self.0.clipboard_text(out)
    }

    /// Request one more redraw after the frame about to be presented.
    ///
    /// Call this immediately before presenting a frame only when
    /// another frame should follow it, as in continuous animation.
    /// Under [`Pacing::Compositor`] the request completes when the
    /// compositor frame callback fires (the compositor flush on
    /// Windows, the nominal deadline in timed consultations), and
    /// that completion delivers the next [`Event::Redraw`] even if
    /// nothing else changed. A continuous loop therefore presents
    /// one frame per refresh period; submission still overlaps
    /// execution because presenting returns while the GPU queue
    /// works, and a callback the compositor drops fails open after
    /// a grace period instead of wedging the window. A window
    /// opened with [`Pacing::Unlocked`] instead creates no callback
    /// and completes the request on the next presented frame, so
    /// the loop runs ahead of refresh at presentation pace (swapchain
    /// acquisition blocks when no image is free) until the caller
    /// stops requesting, and the compositor discards the frames it
    /// does not show.
    /// Presenting never requires a request. An idle or scheduled
    /// present (after a redraw, or after `wait_until` expiry)
    /// must not request, or the loop never rests. While a request
    /// is outstanding and unpresented, input, configuration
    /// changes and external redraws wait for it, so their redraw
    /// coalesces with the requested one. A second call while one
    /// is outstanding coalesces into it and still delivers a
    /// single redraw.
    pub fn request_frame(&mut self) -> DrawResult {
        self.0.request_frame()
    }

    /// Present one straight-alpha RGBA8 frame. `pixels` must hold
    /// exactly `width * height * 4` bytes in red, green, blue,
    /// alpha order, which is the layout
    /// [`Offscreen::write_straight`](crate::Offscreen::write_straight)
    /// produces. The bytes are converted to the native layout of
    /// the window system during the copy. The call returns once
    /// the frame is committed and handed to the window system;
    /// the buffer is never rewritten until the system releases
    /// it, which the next presentation waits for internally. A
    /// validation failure presents nothing and leaves the
    /// previous frame on screen.
    ///
    /// This is the presentation route for the `soft` CPU renderer.
    /// It needs no Vulkan device. Get the window from
    /// [`with_cpu_window`].
    ///
    /// If the window size changed since the caller rendered
    /// this frame, the call returns `Ok(())` without attaching
    /// a buffer. The resize queues a redraw, and the caller
    /// presents again at the new size on that redraw.
    #[cfg(feature = "soft-present")]
    pub fn present_pixels(&self, pixels: &[u8], width: u32, height: u32) -> DrawResult {
        checked_present_len(width, height, pixels.len())?;
        self.present_with_format(pixels, width, height, crate::PixelFormat::Rgba8Straight)
    }

    /// Present one premultiplied RGBA8 frame, in red, green, blue,
    /// alpha byte order with the color channels already scaled by
    /// alpha. This is the layout
    /// [`Offscreen::pixels`](crate::Offscreen::pixels) and
    /// `SurfaceMut` store, so a CPU-rendered frame presents with
    /// only the channel-order copy into the native layout and no
    /// alpha conversion pass. The bytes presented are identical
    /// to presenting the straight-alpha form of the same pixels
    /// through [`Window::present_pixels`]. Validation, the
    /// stale-frame skip and the completion match `present_pixels`.
    #[cfg(feature = "soft-present")]
    pub fn present_premultiplied(&self, pixels: &[u8], width: u32, height: u32) -> DrawResult {
        checked_present_len(width, height, pixels.len())?;
        self.present_with_format(
            pixels,
            width,
            height,
            crate::PixelFormat::Rgba8Premultiplied,
        )
    }

    /// Present one packed frame in the byte layout and alpha
    /// form named by `format`, converting inside the copy into
    /// the native presentation layout. `pixels` must hold
    /// exactly `width * height * 4` bytes. A caller holding a
    /// BGRA frame, such as a Windows DIB copy or a Wayland
    /// shared-memory image, and a caller holding straight-alpha
    /// RGBA bytes present them here with no conversion copy of
    /// their own first. Validation, the stale-frame skip and
    /// the completion match [`Window::present_pixels`], and
    /// the two older calls are this method at the RGBA
    /// variants, byte for byte.
    #[cfg(feature = "soft-present")]
    pub fn present_with_format(
        &self,
        pixels: &[u8],
        width: u32,
        height: u32,
        format: crate::PixelFormat,
    ) -> DrawResult {
        checked_present_len(width, height, pixels.len())?;
        self.0
            .present_frame(pixels, width, height, format, FullDamage)
    }

    /// Present one straight-alpha RGBA8 frame with damage, like
    /// [`Window::present_pixels`] narrowed by `damage`. See
    /// [`Window::present_with_format_and_damage`] for the damage
    /// contract.
    #[cfg(feature = "soft-present")]
    pub fn present_pixels_with_damage(
        &self,
        pixels: &[u8],
        width: u32,
        height: u32,
        damage: Damage<'_>,
    ) -> DrawResult {
        self.present_with_format_and_damage(
            pixels,
            width,
            height,
            crate::PixelFormat::Rgba8Straight,
            damage,
        )
    }

    /// Present one premultiplied RGBA8 frame with damage, like
    /// [`Window::present_premultiplied`] narrowed by `damage`.
    /// See [`Window::present_with_format_and_damage`] for the
    /// damage contract.
    #[cfg(feature = "soft-present")]
    pub fn present_premultiplied_with_damage(
        &self,
        pixels: &[u8],
        width: u32,
        height: u32,
        damage: Damage<'_>,
    ) -> DrawResult {
        self.present_with_format_and_damage(
            pixels,
            width,
            height,
            crate::PixelFormat::Rgba8Premultiplied,
            damage,
        )
    }

    /// Present one packed frame in the layout named by `format`,
    /// telling the window system which regions changed since the
    /// previous successfully presented frame at the same size.
    /// Validation, the stale-frame skip and the completion match
    /// [`Window::present_with_format`], and
    /// [`Damage::Full`] is that call.
    ///
    /// [`Damage::Rects`] is a promise: outside the rectangles,
    /// this frame is pixel-identical to the previous presented
    /// frame. Rectangles are clamped to the frame, and an empty
    /// slice, or rectangles that clamp to nothing, present a
    /// frame that changed nothing. The first frame, a frame
    /// after a resize and a frame after a failed present have
    /// no usable predecessor, so present those with
    /// [`Damage::Full`] or a plain present. A backend that
    /// detects a replaced presentation buffer widens the damage
    /// to the whole frame on its own, but that detection is a
    /// safety net, not the contract.
    ///
    /// The saving differs by backend. On Wayland the whole
    /// frame still copies into the shared-memory buffer, whose
    /// other half holds the frame from two presents ago, and
    /// the rectangles go to the compositor as buffer damage, so
    /// it recomposites only what changed. On Windows only the
    /// rectangles copy into the presentation bitmap and blit to
    /// the window. Either way the pixels on screen are the ones
    /// a full present of the same frame would show, as long as
    /// the promise holds.
    #[cfg(feature = "soft-present")]
    pub fn present_with_format_and_damage(
        &self,
        pixels: &[u8],
        width: u32,
        height: u32,
        format: crate::PixelFormat,
        damage: Damage<'_>,
    ) -> DrawResult {
        checked_present_len(width, height, pixels.len())?;
        self.0.present_frame(pixels, width, height, format, damage)
    }

    /// Begin a frame rendered directly into a presentation
    /// buffer. Returns the released buffer half to fill, or
    /// `None` when this route is unavailable and the caller
    /// should present a rendered frame through
    /// [`Window::present_premultiplied`] instead. On Wayland the
    /// route is available only when the compositor advertises
    /// the shared-memory format whose bytes already run red,
    /// green, blue, alpha, which is the layout the CPU
    /// rasterizer writes. Filling the buffer and presenting it
    /// needs no copy at all. Other backends return `None`.
    ///
    /// The returned frame waits for the chosen buffer release
    /// exactly like a copied present does, so a compositor that
    /// still holds both buffers makes this call wait, and a
    /// close racing the wait fails it. While the frame is open
    /// the window cannot begin another frame or present through
    /// the copied routes. Dropping the frame without presenting
    /// abandons it and leaves the previous frame on screen.
    /// Size validation matches `present_premultiplied` for a
    /// frame of this size. A size change that lands while
    /// waiting returns `None`, and the redraw it queues drives
    /// the next attempt.
    #[cfg(feature = "soft-present")]
    pub fn begin_cpu_frame(&self, width: u32, height: u32) -> DrawResult<Option<CpuFrame<'_>>> {
        present_len(width, height)?;
        Ok(self.0.cpu_begin(width, height)?.map(|token| CpuFrame {
            window: self,
            token,
        }))
    }

    /// Begin a direct frame in one premultiplied byte layout.
    /// `format` names the layout the caller will draw in, so
    /// the caller passes the layout of the surface it builds
    /// over [`CpuFrame::pixels`]: premultiplied RGBA8 for the
    /// shared-memory format whose bytes run red, green, blue,
    /// alpha, or premultiplied BGRA8 for the format whose
    /// bytes run blue, green, red, alpha. Returns `None` when
    /// the compositor or backend cannot offer that layout
    /// directly, leaving the copied presents as the route.
    /// Straight layouts return
    /// [`Error::UnsupportedFormat`](crate::Error::UnsupportedFormat),
    /// because a presentation buffer interprets its bytes as
    /// premultiplied, so drawing straight bytes into it would
    /// composite wrong. Dropping the frame without presenting
    /// leaves the previous frame on screen and restores the
    /// pool it replaced, so later presents keep working.
    /// Everything else matches [`Window::begin_cpu_frame`].
    #[cfg(feature = "soft-present")]
    pub fn begin_cpu_frame_with_format(
        &self,
        width: u32,
        height: u32,
        format: crate::PixelFormat,
    ) -> DrawResult<Option<CpuFrame<'_>>> {
        present_len(width, height)?;
        if format.premultiplied() {
            Ok(self
                .0
                .cpu_begin_with_format(width, height, format)?
                .map(|token| CpuFrame {
                    window: self,
                    token,
                }))
        } else {
            Err(crate::Error::UnsupportedFormat)
        }
    }
}

/// One damaged rectangle of a presented frame, in buffer
/// pixels with the first row at the top, like the frame itself.
/// `DamageRect::new` only stores the values. The present calls
/// clamp the rectangle to the frame, so a rectangle may extend
/// past an edge, and a zero width or height damages nothing.
/// Exists with the `soft-present` feature for the CPU presents
/// and with the `vulkan-damage` feature for the Vulkan present.
#[cfg(any(feature = "soft-present", feature = "vulkan-damage"))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DamageRect {
    /// Left column.
    pub x: u32,
    /// Top row.
    pub y: u32,
    /// Columns per row.
    pub width: u32,
    /// Rows.
    pub height: u32,
}

#[cfg(any(feature = "soft-present", feature = "vulkan-damage"))]
impl DamageRect {
    /// Store a damage rectangle with its top-left corner at
    /// (`x`, `y`) and the given size in buffer pixels.
    pub const fn new(x: u32, y: u32, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// This rectangle intersected with a `width` by `height`
    /// frame, or `None` when nothing of it lies inside. The far
    /// edges saturate instead of wrapping, so a rectangle that
    /// starts inside the frame and extends past it clamps to
    /// the edge it crosses.
    pub(crate) fn clamped(self, width: u32, height: u32) -> Option<Self> {
        let right = self.x.saturating_add(self.width).min(width);
        let bottom = self.y.saturating_add(self.height).min(height);
        if self.x >= right || self.y >= bottom {
            return None;
        }
        Some(Self {
            x: self.x,
            y: self.y,
            width: right - self.x,
            height: bottom - self.y,
        })
    }
}

/// Which regions of a presented frame changed since the
/// previous successfully presented frame at the same size.
/// Pass one to the `*_with_damage` present calls. The default,
/// [`Damage::Full`], is what the plain present calls already
/// do, so naming damage is opt-in per frame and a caller that
/// never names it presents exactly as before. Exists with the
/// `soft-present` feature for the CPU presents and with the
/// `vulkan-damage` feature for the Vulkan present.
#[cfg(any(feature = "soft-present", feature = "vulkan-damage"))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Damage<'a> {
    /// The whole frame changed, or there is no previous frame
    /// to differ from.
    #[default]
    Full,
    /// Only these rectangles changed. Outside them the frame is
    /// pixel-identical to the previous presented frame.
    /// Rectangles may overlap, may extend past the frame edges
    /// and are clamped before use. An empty slice names a frame
    /// that changed nothing. A backend that cannot encode empty
    /// damage widens it to the whole frame, which shows the same
    /// pixels and only costs the compositor the full update.
    Rects(&'a [DamageRect]),
}

/// How a backend present receives damage. The plain presents
/// pass the zero-sized [`FullDamage`], so their monomorphized
/// backend path carries no damage argument at all and compiles
/// to the code it had before damage existed. Only the
/// `*_with_damage` presents pass a real [`Damage`], and only
/// their instantiation pays for reading it.
#[cfg(feature = "soft-present")]
pub(crate) trait DamageArg<'a>: Copy {
    /// Whether this argument can narrow the damage. Constant
    /// per type, so the plain path folds every damage branch
    /// away.
    const DAMAGED: bool;
    /// The named rectangles, or `None` for the whole frame.
    fn rects(self) -> Option<&'a [DamageRect]>;
}

/// The plain presents' damage argument: always the whole
/// frame, and zero-sized.
#[cfg(feature = "soft-present")]
#[derive(Clone, Copy)]
pub(crate) struct FullDamage;

#[cfg(feature = "soft-present")]
impl<'a> DamageArg<'a> for FullDamage {
    const DAMAGED: bool = false;

    fn rects(self) -> Option<&'a [DamageRect]> {
        None
    }
}

#[cfg(feature = "soft-present")]
impl<'a> DamageArg<'a> for Damage<'a> {
    const DAMAGED: bool = true;

    fn rects(self) -> Option<&'a [DamageRect]> {
        match self {
            Damage::Full => None,
            Damage::Rects(rects) => Some(rects),
        }
    }
}

/// One presentation buffer half acquired for direct rendering
/// by [`Window::begin_cpu_frame`]. Fill [`CpuFrame::pixels`],
/// then [`CpuFrame::present`] it. Dropping it without presenting
/// abandons the frame.
#[cfg(feature = "soft-present")]
pub struct CpuFrame<'a> {
    window: &'a Window<'a>,
    token: CpuBufferToken,
}

/// Platform token for one acquired presentation buffer half.
/// The pointer and length name the half inside the connection
/// pool mapping. Valid only between acquire and commit or
/// abandon, which the connection active guard enforces.
#[cfg(feature = "soft-present")]
#[allow(dead_code)]
pub(crate) struct CpuBufferToken {
    pub(crate) index: usize,
    pub(crate) ptr: *mut u8,
    pub(crate) len: usize,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) format: u32,
}

#[cfg(feature = "soft-present")]
impl CpuFrame<'_> {
    /// Premultiplied byte layout of the buffer half, as the
    /// compositor offered it. Frames from
    /// [`Window::begin_cpu_frame`] always report premultiplied
    /// RGBA8. Frames from
    /// [`Window::begin_cpu_frame_with_format`] report the
    /// layout that method was asked for, which the backend
    /// only grants when it can offer exactly that layout.
    pub fn format(&self) -> crate::PixelFormat {
        cpu_frame_format(self.token.format)
    }

    /// The buffer half to fill, `width * height * 4` premultiplied
    /// bytes in [`CpuFrame::format`] order, rows packed with
    /// no padding. Its previous contents are the frame from two
    /// presents ago and carry no meaning for a fresh frame.
    pub fn pixels(&mut self) -> &mut [u8] {
        // SAFETY: The token came from the connection acquire,
        // which handed out exactly this region of the pool
        // mapping, and the active guard keeps the pool installed
        // until commit or abandon consumes the token. The window
        // borrow behind this frame keeps the connection alive.
        unsafe { core::slice::from_raw_parts_mut(self.token.ptr, self.token.len) }
    }

    /// Byte distance between row starts in [`CpuFrame::pixels`].
    /// Rows run packed at this stride.
    pub fn stride(&self) -> usize {
        self.token.width as usize * 4
    }

    /// Attach and commit the filled buffer. Completion matches
    /// the copied presents.
    pub fn present(self) -> DrawResult {
        let result = self.window.0.cpu_commit(&self.token, FullDamage);
        // The commit consumed the token. Forgetting the frame
        // keeps Drop from abandoning an already presented half.
        core::mem::forget(self);
        result
    }

    /// Attach and commit the filled buffer, telling the
    /// compositor which regions changed since the previous
    /// successfully presented frame at the same size, so it
    /// recomposites only those. The damage contract of
    /// [`Window::present_with_format_and_damage`] applies, with
    /// one tightening: fill the whole buffer exactly as for
    /// [`CpuFrame::present`]. The buffer half holds the frame
    /// from two presents ago, so leaving the undamaged region
    /// unwritten would show that older frame there, not the
    /// previous one. Damage here narrows the compositor's
    /// work, never the caller's fill.
    pub fn present_with_damage(self, damage: Damage<'_>) -> DrawResult {
        let result = self.window.0.cpu_commit(&self.token, damage);
        // The commit consumed the token. Forgetting the frame
        // keeps Drop from abandoning an already presented half.
        core::mem::forget(self);
        result
    }
}

#[cfg(feature = "soft-present")]
impl Drop for CpuFrame<'_> {
    fn drop(&mut self) {
        self.window.0.cpu_abandon();
    }
}

/// Byte length of one CPU-presented frame of this size, within
/// the ranges both native backends accept. Both take signed
/// dimensions (the Wayland pool also takes a signed byte size,
/// doubled for its two buffers), so anything past those ranges is
/// rejected here instead of narrowing inside a native call.
#[cfg(feature = "soft-present")]
fn present_len(width: u32, height: u32) -> DrawResult<usize> {
    if width == 0 || height == 0 {
        return Err(crate::Error::InvalidSize);
    }
    if width > i32::MAX as u32 || height > i32::MAX as u32 {
        return Err(crate::Error::CapacityOverflow);
    }
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or(crate::Error::CapacityOverflow)?;
    if expected > (i32::MAX / 2) as usize {
        return Err(crate::Error::CapacityOverflow);
    }
    Ok(expected)
}

/// Validate one CPU-presented frame size before any native call.
#[cfg(feature = "soft-present")]
fn checked_present_len(width: u32, height: u32, len: usize) -> DrawResult {
    if len != present_len(width, height)? {
        return Err(crate::Error::InvalidSize);
    }
    Ok(())
}

/// Premultiplied layout named by one acquired presentation
/// token. Tokens carry the Wayland shared-memory format the
/// pool was created with: the ABGR8888 value whose bytes run
/// red, green, blue, alpha, or the ARGB8888 value zero whose
/// bytes run blue, green, red, alpha. No other value reaches
/// a token, because those are the only two layouts the
/// direct routes acquire.
#[cfg(feature = "soft-present")]
pub(crate) fn cpu_frame_format(format: u32) -> crate::PixelFormat {
    if format == 0x3432_4241 {
        crate::PixelFormat::Rgba8Premultiplied
    } else {
        crate::PixelFormat::Bgra8Premultiplied
    }
}

/// Copy one validated frame into a presentation buffer in the
/// native layout. The destination always holds premultiplied
/// bytes, red first when `swap_rb` is false and blue first
/// when it is true. A premultiplied input whose channel order
/// already matches the destination is a plain copy. A channel
/// swap trades red and blue one u32 word per pixel while
/// green and alpha stay. A straight-alpha input is read in
/// its own channel order, premultiplied per pixel (the
/// identity for opaque pixels), then stored in the native
/// order. `dst` and `src` hold whole pixels; the caller
/// validated equal lengths, so any trailing partial pixel
/// (which validation excludes) is left untouched.
#[cfg(feature = "soft-present")]
#[inline(always)]
pub(crate) fn copy_present_pixels(
    dst: &mut [u8],
    src: &[u8],
    format: crate::PixelFormat,
    swap_rb: bool,
) {
    if format.premultiplied() {
        if format.swap_rb() != swap_rb {
            for (out, input) in dst
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(src.as_chunks::<4>().0)
            {
                let pixel = u32::from_le_bytes(*input);
                let swapped = ((pixel & 0x00FF_00FF) << 16)
                    | ((pixel >> 16) & 0x00FF_00FF)
                    | (pixel & 0xFF00_FF00);
                out.copy_from_slice(&swapped.to_le_bytes());
            }
        } else {
            dst.copy_from_slice(src);
        }
        return;
    }
    for (out, input) in dst
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(src.as_chunks::<4>().0)
    {
        let straight = if format.swap_rb() {
            [input[2], input[1], input[0], input[3]]
        } else {
            *input
        };
        let pixel = if straight[3] == 255 {
            straight
        } else {
            crate::premultiplied_bytes(straight)
        };
        let (red, blue) = if swap_rb { (2, 0) } else { (0, 2) };
        out.copy_from_slice(&[pixel[red], pixel[1], pixel[blue], pixel[3]]);
    }
}

/// Copy one clamped damage rectangle of a validated frame into
/// a presentation buffer in the native layout, row by row,
/// leaving every byte outside the rectangle untouched. The
/// bytes inside land exactly where a whole-frame
/// [`copy_present_pixels`] of the same frame would put them,
/// because each row span goes through that same conversion.
/// `dst` and `src` hold the whole `width`-wide frame the
/// rectangle was clamped against. Only the Windows backend
/// copies partial frames; Wayland copies whole and damages
/// partial, so the helper exists there and in tests.
#[cfg(all(feature = "soft-present", any(target_os = "windows", test)))]
pub(crate) fn copy_present_region(
    dst: &mut [u8],
    src: &[u8],
    width: u32,
    rect: DamageRect,
    format: crate::PixelFormat,
    swap_rb: bool,
) {
    let stride = width as usize * 4;
    let span = rect.width as usize * 4;
    let first = rect.y as usize * stride + rect.x as usize * 4;
    for row in 0..rect.height as usize {
        let start = first + row * stride;
        copy_present_pixels(
            &mut dst[start..start + span],
            &src[start..start + span],
            format,
            swap_rb,
        );
    }
}

/// One clamped buffer-pixel damage rectangle in surface-local
/// coordinates, for compositors too old for buffer damage. The
/// origin floors and the far edge ceils, so the converted
/// rectangle covers every logical unit the buffer rectangle
/// touches at any scale, and a one-pixel rectangle never
/// converts to nothing. A non-positive logical dimension has
/// no mapping, so the buffer rectangle passes through as the
/// over-damage it already is in the whole-frame branch.
/// Returns `[x, y, width, height]`. Only the Wayland backend
/// converts; the helper exists there and in tests.
#[cfg(all(feature = "soft-present", any(target_os = "linux", test)))]
pub(crate) fn damage_to_logical(rect: DamageRect, buffer: [u32; 2], logical: [i32; 2]) -> [i32; 4] {
    if logical[0] <= 0 || logical[1] <= 0 || buffer[0] == 0 || buffer[1] == 0 {
        return [
            rect.x as i32,
            rect.y as i32,
            rect.width as i32,
            rect.height as i32,
        ];
    }
    let axis = |start: u32, extent: u32, buffer: u32, logical: i32| {
        let buffer = i64::from(buffer);
        let logical = i64::from(logical);
        let near = i64::from(start) * logical / buffer;
        let far = (i64::from(start + extent) * logical + buffer - 1) / buffer;
        (near as i32, (far - near) as i32)
    };
    let (x, width) = axis(rect.x, rect.width, buffer[0], logical[0]);
    let (y, height) = axis(rect.y, rect.height, buffer[1], logical[1]);
    [x, y, width, height]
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
        if let Some((view, nonempty)) = (*layer).explicit_view()
            && nonempty
        {
            view.validate().map_err(|_| crate::Error::InvalidCamera)?;
        }
        match layer {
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

/// Reject a non-source-over batch before Vulkan submission when
/// the device cannot blend it. Fixed-function blending cannot
/// express these modes over a translucent backdrop, so without
/// the `blend-gpu` feature and a device offering coherent
/// advanced blending a blended batch is a caller error here
/// instead of a silent source-over draw. Every submission route
/// calls this: [`Renderer::present`] (and through it the
/// external renderer) and the callback loop behind [`run`],
/// which submits through the GPU directly.
#[cfg(feature = "blend")]
fn validate_blend_layers<const N: usize>(
    frame: &crate::Composition<'_, N>,
    supported: bool,
) -> DrawResult {
    if supported {
        return Ok(());
    }
    for layer in &frame.layers {
        if let Some(batch) = (*layer).batch()
            && !batch.blend_mode().is_source_over()
            && !batch.vertices().is_empty()
        {
            return Err(crate::Error::UnsupportedBlend);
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

    /// Whether this renderer draws non-source-over blend modes.
    /// True only when the device offers coherent
    /// `VK_EXT_blend_operation_advanced` blending with a
    /// non-premultiplied source. When false, presenting a
    /// blended batch returns [`crate::Error::UnsupportedBlend`]
    /// before drawing and the session stays usable, so a caller
    /// can fall back to source-over or the CPU targets. Requires
    /// the `blend-gpu` feature.
    #[cfg(feature = "blend-gpu")]
    pub fn blend_modes_supported(&self) -> bool {
        !self.failed && self.gpu.advanced_blend()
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

    /// Upload one leased external frame into a new GPU texture
    /// slot owned by this renderer. Requires the
    /// `external-image` feature.
    ///
    /// The leased rows copy directly into the upload staging
    /// buffer at the producer stride, BGRA swizzling during
    /// that copy; no owned image or intermediate frame copy is
    /// built, and the slot format is the same RGBA8 every image
    /// texture uses. This is a direct upload, not a GPU memory
    /// import. The upload fence is waited before returning, so
    /// on `Ok` the upload has completed and the producer may
    /// reuse or release the frame at once. On error no slot is
    /// installed and the leased bytes are likewise never read
    /// again. The lease is borrowed and never released here;
    /// release stays the producer's exactly-once step. A frame
    /// past the device texture limit returns
    /// `Error::InvalidImage`. The handle follows the same rules
    /// as [`Renderer::create_texture`], and later frames reach
    /// it through [`Renderer::update_external_texture`].
    #[cfg(feature = "external-image")]
    pub fn create_external_texture<R: FnOnce()>(
        &mut self,
        lease: &crate::ImageLease<'_, R>,
    ) -> DrawResult<crate::Texture> {
        self.check()?;
        let result = self.gpu.create_external_texture(lease);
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

    /// Upload a dynamic atlas page. Sampling yields white RGB and
    /// glyph coverage in alpha, like a fixed font texture. Glyphs
    /// the font rasterizes later reach the GPU through
    /// [`Renderer::update_dynamic_font_texture`]. Destroy the handle
    /// with [`Renderer::destroy_texture`] when done.
    #[cfg(all(feature = "textures", feature = "vector-font"))]
    pub fn create_dynamic_font_texture(
        &mut self,
        font: &crate::DynamicFont,
    ) -> DrawResult<crate::Texture> {
        self.check()?;
        let result = self.gpu.create_dynamic_font_texture(font);
        self.latch_loss(result)
    }

    /// Re-upload the atlas rectangle a dynamic font dirtied since
    /// this texture last synced. An unchanged font revision is a
    /// no-op and allocates nothing on the single-channel path. When
    /// the font journal no longer covers the gap, for example after
    /// many evictions, the whole page uploads instead. The texture
    /// must come from `create_dynamic_font_texture` for a font with
    /// the same page size, or the call fails with
    /// `Error::InvalidTexture` or `Error::InvalidFont`.
    #[cfg(all(feature = "textures", feature = "vector-font"))]
    pub fn update_dynamic_font_texture(
        &mut self,
        texture: crate::Texture,
        font: &crate::DynamicFont,
    ) -> DrawResult {
        self.check()?;
        let result = self.gpu.update_dynamic_font_texture(texture, font);
        self.latch_loss(result)
    }

    /// Upload a font provider coverage page at one byte per texel.
    /// Sampling yields white RGB and glyph coverage in alpha, like
    /// `create_font_texture` for the built-in fonts, for any
    /// [`FontProvider`](crate::FontProvider) instead of only the
    /// built-in fonts. Hardware without single-channel filtering
    /// gets an RGBA copy. A malformed page, a zero side or a byte
    /// count that is not one per texel, fails with
    /// `Error::InvalidFont` and creates no slot. Requires the
    /// `font-atlas` feature. Destroy the handle with
    /// [`Renderer::destroy_texture`] when done.
    #[cfg(feature = "font-atlas")]
    pub fn create_provider_texture(
        &mut self,
        atlas: crate::FontAtlas<'_>,
    ) -> DrawResult<crate::Texture> {
        self.check()?;
        let result = self.gpu.create_provider_texture(atlas);
        self.latch_loss(result)
    }

    /// Replace a provider page whole after shaping moved its
    /// revision. The caller compares the revision it last uploaded
    /// and calls only when it moved; every call uploads the full
    /// page, one byte per texel on the single-channel path. The
    /// texture must come from
    /// [`Renderer::create_provider_texture`] with the same page
    /// size, or the call fails with `Error::InvalidTexture` or
    /// `Error::InvalidFont` and the slot keeps its page. Destroy
    /// and recreate the texture to change the page size. Requires
    /// the `font-atlas` feature.
    #[cfg(feature = "font-atlas")]
    pub fn update_provider_texture(
        &mut self,
        texture: crate::Texture,
        atlas: crate::FontAtlas<'_>,
    ) -> DrawResult {
        self.check()?;
        let result = self.gpu.update_provider_texture(texture, atlas);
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

    /// Replace an external texture whole from the next leased
    /// frame. Requires the `external-image` feature.
    ///
    /// The texture must come from
    /// [`Renderer::create_external_texture`] on this renderer
    /// at the same size; the byte order may change between
    /// frames, RGBA one lease and BGRA the next, because the
    /// staging copy swizzles into the one slot format. Destroy
    /// and recreate the texture to change its size. A stale or
    /// foreign handle returns `Error::InvalidTexture` and a
    /// size mismatch or a texture that is not external returns
    /// `Error::InvalidImage`; both are checked before any
    /// upload work, so a rejected frame leaves the slot
    /// untouched and the renderer usable. Completion and lease
    /// rules match [`Renderer::create_external_texture`]: the
    /// upload fence settles before returning, and after the
    /// call the leased bytes are never read again, success or
    /// failure.
    #[cfg(feature = "external-image")]
    pub fn update_external_texture<R: FnOnce()>(
        &mut self,
        texture: crate::Texture,
        lease: &crate::ImageLease<'_, R>,
    ) -> DrawResult {
        self.check()?;
        let result = self.gpu.update_external_texture(texture, lease);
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
        self.present_frame(
            frame,
            #[cfg(feature = "vulkan-damage")]
            None,
        )
    }

    /// Present one composition, telling the presentation engine
    /// which regions changed since the previous successfully
    /// presented frame at the same size, so it recomposites only
    /// those. Requires the `vulkan-damage` feature.
    /// [`Damage::Full`] is [`Renderer::present`].
    ///
    /// [`Damage::Rects`] is a promise: outside the rectangles,
    /// this frame is pixel-identical to the previous presented
    /// frame. Rectangles are in buffer pixels, may overlap, and
    /// clamp to the swapchain extent. The whole composition
    /// still renders; damage narrows only the presentation
    /// engine's update, through `VK_KHR_incremental_present`
    /// where the device offers it. Where the extension is
    /// absent, and on a borrowed device whose host enablement
    /// cannot be queried, the frame presents whole with the
    /// same pixels and no error. The first frame on a swapchain
    /// and the first after a resize or swapchain recreation
    /// widen to the whole frame on their own, because there is
    /// no predecessor to differ from. Empty damage, and
    /// rectangles that clamp to nothing, also widen: the
    /// extension encodes zero rectangles as the whole image, so
    /// it cannot name a frame that changed nothing. More than
    /// 64 rectangles collapse to their bounding box, which
    /// bounds the retained conversion storage; over-damage
    /// shows the same pixels. Validation, session failure and
    /// completion match [`Renderer::present`].
    #[cfg(feature = "vulkan-damage")]
    pub fn present_with_damage(
        &mut self,
        frame: &crate::Composition<'_, N>,
        damage: Damage<'_>,
    ) -> DrawResult {
        self.present_frame(frame, Some(damage))
    }

    fn present_frame(
        &mut self,
        frame: &crate::Composition<'_, N>,
        #[cfg(feature = "vulkan-damage")] damage: Option<Damage<'_>>,
    ) -> DrawResult {
        self.check()?;
        // Reject before submission and keep the session usable,
        // like a bad texture handle: the error returns without
        // latching `failed`.
        #[cfg(feature = "blend")]
        validate_blend_layers(frame, self.gpu.advanced_blend())?;
        #[cfg(feature = "vulkan-damage")]
        let rects = match damage {
            Some(Damage::Rects(rects)) => Some(rects),
            _ => None,
        };
        let result = self.gpu.render(
            frame,
            #[cfg(feature = "vulkan-damage")]
            rects,
        );
        self.failed = result.is_err();
        result
    }
}

/// A host window lent to a renderer. The host owns the window,
/// its event loop and every native object behind it. Risco owns
/// only the size and damage cells it keeps here, dispatches
/// nothing, and destroys nothing the host owns. Build one with
/// the `wayland` constructor on Linux or the `win32` one on
/// Windows and hand it to [`ExternalRenderer::open`]. The `'a`
/// borrow ties the
/// window lifetime to the renderer, so the host objects must
/// outlive every renderer built on them.
#[cfg(feature = "embed")]
pub struct ExternalWindow<'a> {
    connection: Box<Connection>,
    _borrow: PhantomData<&'a std::rc::Rc<()>>,
}

#[cfg(feature = "embed")]
impl<'a> ExternalWindow<'a> {
    /// Wrap a host `wl_display` and `wl_surface` pair at a buffer
    /// size in pixels. A null pointer or a nonpositive dimension
    /// returns [`crate::Error::InvalidWindow`] and wraps nothing.
    /// The display and surface must stay live, on this thread, for
    /// as long as any renderer borrows them, and the surface must
    /// not be destroyed or committed by another Vulkan surface
    /// while the renderer lives.
    ///
    /// # Safety
    /// The caller must guarantee both pointers are live Wayland
    /// objects from one connection, usable on this thread, for the
    /// whole `'a` borrow. Nothing in Risco dispatches on the
    /// display or destroys either object.
    #[cfg(target_os = "linux")]
    pub unsafe fn wayland(
        display: *mut c_void,
        surface: *mut c_void,
        size: [i32; 2],
    ) -> DrawResult<Self> {
        if display.is_null() || surface.is_null() || size[0] <= 0 || size[1] <= 0 {
            return Err(crate::Error::InvalidWindow);
        }
        Ok(Self {
            connection: Box::new(Connection::borrowed(display, surface, size)),
            _borrow: PhantomData,
        })
    }

    /// Wrap a host `HWND` and its module handle at a client size
    /// in pixels. A null pointer or a nonpositive dimension
    /// returns [`crate::Error::InvalidWindow`] and wraps nothing.
    /// The window must stay live on this thread for as long as any
    /// renderer borrows it.
    ///
    /// # Safety
    /// The caller must guarantee `hwnd` is a live window on this
    /// thread and `hinstance` its module handle, for the whole
    /// `'a` borrow. Nothing in Risco pumps its messages, focuses
    /// it or destroys it.
    #[cfg(target_os = "windows")]
    pub unsafe fn win32(
        hinstance: *mut c_void,
        hwnd: *mut c_void,
        size: [i32; 2],
    ) -> DrawResult<Self> {
        if hinstance.is_null() || hwnd.is_null() || size[0] <= 0 || size[1] <= 0 {
            return Err(crate::Error::InvalidWindow);
        }
        Ok(Self {
            connection: Box::new(Connection::borrowed(hinstance, hwnd, size)),
            _borrow: PhantomData,
        })
    }

    /// Buffer size in pixels the renderer presents at.
    pub fn size(&self) -> [i32; 2] {
        self.connection.size()
    }

    /// Record a host resize or restore in buffer pixels and mark
    /// the window damaged. A zero dimension is accepted, as for a
    /// minimized window. The next present rebuilds the swapchain
    /// at the new size, and presenting at a zero size fails
    /// without ending the session.
    pub fn resize(&self, size: [i32; 2]) {
        self.connection.set_external_size(size);
    }

    /// Mark the window damaged without a size change. The next
    /// present repaints the whole composition there.
    pub fn damage(&self) {
        self.connection.mark_external_damage();
    }
}

/// Vulkan handles a host already owns, lent to a renderer. The
/// host creates the instance, physical device, logical device
/// and surface, and keeps owning them. Risco builds its
/// swapchain and pipelines on them and destroys none of them.
/// The `'a` borrow ties the handles to the renderer, so the
/// host must drop the renderer before destroying any of them.
#[cfg(feature = "embed")]
#[derive(Clone, Copy, Debug)]
pub struct BorrowedVulkan<'a> {
    instance: *mut c_void,
    physical: *mut c_void,
    device: *mut c_void,
    queue: *mut c_void,
    queue_family: u32,
    surface: *mut c_void,
    _borrow: PhantomData<&'a std::rc::Rc<()>>,
}

#[cfg(feature = "embed")]
impl<'a> BorrowedVulkan<'a> {
    /// Bundle host Vulkan handles. A null instance, physical
    /// device, device or surface returns
    /// [`crate::Error::InvalidWindow`] and bundles nothing. A null
    /// `queue` is accepted and queue 0 of `queue_family` is taken
    /// from the device instead.
    ///
    /// # Safety
    /// The caller must guarantee the handles belong together. The
    /// device must come from the physical device on the instance,
    /// the surface must come from that instance, and
    /// `queue_family` must name a queue of the device that
    /// supports presenting the surface. The device must have
    /// `VK_KHR_swapchain` enabled at creation. Enablement cannot
    /// be queried from the handles, so no check here substitutes
    /// for it. Incremental presentation never chains damage on a
    /// borrowed device, because its extension enablement cannot
    /// be queried from the handles, so a damage present there
    /// falls back to a whole-frame present. All handles must
    /// stay live, and the device must not be lost or destroyed,
    /// for the whole `'a` borrow. The
    /// host must also externally synchronize the borrowed device
    /// while a renderer uses it. Renderer construction and
    /// destruction wait for device idle, and presents submit and
    /// present on the borrowed queue, so the host must serialize
    /// its own submissions on every queue of the device against
    /// those operations. Keeping the handles alive alone is not
    /// sufficient.
    pub unsafe fn new(
        instance: *mut c_void,
        physical: *mut c_void,
        device: *mut c_void,
        queue: *mut c_void,
        queue_family: u32,
        surface: *mut c_void,
    ) -> DrawResult<Self> {
        if instance.is_null() || physical.is_null() || device.is_null() || surface.is_null() {
            return Err(crate::Error::InvalidWindow);
        }
        Ok(Self {
            instance,
            physical,
            device,
            queue,
            queue_family,
            surface,
            _borrow: PhantomData,
        })
    }
}

/// Whether one host-driven present is due. A zero or negative
/// dimension never presents, so a minimized host window rests
/// until its restore resize instead of ending the session.
#[cfg(feature = "embed")]
fn embed_should_present(size: [i32; 2], damaged: bool) -> bool {
    damaged && size[0] > 0 && size[1] > 0
}

/// A renderer over a host window and host loop. There is no loop
/// here. The host calls [`present`](Self::present) when its own
/// loop asks for a frame, and reports resizes and damage through
/// [`resize`](Self::resize) and [`damage`](Self::damage).
/// Presenting never focuses, raises or shows the window, so an
/// embedded panel presents without stealing input from the host.
/// Dropping it destroys the swapchain and pipelines before the
/// host window or borrowed handles are released.
#[cfg(feature = "embed")]
pub struct ExternalRenderer<'a, const N: usize = 3> {
    renderer: Renderer<'a, N>,
    window: &'a ExternalWindow<'a>,
}

#[cfg(feature = "embed")]
impl<'a, const N: usize> ExternalRenderer<'a, N> {
    /// Open a renderer that creates its own Vulkan instance,
    /// device and surface from the host window. Both handles
    /// stay host property and outlive this renderer.
    pub fn open(window: &'a ExternalWindow<'a>) -> DrawResult<Self> {
        let renderer = Renderer {
            gpu: Gpu::open(&window.connection)?,
            failed: false,
        };
        // A fresh swapchain holds no frame yet, even when this
        // window already presented through a dropped renderer.
        window.connection.mark_external_damage();
        Ok(Self { renderer, window })
    }

    /// Open a renderer on borrowed Vulkan handles instead of
    /// creating instance, device and surface. The borrowed
    /// surface must be the Vulkan face of the same host window,
    /// and the host returns to owning every handle when this
    /// drops. A device without swapchain support, a queue
    /// family without graphics support or present support, or a
    /// family index the physical device does not have returns
    /// [`crate::Error::NoDevice`] and creates nothing.
    pub fn open_borrowed(
        window: &'a ExternalWindow<'a>,
        vulkan: BorrowedVulkan<'a>,
    ) -> DrawResult<Self> {
        let renderer = Renderer {
            gpu: Gpu::open_borrowed(&window.connection, &vulkan)?,
            failed: false,
        };
        window.connection.mark_external_damage();
        Ok(Self { renderer, window })
    }

    /// Backend name for this session.
    pub fn name(&self) -> &CStr {
        self.renderer.name()
    }

    /// Whether this renderer draws non-source-over blend modes,
    /// as [`Renderer::blend_modes_supported`]. A renderer on
    /// borrowed Vulkan handles always reports false: whether the
    /// host enabled the advanced blend extension and its
    /// coherent-operations feature cannot be queried from the
    /// handles, so a blended batch there returns
    /// [`crate::Error::UnsupportedBlend`]. Requires the
    /// `blend-gpu` feature.
    #[cfg(feature = "blend-gpu")]
    pub fn blend_modes_supported(&self) -> bool {
        self.renderer.blend_modes_supported()
    }

    /// Buffer size in pixels presentations target.
    pub fn size(&self) -> [i32; 2] {
        self.window.size()
    }

    /// Whether the host should ask for a frame now. True from
    /// construction and after [`damage`](Self::damage) or
    /// [`resize`](Self::resize), false after a successful
    /// present, and false at a zero size however damaged.
    pub fn needs_present(&self) -> bool {
        embed_should_present(
            self.window.size(),
            self.window.connection.external_damaged(),
        )
    }

    /// Mark the next frame due without a size change.
    pub fn damage(&mut self) {
        self.window.damage();
    }

    /// Record a host resize in buffer pixels. The next present
    /// rebuilds the swapchain there. A zero dimension rests the
    /// renderer until a nonzero resize.
    pub fn resize(&mut self, size: [i32; 2]) {
        self.window.resize(size);
    }

    /// Present one composition now, on this thread. Success
    /// clears the damage mark. A zero size returns
    /// [`crate::Error::InvalidWindow`] without presenting and
    /// keeps the session usable after a restore resize. Any
    /// other failure ends the session exactly as
    /// [`Renderer::present`] does.
    pub fn present(&mut self, frame: &crate::Composition<'_, N>) -> DrawResult {
        self.present_frame(
            frame,
            #[cfg(feature = "vulkan-damage")]
            None,
        )
    }

    /// Present one composition with damage now, on this thread.
    /// The damage contract, the widening cases and the fallback
    /// where incremental presentation is unavailable match
    /// [`Renderer::present_with_damage`]. Size, damage-mark and
    /// failure behavior match [`ExternalRenderer::present`].
    /// Requires the `vulkan-damage` feature.
    #[cfg(feature = "vulkan-damage")]
    pub fn present_with_damage(
        &mut self,
        frame: &crate::Composition<'_, N>,
        damage: Damage<'_>,
    ) -> DrawResult {
        self.present_frame(frame, Some(damage))
    }

    fn present_frame(
        &mut self,
        frame: &crate::Composition<'_, N>,
        #[cfg(feature = "vulkan-damage")] damage: Option<Damage<'_>>,
    ) -> DrawResult {
        let size = self.window.size();
        if size[0] <= 0 || size[1] <= 0 {
            return Err(crate::Error::InvalidWindow);
        }
        #[cfg(feature = "vulkan-damage")]
        let result = match damage {
            Some(damage) => self.renderer.present_with_damage(frame, damage),
            None => self.renderer.present(frame),
        };
        #[cfg(not(feature = "vulkan-damage"))]
        let result = self.renderer.present(frame);
        if result.is_ok() {
            self.window.connection.clear_external_damage();
        }
        result
    }

    /// Upload an image into a GPU texture owned by this renderer.
    /// The handle follows the same rules as
    /// [`Renderer::create_texture`].
    #[cfg(feature = "textures")]
    pub fn create_texture(&mut self, image: &crate::Image) -> DrawResult<crate::Texture> {
        self.renderer.create_texture(image)
    }

    /// Upload one leased external frame into a GPU texture
    /// owned by this renderer. The rules match
    /// [`Renderer::create_external_texture`]. Requires the
    /// `external-image` feature.
    #[cfg(feature = "external-image")]
    pub fn create_external_texture<R: FnOnce()>(
        &mut self,
        lease: &crate::ImageLease<'_, R>,
    ) -> DrawResult<crate::Texture> {
        self.renderer.create_external_texture(lease)
    }

    /// Re-upload an image whose revision changed. The rules
    /// match [`Renderer::update_texture`].
    #[cfg(feature = "textures")]
    pub fn update_texture(&mut self, texture: crate::Texture, image: &crate::Image) -> DrawResult {
        self.renderer.update_texture(texture, image)
    }

    /// Replace an external texture whole from the next leased
    /// frame. The rules match
    /// [`Renderer::update_external_texture`]. Requires the
    /// `external-image` feature.
    #[cfg(feature = "external-image")]
    pub fn update_external_texture<R: FnOnce()>(
        &mut self,
        texture: crate::Texture,
        lease: &crate::ImageLease<'_, R>,
    ) -> DrawResult {
        self.renderer.update_external_texture(texture, lease)
    }

    /// Free a texture slot. The rules match
    /// [`Renderer::destroy_texture`].
    #[cfg(feature = "textures")]
    pub fn destroy_texture(&mut self, texture: crate::Texture) -> DrawResult {
        self.renderer.destroy_texture(texture)
    }
}

/// Open a window with `title` and logical `size`, decorated by
/// the compositor and resizable. The scoped borrow keeps the
/// platform dispatch state stable until the GPU drops. This is
/// [`with_window_options`] with default [`WindowOptions`].
pub fn with_window<const N: usize, T>(
    title: &CStr,
    size: [u16; 2],
    body: impl FnOnce(&mut Window<'_>, &mut Renderer<'_, N>) -> DrawResult<T>,
) -> DrawResult<T> {
    with_window_options(WindowOptions::new(title, size), body)
}

/// Open a window from validated [`WindowOptions`]. The scoped
/// borrow keeps the platform dispatch state stable until the GPU
/// drops. Options are checked before any connection opens, so a
/// rejected set creates no window and no renderer.
pub fn with_window_options<const N: usize, T>(
    options: WindowOptions<'_>,
    body: impl FnOnce(&mut Window<'_>, &mut Renderer<'_, N>) -> DrawResult<T>,
) -> DrawResult<T> {
    Connection::with_window_options(&options, |connection| {
        let mut renderer = Renderer {
            gpu: Gpu::open(connection)?,
            failed: false,
        };
        body(&mut Window(connection), &mut renderer)
    })
}

/// Open a window for CPU presentation with `title` and logical
/// `size`, decorated and resizable like [`with_window`], but never
/// create a Vulkan device. The body presents frames with
/// [`Window::present_pixels`] instead of a [`Renderer`]. Input,
/// wait and frame-request semantics match `with_window`. On
/// Wayland a compositor without `wl_shm` fails the open with
/// [`crate::Error::MissingProtocol`] before the body runs.
#[cfg(feature = "soft-present")]
pub fn with_cpu_window<T>(
    title: &CStr,
    size: [u16; 2],
    body: impl FnOnce(&mut Window<'_>) -> DrawResult<T>,
) -> DrawResult<T> {
    with_cpu_window_options(WindowOptions::new(title, size), body)
}

/// Open a CPU-presentation window from validated [`WindowOptions`].
/// The loop, controls and errors match [`with_cpu_window`], and
/// the options carry the same choices, [`Pacing::Unlocked`]
/// included, so a soft-presented loop can run ahead of refresh at
/// its own buffer-release pace.
#[cfg(feature = "soft-present")]
pub fn with_cpu_window_options<T>(
    options: WindowOptions<'_>,
    body: impl FnOnce(&mut Window<'_>) -> DrawResult<T>,
) -> DrawResult<T> {
    Connection::with_window_options(&options, |connection| {
        #[cfg(target_os = "linux")]
        if !connection.has_shm() {
            return Err(crate::Error::MissingProtocol);
        }
        body(&mut Window(connection))
    })
}

fn should_present(control: Control, presented_once: bool) -> bool {
    match control {
        Control::Skip => !presented_once,
        Control::Exit => false,
        Control::Animate | Control::Wait => true,
    }
}

/// Open a window and drive it from a paint callback until the callback
/// returns [`Control::Exit`], the window closes, or a call fails.
///
/// Each redraw resets the scene, keeping retained geometry, and calls
/// `paint` with the frame state. Unless `paint` returns `Exit` or `Skip`,
/// the scene is presented after the callback returns. `Exit` stops the
/// loop without presenting that call's scene. [`Control::Animate`] also requests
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
    paint: impl FnMut(Frame<'_>, &mut Scene) -> DrawResult<Control>,
) -> DrawResult {
    run_with_options(WindowOptions::new(title, size), paint)
}

/// Open a window from validated [`WindowOptions`] and drive it
/// from a paint callback. The loop, controls and errors match
/// [`run`]. Runtime window changes need the manual
/// [`with_window_options`] loop, because the callback never sees
/// the window.
pub fn run_with_options(
    options: WindowOptions<'_>,
    mut paint: impl FnMut(Frame<'_>, &mut Scene) -> DrawResult<Control>,
) -> DrawResult {
    with_window_options::<3, _>(options, |window, renderer| {
        let mut scene = Scene::default();
        let mut presented_once = false;
        #[cfg(feature = "input")]
        let mut events = [InputEvent::PointerLeave; INPUT_QUEUE_CAPACITY];
        while let Event::Redraw {
            size,
            space_pressed,
        } = window.wait()?
        {
            #[cfg(feature = "input")]
            let drained = window.drain_input(&mut events);
            let name = renderer.name();
            let frame = Frame {
                size: size.map(|n| n as f32),
                logical_size: window.logical_size().map(|n| n as f32),
                buffer_scale: window.buffer_scale(),
                space_pressed,
                window_state: window.window_state(),
                renderer: name,
                #[cfg(feature = "input")]
                events: drained,
            };
            scene.reset();
            let control = paint(frame, &mut scene)?;
            match control {
                Control::Exit => break,
                Control::Animate => window.request_frame()?,
                Control::Wait | Control::Skip => {}
            }
            if should_present(control, presented_once) {
                // The frame above borrows the renderer name, so this loop
                // submits through the GPU directly. An error still ends the
                // session here, because it propagates out of with_window.
                // The blend check `Renderer::present` runs applies here
                // too, or a callback batch would draw source-over.
                let composition = scene.composition();
                #[cfg(feature = "blend")]
                validate_blend_layers(&composition, renderer.gpu.advanced_blend())?;
                renderer.gpu.render(
                    &composition,
                    #[cfg(feature = "vulkan-damage")]
                    None,
                )?;
                presented_once = true;
            }
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::{
        Control, Decorations, FramePacing, MAX_WAIT_MS, NOMINAL_FRAME_MS, Pacing,
        WindowCapabilities, WindowOptions, WindowState, capped_wait, check_bound_pair,
        frame_pacing, frame_request_due, options_bounds, remaining, should_present, texture_loss,
        wait_timeout_ms,
    };
    use crate::Error;
    use std::time::{Duration, Instant};

    // The shared check both Vulkan submission routes run:
    // `Renderer::present` and the `run` callback loop. On a
    // device that cannot blend, a blended batch in any layer
    // kind rejects; an empty blended batch and a source-over
    // batch pass. A device that can blend accepts every kind.
    #[cfg(feature = "blend")]
    #[test]
    fn blend_validation_rejects_nonempty_blended_layers() {
        use super::validate_blend_layers;
        use crate::{Batch, BlendMode, Camera, Composition, Layer};

        let mut blended = Batch::default();
        blended.rect(0., 0., 1., 1., [255, 0, 0, 255]).unwrap();
        blended.set_blend_mode(BlendMode::Multiply);
        for layer in [
            Layer::Flat(&blended),
            Layer::Backdrop(&blended),
            Layer::World(&blended),
        ] {
            let frame = Composition {
                clear: [0, 0, 0, 255],
                camera: Camera::default(),
                layers: [layer],
            };
            assert_eq!(
                validate_blend_layers(&frame, false),
                Err(Error::UnsupportedBlend)
            );
            assert_eq!(validate_blend_layers(&frame, true), Ok(()));
        }

        let mut empty = Batch::default();
        empty.set_blend_mode(BlendMode::Multiply);
        let mut over = Batch::default();
        over.rect(0., 0., 1., 1., [255, 0, 0, 255]).unwrap();
        let frame = Composition {
            clear: [0, 0, 0, 255],
            camera: Camera::default(),
            layers: [Layer::Flat(&empty), Layer::Flat(&over), Layer::Empty],
        };
        assert_eq!(validate_blend_layers(&frame, false), Ok(()));
    }

    #[cfg(feature = "soft-present")]
    #[test]
    fn cpu_present_sizes_reject_unrepresentable_frames() {
        use super::checked_present_len;
        assert_eq!(checked_present_len(4, 3, 48), Ok(()));
        assert_eq!(checked_present_len(0, 3, 0), Err(crate::Error::InvalidSize));
        assert_eq!(checked_present_len(4, 0, 0), Err(crate::Error::InvalidSize));
        assert_eq!(
            checked_present_len(4, 3, 47),
            Err(crate::Error::InvalidSize)
        );
        // Past the signed native range, and past the doubled
        // pool size the Wayland backend passes as i32.
        assert_eq!(
            checked_present_len(i32::MAX as u32 + 1, 1, 4),
            Err(crate::Error::CapacityOverflow)
        );
        assert_eq!(
            checked_present_len(1, i32::MAX as u32 + 1, 4),
            Err(crate::Error::CapacityOverflow)
        );
        assert_eq!(
            checked_present_len(30000, 30000, 3_600_000_000),
            Err(crate::Error::CapacityOverflow)
        );
        assert_eq!(
            checked_present_len(u32::MAX, u32::MAX, 0),
            Err(crate::Error::CapacityOverflow)
        );
    }

    #[cfg(feature = "soft-present")]
    #[test]
    fn premultiplied_copy_swaps_channels_only() {
        use super::copy_present_pixels;
        // Opaque, translucent and transparent pixels: the copy
        // swaps red and blue and carries every byte value
        // through unchanged, alpha included.
        let src: [u8; 12] = [10, 20, 30, 255, 200, 100, 50, 128, 0, 0, 0, 0];
        let mut dst = [0u8; 12];
        copy_present_pixels(&mut dst, &src, crate::PixelFormat::Rgba8Premultiplied, true);
        assert_eq!(dst, [30, 20, 10, 255, 50, 100, 200, 128, 0, 0, 0, 0]);
        // Presenting premultiplied bytes lands on the same native
        // bytes as presenting the straight form: premultiplying
        // the straight pixel first, then swapping, is the whole
        // straight conversion.
        let straight: crate::Color = [200, 100, 50, 128];
        let premultiplied = crate::premultiplied_bytes(straight);
        let mut via_premultiplied = [0u8; 4];
        copy_present_pixels(
            &mut via_premultiplied,
            &premultiplied,
            crate::PixelFormat::Rgba8Premultiplied,
            true,
        );
        assert_eq!(
            via_premultiplied,
            [
                premultiplied[2],
                premultiplied[1],
                premultiplied[0],
                premultiplied[3]
            ]
        );
        // The shared present copy covers both alpha forms and
        // both channel orders with the same bytes: straight input
        // premultiplies first, opaque pixels pass through, and a
        // premultiplied input stored unswapped is a plain copy.
        let mut plain = [0u8; 12];
        copy_present_pixels(
            &mut plain,
            &src,
            crate::PixelFormat::Rgba8Premultiplied,
            false,
        );
        assert_eq!(plain, src);
        let mut straight_plain = [0u8; 12];
        copy_present_pixels(
            &mut straight_plain,
            &src,
            crate::PixelFormat::Rgba8Straight,
            false,
        );
        assert_eq!(
            straight_plain,
            [10, 20, 30, 255, 100, 50, 25, 128, 0, 0, 0, 0]
        );
        let mut straight_swapped = [0u8; 12];
        copy_present_pixels(
            &mut straight_swapped,
            &src,
            crate::PixelFormat::Rgba8Straight,
            true,
        );
        assert_eq!(
            straight_swapped,
            [30, 20, 10, 255, 25, 50, 100, 128, 0, 0, 0, 0]
        );
        // BGRA input in either alpha form lands on the same
        // native premultiplied bytes as the RGBA input above:
        // a BGRA premultiplied frame presents into a BGRA
        // destination with no swap at all, and a straight BGRA
        // pixel premultiplies from its unswapped color.
        let mut bgra_plain = [0u8; 12];
        copy_present_pixels(
            &mut bgra_plain,
            &[30, 20, 10, 255, 50, 100, 200, 128, 0, 0, 0, 0],
            crate::PixelFormat::Bgra8Premultiplied,
            true,
        );
        assert_eq!(bgra_plain, [30, 20, 10, 255, 50, 100, 200, 128, 0, 0, 0, 0]);
        let mut bgra_swapped = [0u8; 4];
        copy_present_pixels(
            &mut bgra_swapped,
            &[50, 100, 200, 128],
            crate::PixelFormat::Bgra8Premultiplied,
            false,
        );
        assert_eq!(bgra_swapped, [200, 100, 50, 128]);
        let mut bgra_straight = [0u8; 12];
        copy_present_pixels(
            &mut bgra_straight,
            &[30, 20, 10, 255, 50, 100, 200, 128, 0, 0, 0, 0],
            crate::PixelFormat::Bgra8Straight,
            false,
        );
        assert_eq!(
            bgra_straight,
            [10, 20, 30, 255, 100, 50, 25, 128, 0, 0, 0, 0]
        );
        let mut bgra_straight_native = [0u8; 4];
        copy_present_pixels(
            &mut bgra_straight_native,
            &[50, 100, 200, 128],
            crate::PixelFormat::Bgra8Straight,
            true,
        );
        assert_eq!(bgra_straight_native, [25, 50, 100, 128]);
        // Acquired direct frames report the layout their pool
        // was created in: the ABGR8888 value reads red first,
        // every other token value is the ARGB8888 pool whose
        // bytes run blue first.
        assert_eq!(
            super::cpu_frame_format(0x3432_4241),
            crate::PixelFormat::Rgba8Premultiplied
        );
        assert_eq!(
            super::cpu_frame_format(0),
            crate::PixelFormat::Bgra8Premultiplied
        );
    }

    #[cfg(feature = "soft-present")]
    #[test]
    fn damage_rectangles_clamp_to_the_frame() {
        use super::{Damage, DamageRect};
        // Naming no damage is the full frame, as the plain
        // presents have always done.
        assert_eq!(Damage::default(), Damage::Full);
        // Inside stays, each crossed edge clamps to the frame,
        // and a rectangle that starts inside saturates instead
        // of wrapping its far edge back into the frame.
        assert_eq!(
            DamageRect::new(1, 2, 3, 4).clamped(10, 10),
            Some(DamageRect::new(1, 2, 3, 4))
        );
        assert_eq!(
            DamageRect::new(8, 9, 10, 10).clamped(10, 10),
            Some(DamageRect::new(8, 9, 2, 1))
        );
        assert_eq!(
            DamageRect::new(9, 0, u32::MAX, 1).clamped(10, 10),
            Some(DamageRect::new(9, 0, 1, 1))
        );
        assert_eq!(
            DamageRect::new(0, 0, 10, 10).clamped(10, 10),
            Some(DamageRect::new(0, 0, 10, 10))
        );
        // Empty and fully outside rectangles damage nothing,
        // on either axis and at the far corner.
        for rect in [
            DamageRect::new(0, 0, 0, 5),
            DamageRect::new(0, 0, 5, 0),
            DamageRect::new(10, 0, 5, 5),
            DamageRect::new(0, 10, 5, 5),
            DamageRect::new(u32::MAX, u32::MAX, 5, 5),
        ] {
            assert_eq!(rect.clamped(10, 10), None, "{rect:?}");
        }
    }

    #[cfg(feature = "soft-present")]
    #[test]
    fn damage_region_copy_matches_the_full_copy_inside_only() {
        use super::{DamageRect, copy_present_pixels, copy_present_region};
        // A 4x3 frame whose pixels name their index, presented
        // over a previous frame of one repeated byte.
        let src: Vec<u8> = (0..12u8).flat_map(|i| [i, i, i, 255]).collect();
        for format in [
            crate::PixelFormat::Rgba8Premultiplied,
            crate::PixelFormat::Rgba8Straight,
            crate::PixelFormat::Bgra8Premultiplied,
            crate::PixelFormat::Bgra8Straight,
        ] {
            for swap_rb in [false, true] {
                let mut full = vec![0xAA; src.len()];
                copy_present_pixels(&mut full, &src, format, swap_rb);
                // Two rectangles, one clamped from past the
                // corner, copied in sequence over the previous
                // frame: inside them the bytes match the full
                // copy, outside them the previous frame stands.
                let mut partial = vec![0xAA; src.len()];
                for rect in [DamageRect::new(1, 0, 2, 2), DamageRect::new(3, 2, 9, 9)] {
                    let rect = rect.clamped(4, 3).unwrap();
                    copy_present_region(&mut partial, &src, 4, rect, format, swap_rb);
                }
                for pixel in 0..12usize {
                    let (x, y) = (pixel % 4, pixel / 4);
                    let inside = ((1..3).contains(&x) && y < 2) || (x == 3 && y == 2);
                    let span = pixel * 4..pixel * 4 + 4;
                    if inside {
                        assert_eq!(partial[span.clone()], full[span], "{format:?} {swap_rb}");
                    } else {
                        assert_eq!(partial[span], [0xAA; 4], "{format:?} {swap_rb}");
                    }
                }
            }
        }
    }

    #[cfg(feature = "soft-present")]
    #[test]
    fn damage_converts_to_logical_coordinates_covering_the_rect() {
        use super::{DamageRect, damage_to_logical};
        // Scale 1 is the identity, and a missing logical size
        // passes the buffer rectangle through as over-damage.
        assert_eq!(
            damage_to_logical(DamageRect::new(3, 4, 5, 6), [100, 80], [100, 80]),
            [3, 4, 5, 6]
        );
        assert_eq!(
            damage_to_logical(DamageRect::new(3, 4, 5, 6), [100, 80], [0, 0]),
            [3, 4, 5, 6]
        );
        // Scale 2 halves, flooring the origin and ceiling the
        // far edge so odd buffer pixels still cover their
        // logical unit.
        assert_eq!(
            damage_to_logical(DamageRect::new(3, 5, 4, 4), [200, 160], [100, 80]),
            [1, 2, 3, 3]
        );
        // A fractional scale and a one-pixel rectangle at the
        // far edge convert to a nonempty logical rectangle
        // inside the surface.
        assert_eq!(
            damage_to_logical(DamageRect::new(149, 0, 1, 3), [150, 150], [100, 100]),
            [99, 0, 1, 2]
        );
        assert_eq!(
            damage_to_logical(DamageRect::new(0, 0, 150, 150), [150, 150], [100, 100]),
            [0, 0, 100, 100]
        );
    }

    #[test]
    fn pacing_defaults_to_compositor_and_unlocks_the_frame_deadline() {
        // Existing callers see no change: the default options paced
        // by the compositor validate exactly as before.
        let options = WindowOptions::new(c"pacing", [320, 240]);
        assert_eq!(options.pacing, Pacing::Compositor);
        assert_eq!(Pacing::default(), Pacing::Compositor);
        assert_eq!(options.validate(), Ok(()));
        let mut unlocked = WindowOptions::new(c"pacing", [320, 240]);
        unlocked.pacing = Pacing::Unlocked;
        assert_eq!(unlocked.validate(), Ok(()));
        // Compositor pacing on Windows waits out the nominal frame
        // deadline. Unlocked pacing is due at once at any tick, so
        // a poll or consult after the present that followed the
        // request delivers the next redraw without a flush wait.
        assert!(!frame_request_due(false, 1_000, 1_016));
        assert!(frame_request_due(false, 1_016, 1_016));
        assert!(frame_request_due(true, 1_000, 1_016));
        assert!(frame_request_due(true, 0, u64::MAX));
    }

    #[test]
    fn skip_presents_only_until_the_first_frame() {
        assert!(should_present(Control::Animate, false));
        assert!(should_present(Control::Wait, false));
        assert!(should_present(Control::Skip, false));
        assert!(should_present(Control::Animate, true));
        assert!(should_present(Control::Wait, true));
        assert!(!should_present(Control::Skip, true));
        assert!(!should_present(Control::Exit, false));
        assert!(!should_present(Control::Exit, true));
    }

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
    fn window_wire_values_map_to_state_and_capabilities() {
        let state = WindowState::from_wire(&[1, 4, 9, 99, 0]);
        assert!(state.is_maximized());
        assert!(state.is_activated());
        assert!(state.is_suspended());
        assert!(!state.is_fullscreen());
        assert!(!state.is_resizing());
        assert!(state.contains(WindowState::MAXIMIZED | WindowState::SUSPENDED));
        assert!(WindowState::from_wire(&[]).is_empty());
        assert!(WindowState::from_wire(&[42]).is_empty());

        let capabilities = WindowCapabilities::from_wire(&[1, 3, 99]);
        assert!(capabilities.can_show_window_menu());
        assert!(capabilities.can_fullscreen());
        assert!(!capabilities.can_maximize());
        assert!(!capabilities.can_minimize());
        assert!(capabilities.contains(WindowCapabilities::WINDOW_MENU));
        assert!(WindowCapabilities::from_wire(&[]).is_empty());
    }

    #[test]
    fn window_options_reject_conflicting_choices_before_opening() {
        let invalid = Error::InvalidWindow;
        let base = WindowOptions::new(c"Game", [1280, 720]);
        assert_eq!(base.validate(), Ok(()));
        assert_eq!(base.decorations, Decorations::ServerSide);
        assert!(base.resizable);
        assert_eq!(options_bounds(&base), ([0, 0], [0, 0]));

        let mut both = WindowOptions::new(c"Game", [1280, 720]);
        both.maximized = true;
        both.fullscreen = true;
        assert_eq!(both.validate(), Err(invalid));

        let mut crossed = WindowOptions::new(c"Game", [1280, 720]);
        crossed.min_size = Some([800, 600]);
        crossed.max_size = Some([640, 480]);
        assert_eq!(crossed.validate(), Err(invalid));

        let mut zero = WindowOptions::new(c"Game", [1280, 720]);
        zero.min_size = Some([0, 600]);
        assert_eq!(zero.validate(), Err(invalid));

        let mut fixed = WindowOptions::new(c"Game", [1280, 720]);
        fixed.resizable = false;
        fixed.max_size = Some([1920, 1080]);
        assert_eq!(fixed.validate(), Err(invalid));
        fixed.max_size = None;
        assert_eq!(fixed.validate(), Ok(()));
        assert_eq!(options_bounds(&fixed), ([1280, 720], [1280, 720]));

        let mut empty_id = WindowOptions::new(c"Game", [1280, 720]);
        empty_id.app_id = Some(c"");
        assert_eq!(empty_id.validate(), Err(invalid));

        let bad_id = std::ffi::CStr::from_bytes_with_nul(&[0xff, 0]).unwrap();
        let mut bad = WindowOptions::new(c"Game", [1280, 720]);
        bad.app_id = Some(bad_id);
        assert_eq!(bad.validate(), Err(invalid));

        assert_eq!(check_bound_pair([800, 600], [640, 480]), Err(invalid));
        assert_eq!(check_bound_pair([0, 600], [640, 0]), Ok(()));
        assert_eq!(check_bound_pair([-1, 0], [0, 0]), Err(invalid));
    }

    #[cfg(feature = "embed")]
    #[test]
    fn external_window_tracks_host_resize_and_damage_without_a_gpu() {
        use super::{ExternalWindow, embed_should_present};
        // The borrowed shell stores the pointers and reads nothing
        // through them, and its drop releases nothing, so dangling
        // addresses pin the size and damage state without a display.
        let dangling = std::ptr::NonNull::<std::ffi::c_void>::dangling().as_ptr();
        let window = unsafe {
            #[cfg(target_os = "linux")]
            {
                assert!(matches!(
                    ExternalWindow::wayland(std::ptr::null_mut(), dangling, [640, 360]),
                    Err(Error::InvalidWindow)
                ));
                assert!(matches!(
                    ExternalWindow::wayland(dangling, dangling, [0, 360]),
                    Err(Error::InvalidWindow)
                ));
                ExternalWindow::wayland(dangling, dangling, [640, 360]).unwrap()
            }
            #[cfg(target_os = "windows")]
            {
                assert!(matches!(
                    ExternalWindow::win32(std::ptr::null_mut(), dangling, [640, 360]),
                    Err(Error::InvalidWindow)
                ));
                assert!(matches!(
                    ExternalWindow::win32(dangling, dangling, [640, -1]),
                    Err(Error::InvalidWindow)
                ));
                ExternalWindow::win32(dangling, dangling, [640, 360]).unwrap()
            }
            #[cfg(not(any(target_os = "linux", target_os = "windows")))]
            {
                unreachable!()
            }
        };
        for _ in 0..3 {
            assert_eq!(window.size(), [640, 360]);
            assert!(window.connection.external_damaged());
            window.connection.clear_external_damage();
            assert!(!window.connection.external_damaged());
            window.damage();
            assert!(window.connection.external_damaged());
            assert!(embed_should_present(window.size(), true));
        }
        // Minimized rests, and the restore resize re-arms damage.
        window.resize([0, 0]);
        assert_eq!(window.size(), [0, 0]);
        assert!(!embed_should_present(window.size(), true));
        assert!(!embed_should_present(window.size(), false));
        window.resize([320, 240]);
        assert_eq!(window.size(), [320, 240]);
        assert!(embed_should_present(window.size(), true));
        assert!(!embed_should_present(window.size(), false));
        assert!(!embed_should_present([-1, 240], true));
        drop(window);
    }

    #[cfg(feature = "embed")]
    #[test]
    fn borrowed_vulkan_rejects_null_required_handles() {
        use super::BorrowedVulkan;
        // SAFETY: Null handles are rejected before any handle is
        // read, and the accepted bundle is never used here.
        let accepted = unsafe {
            let null = std::ptr::null_mut();
            let one = std::ptr::NonNull::<std::ffi::c_void>::dangling().as_ptr();
            assert!(matches!(
                BorrowedVulkan::new(null, one, one, one, 0, one),
                Err(Error::InvalidWindow)
            ));
            assert!(matches!(
                BorrowedVulkan::new(one, null, one, one, 0, one),
                Err(Error::InvalidWindow)
            ));
            assert!(matches!(
                BorrowedVulkan::new(one, one, null, one, 0, one),
                Err(Error::InvalidWindow)
            ));
            assert!(matches!(
                BorrowedVulkan::new(one, one, one, one, 0, null),
                Err(Error::InvalidWindow)
            ));
            // A null queue alone is the documented derive case.
            BorrowedVulkan::new(one, one, one, null, 7, one).unwrap()
        };
        assert_eq!(accepted.queue_family, 7);
        assert!(accepted.queue.is_null());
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
