//! AppKit runs on the calling main thread. The application owns its
//! process-wide event queue. A window session owns only its own objects.
#[cfg(all(
    risco_smoke,
    feature = "ime",
    any(not(feature = "metal"), feature = "soft-present")
))]
#[path = "../../tools/appkit-check.rs"]
pub(super) mod check_window;
mod menu;
mod objc;
#[cfg(feature = "input")]
use super::{CursorShape, InputEvent, ResizeEdge, input::InputTracker};
use super::{
    Decorations, Event, NativeHandle, Pacing, WindowCapabilities, WindowOptions, WindowState,
    check_bound, check_bound_pair, options_bounds,
};
use crate::{DrawResult, Error};
use objc::*;
use std::{
    cell::{Cell, RefCell},
    ffi::CStr,
    marker::PhantomData,
    rc::{Rc, Weak},
    time::{Duration, Instant},
};

#[cfg(not(feature = "metal"))]
mod cpu;
#[cfg(not(feature = "metal"))]
pub(super) use cpu::Gpu;
#[cfg(feature = "metal-host")]
mod host;
#[cfg(any(feature = "metal", feature = "metal-host"))]
mod metal;
#[cfg(feature = "metal-host")]
pub use host::{MetalRenderer, MetalTarget};
#[cfg(feature = "metal")]
pub(super) use metal::Gpu;
#[cfg(feature = "metal")]
use metal::Submission;

#[cfg(feature = "ime")]
mod ime;
#[cfg(feature = "ime")]
impl std::ops::Deref for State {
    type Target = ime::Client;
    fn deref(&self) -> &Self::Target {
        &self.client
    }
}

#[derive(Default)]
struct State {
    pixels: Cell<[i32; 2]>,
    logical: Cell<[i32; 2]>,
    min_size: Cell<[i32; 2]>,
    max_size: Cell<[i32; 2]>,
    close: Cell<bool>,
    dirty: Cell<bool>,
    space: Cell<bool>,
    #[cfg(all(feature = "input", not(feature = "ime")))]
    input: RefCell<InputTracker>,
    #[cfg(feature = "ime")]
    client: std::rc::Rc<ime::Client>,
    #[cfg(feature = "wake")]
    wake: super::wake::Wake,
}
impl State {
    escape_pressed_method!();
    #[cfg(feature = "input")]
    sync_input_dirty_method!();

    fn key_down(&self, key: u16, repeat: bool) {
        if !repeat {
            match key {
                53 => self.escape_pressed(),
                49 => self.space.set(true),
                _ => {}
            }
            self.dirty.set(true);
        }
        #[cfg(feature = "input")]
        self.input
            .borrow_mut()
            .press_key_event(super::apple_keys::evdev(key));
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FrameDriver {
    Timer,
    #[cfg(feature = "metal")]
    Layer,
    Unlocked,
}

// AppKit has one event queue. Nested window callbacks unwind in reverse
// order, so a weak chain can find the owner without retaining any session.
thread_local! {
    static CURRENT: RefCell<Weak<Connection>> = const { RefCell::new(Weak::new()) };
}

pub(super) struct Connection {
    parent: Weak<Connection>,
    app: Id,
    mode: Owned,
    native_timers: bool,
    window: Owned,
    view: Owned,
    state: State,
    scale: Cell<f32>,
    driver: Cell<FrameDriver>,
    next: Cell<Option<Instant>>,
    status: Cell<WindowState>,
    #[cfg(feature = "input")]
    hidden: Cell<bool>,
    #[cfg(feature = "input")]
    drag: RefCell<Option<input::Drag>>,
    #[cfg(any(not(feature = "metal"), feature = "soft-present"))]
    bitmap: RefCell<Option<Bitmap>>,
    #[cfg(feature = "soft-present")]
    back: RefCell<Back>,
}

impl Drop for Connection {
    fn drop(&mut self) {
        CURRENT.replace(std::mem::take(&mut self.parent));
        let _pool = Pool::new();
        let center = send!(get(c"NSNotificationCenter"),c"defaultCenter";Id);
        for (name, source) in self.restore_notifications() {
            send!(center,c"removeObserver:name:object:",Id=>self.window.0,Id=>name,Id=>source);
        }
        #[cfg(feature = "input")]
        self.set_cursor(CursorShape::Default);
        #[cfg(feature = "ime")]
        ime::detach(self.view.0);
        send!(self.window.0,c"orderOut:",Id=>NIL);
        send!(self.window.0, c"close");
    }
}

fn style(decorations: Decorations, resizable: bool) -> usize {
    let base = match decorations {
        Decorations::ServerSide => 7,
        Decorations::ClientSide => 0,
    };
    base | if resizable { 8 } else { 0 }
}
fn dimensions(size: [i32; 2]) -> Size {
    Size {
        width: f64::from(size[0]),
        height: f64::from(size[1]),
    }
}
impl Connection {
    connection_methods!(store_bounds);

    pub fn with_window_options<T>(
        options: &WindowOptions<'_>,
        body: impl FnOnce(&Self) -> DrawResult<T>,
    ) -> DrawResult<T> {
        options.validate()?;
        if !yes(get(c"NSThread"), c"isMainThread") {
            return Err(Error::InvalidWindow);
        }
        let _pool = Pool::new();
        let app = send!(get(c"NSApplication"),c"sharedApplication";Id);
        if app == NIL {
            return Err(Error::InvalidWindow);
        }
        // A manual event loop never calls NSApplication.run, so isRunning
        // alone cannot tell whether an earlier window finished launching.
        thread_local! {
            static LAUNCHED: Cell<bool> = const { Cell::new(false) };
        }
        let class = window_class()?;
        let launch = !LAUNCHED.get() && !yes(app, c"isRunning");
        if launch {
            send!(app,c"setActivationPolicy:",isize=>0;ObjBool);
        }
        // AppKit can supply a default menu during finishLaunching.
        menu::install(app, class)?;
        if launch {
            LAUNCHED.set(true);
            send!(app, c"finishLaunching");
        }
        let size = options.size.map(i32::from);
        let bounds = Rect {
            origin: Point::default(),
            size: dimensions(size),
        };
        let window = Owned::new(
            send!(send!(class,c"alloc";Id),c"initWithContentRect:styleMask:backing:defer:",Rect=>bounds,usize=>style(options.decorations,options.resizable),usize=>2,ObjBool=>NO;Id),
        )?;
        flag(window.0, c"setReleasedWhenClosed:", false);
        flag(window.0, c"setAcceptsMouseMovedEvents:", true);
        #[cfg(feature = "ime")]
        let allocated = send!(ime::view_class()?,c"alloc";Id);
        #[cfg(not(feature = "ime"))]
        let allocated = alloc(c"NSImageView");
        let view = Owned::new(send!(allocated,c"initWithFrame:",Rect=>bounds;Id))?;
        // NSImageScaleAxesIndependently fits backing pixels to the logical view.
        send!(view.0,c"setImageScaling:",usize=>1);
        send!(view.0,c"setAutoresizingMask:",usize=>18);
        send!(window.0,c"setContentView:",Id=>view.0);
        let connection = Rc::new(Self {
            parent: CURRENT.with_borrow(Weak::clone),
            app,
            mode: Owned::new(send!(string(c"kCFRunLoopDefaultMode"),c"retain";Id))?,
            native_timers: responds(window.0, c"backingScaleFactor"),
            window,
            view,
            state: State {
                pixels: Cell::new(size),
                logical: Cell::new(size),
                dirty: Cell::new(true),
                ..State::default()
            },
            scale: Cell::new(1.),
            driver: Cell::new(match options.pacing {
                Pacing::Compositor => FrameDriver::Timer,
                Pacing::Unlocked => FrameDriver::Unlocked,
            }),
            next: Cell::default(),
            status: Cell::default(),
            #[cfg(feature = "input")]
            hidden: Cell::default(),
            #[cfg(feature = "input")]
            drag: RefCell::default(),
            #[cfg(any(not(feature = "metal"), feature = "soft-present"))]
            bitmap: RefCell::default(),
            #[cfg(feature = "soft-present")]
            back: RefCell::default(),
        });
        CURRENT.replace(Rc::downgrade(&connection));
        let center = send!(get(c"NSNotificationCenter"),c"defaultCenter";Id);
        let restored = sel(RESTORED);
        for (name, source) in connection.restore_notifications() {
            send!(center,c"addObserver:selector:name:object:",Id=>connection.window.0,Sel=>restored,Id=>name,Id=>source);
        }
        let (min, max) = options_bounds(options);
        connection.store_bounds(min, max)?;
        connection.set_title(options.title)?;
        #[cfg(feature = "input")]
        connection.track()?;
        #[cfg(feature = "ime")]
        ime::attach(connection.view.0, &connection.state.client);
        let win = connection.window.0;
        send!(win, c"center");
        send!(win,c"makeKeyAndOrderFront:",Id=>NIL);
        flag(app, c"activateIgnoringOtherApps:", true);
        if options.fullscreen {
            connection.set_fullscreen(true)?;
        }
        if options.maximized {
            connection.set_maximized(true)?;
        }
        connection.refresh()?;
        body(&connection)
    }
    fn restore_notifications(&self) -> [(Id, Id); 2] {
        unsafe extern "C" {
            static NSApplicationDidUnhideNotification: Id;
            static NSWindowDidDeminiaturizeNotification: Id;
        }
        // SAFETY: AppKit owns both immutable notification names for the process lifetime.
        unsafe {
            [
                (NSApplicationDidUnhideNotification, self.app),
                (NSWindowDidDeminiaturizeNotification, self.window.0),
            ]
        }
    }

    fn refresh(&self) -> DrawResult {
        if self.state.close.get() {
            return Ok(());
        }
        let win = self.window.0;
        let minimized = yes(win, c"isMiniaturized") || yes(self.app, c"isHidden");
        if !minimized && !yes(win, c"isVisible") {
            self.state.close.set(true);
            return Ok(());
        }
        let mut state = WindowState::default();
        if minimized {
            state |= WindowState::SUSPENDED;
        }
        if yes(win, c"isKeyWindow") {
            state |= WindowState::ACTIVATED;
        }
        if yes(win, c"isZoomed") {
            state |= WindowState::MAXIMIZED;
        }
        #[cfg(feature = "input")]
        if matches!(*self.drag.borrow(), Some(input::Drag::Resize { .. })) {
            state |= WindowState::RESIZING;
        }
        if yes(self.view.0, c"inLiveResize") {
            state |= WindowState::RESIZING;
        }
        if self.fullscreen() {
            state |= WindowState::FULLSCREEN;
        }
        if self.status.replace(state) != state {
            self.state.dirty.set(true);
        }
        #[cfg(feature = "input")]
        self.sync_focus(state.is_activated());
        let bounds = rect(self.view.0, c"bounds").size;
        let scale = if self.native_timers {
            send!(win,c"backingScaleFactor";f64)
        } else {
            1.
        };
        if !scale.is_finite() || scale <= 0. {
            return Err(Error::InvalidWindow);
        }
        let logical = [bounds.width, bounds.height].map(|v| v.round() as i32);
        let pixels = [bounds.width, bounds.height].map(|v| (v * scale).round() as i32);
        if pixels.iter().all(|v| *v > 0)
            && (pixels != self.size()
                || logical != self.logical_size()
                || self.scale.get() != scale as f32)
        {
            #[cfg(feature = "input")]
            self.state
                .input
                .borrow_mut()
                .rescale_queued([scale as f32 / self.scale.get(); 2]);
            self.state.logical.set(logical);
            self.state.pixels.set(pixels);
            self.scale.set(scale as f32);
            self.state.dirty.set(true);
        }
        Ok(())
    }
    pub fn native_handle(&self) -> NativeHandle<'_> {
        NativeHandle::AppKit {
            window: self.window.0.0,
            view: self.view.0.0,
            _borrow: PhantomData,
        }
    }
    pub fn buffer_scale(&self) -> f32 {
        self.scale.get()
    }
    pub fn set_title(&self, title: &CStr) -> DrawResult {
        super::check_title(title)?;
        let _pool = Pool::new();
        send!(self.window.0,c"setTitle:",Id=>string(title));
        Ok(())
    }
    pub fn decorations(&self) -> Option<Decorations> {
        Some(if send!(self.window.0,c"styleMask";usize) & 1 == 0 {
            Decorations::ClientSide
        } else {
            Decorations::ServerSide
        })
    }
    pub fn set_decorations(&self, value: Decorations) -> DrawResult {
        let mask = send!(self.window.0,c"styleMask";usize);
        send!(self.window.0,c"setStyleMask:",usize=>(mask & !7)|style(value,false));
        Ok(())
    }
    fn store_bounds(&self, min: [i32; 2], max: [i32; 2]) -> DrawResult {
        check_bound_pair(min, max)?;
        send!(self.window.0,c"setContentMinSize:",Size=>dimensions(min));
        send!(self.window.0,c"setContentMaxSize:",Size=>dimensions(max.map(|n|if n==0{i32::MAX}else{n})));
        self.state.min_size.set(min);
        self.state.max_size.set(max);
        Ok(())
    }
    pub fn set_resizable(&self, resizable: bool) -> DrawResult {
        let mask = send!(self.window.0,c"styleMask";usize);
        send!(self.window.0,c"setStyleMask:",usize=>if resizable{mask|8}else{mask & !8});
        let size = if resizable {
            [0; 2]
        } else {
            self.logical_size()
        };
        self.store_bounds(size, size)
    }
    pub fn set_maximized(&self, value: bool) -> DrawResult {
        if yes(self.window.0, c"isZoomed") != value {
            send!(self.window.0,c"zoom:",Id=>NIL);
        }
        Ok(())
    }
    fn fullscreen(&self) -> bool {
        send!(self.window.0,c"styleMask";usize) & (1 << 14) != 0
    }
    pub fn set_fullscreen(&self, value: bool) -> DrawResult {
        if self.fullscreen() != value {
            send!(self.window.0,c"toggleFullScreen:",Id=>NIL);
        }
        Ok(())
    }
    pub fn minimize(&self) -> DrawResult {
        send!(self.window.0,c"miniaturize:",Id=>NIL);
        Ok(())
    }
    pub fn window_state(&self) -> WindowState {
        self.status.get()
    }
    pub fn capabilities(&self) -> Option<WindowCapabilities> {
        Some(
            WindowCapabilities::WINDOW_MENU
                | WindowCapabilities::MAXIMIZE
                | WindowCapabilities::MINIMIZE
                | WindowCapabilities::FULLSCREEN,
        )
    }
    pub fn configure_bounds(&self) -> [i32; 2] {
        [0, 0]
    }
    pub fn request_frame(&self) -> DrawResult {
        if self.state.close.get() {
            return Err(Error::Disconnected);
        }
        if self.next.get().is_none() {
            let now = Instant::now();
            self.next
                .set(Some(if self.driver.get() == FrameDriver::Timer {
                    self.refresh_deadline(now)
                } else {
                    now
                }));
        }
        Ok(())
    }
    fn refresh_deadline(&self, now: Instant) -> Instant {
        let screen = send!(self.window.0,c"screen";Id);
        let hz = if responds(screen, c"maximumFramesPerSecond") {
            send!(screen,c"maximumFramesPerSecond";isize)
        } else {
            0
        };
        now + Duration::from_secs_f64(1. / if hz > 0 { hz as f64 } else { 60. })
    }
    fn pump(&self, deadline: Option<Instant>) -> DrawResult<Event> {
        let mut budget = 256;
        loop {
            let _pool = Pool::new();
            let s = &self.state;
            self.refresh()?;
            if s.close.get() {
                #[cfg(feature = "wake")]
                s.wake.close();
                return Ok(Event::Close);
            }
            #[cfg(feature = "wake")]
            if s.wake.poll()? {
                s.dirty.set(true)
            }
            #[cfg(feature = "input")]
            let moving = self.sync_move();
            #[cfg(feature = "input")]
            s.sync_input_dirty();
            let suspended = self.status.get().is_suspended();
            let now = Instant::now();
            let frame = self.next.get().filter(|_| !suspended);
            let redraw = !suspended && frame.map_or_else(|| s.dirty.get(), |t| t <= now);
            let until = if redraw {
                Some(now)
            } else {
                deadline.into_iter().chain(frame).min()
            };
            #[cfg(feature = "input")]
            let until = if moving && !redraw {
                let check = now + Duration::from_millis(16);
                Some(until.map_or(check, |at| at.min(check)))
            } else {
                until
            };
            let left = until.and_then(|at| super::remaining(at, now));
            let date = match (until, left) {
                (None, _) => send!(get(c"NSDate"),c"distantFuture";Id),
                (_, Some(left)) if self.native_timers => {
                    let seconds = super::capped_wait(left).as_secs_f64();
                    send!(get(c"NSDate"),c"dateWithTimeIntervalSinceNow:",f64=>seconds;Id)
                }
                _ => NIL,
            };
            if budget > 0 {
                let event = send!(self.app,c"nextEventMatchingMask:untilDate:inMode:dequeue:",usize=>usize::MAX,Id=>date,Id=>self.mode.0,ObjBool=>YES;Id);
                if event != NIL {
                    budget -= 1;
                    self.dispatch(event);
                    continue;
                }
            }
            if !self.native_timers
                && let Some(left) = left
            {
                // Cocotron may wait indefinitely for a positive NSDate.
                // Bound a pending frame wait without polling idle windows.
                std::thread::sleep(left.min(Duration::from_millis(16)));
            }
            if redraw {
                s.dirty.set(false);
                self.next.set(None);
                return Ok(Event::Redraw {
                    size: self.size(),
                    space_pressed: s.space.replace(false),
                });
            }
            // Only report Idle from a snapshot taken at or after the deadline.
            // AppKit may run callbacks during the wait without returning an NSEvent.
            if deadline.is_some_and(|t| now >= t) {
                return Ok(Event::Idle);
            }
            budget = 256;
        }
    }
    #[cfg(feature = "metal")]
    fn defer_frame(&self) -> Submission {
        // With no drawable the layer cannot pace retries.
        self.next.set(Some(self.refresh_deadline(Instant::now())));
        Submission::Deferred
    }

    #[cfg(feature = "metal")]
    pub(super) fn submit_scene(
        &self,
        mut submit: impl FnMut() -> DrawResult<Submission>,
    ) -> DrawResult<bool> {
        while let Submission::Deferred = submit()? {
            let Event::Redraw { space_pressed, .. } = self.wait()? else {
                return Ok(false);
            };
            // Keep input and the redraw for the callback after the retry.
            self.state.space.set(space_pressed);
            self.state.dirty.set(true);
        }
        Ok(true)
    }

    pub fn wait(&self) -> DrawResult<Event> {
        self.pump(None)
    }
    pub fn wait_until(&self, deadline: Instant) -> DrawResult<Event> {
        self.pump(Some(deadline))
    }
    pub fn poll(&self) -> DrawResult<Event> {
        self.pump(Some(Instant::now()))
    }
    #[cfg(feature = "input")]
    fn sync_focus(&self, active: bool) {
        let mut input = self.state.input.borrow_mut();
        if active != input.keyboard_focused() {
            if active {
                let flags = send!(get(c"NSEvent"),c"modifierFlags";usize);
                input.seed_keyboard(super::apple_keys::held_positions(flags, input::session_key));
            } else {
                self.drag.borrow_mut().take();
                input.lose_keyboard();
                input.lose_pointer();
                input.queue_reset();
            }
        }
    }

    fn owner(window: Id) -> Option<Rc<Self>> {
        let mut owner = CURRENT.with_borrow(Weak::upgrade)?;
        while window != NIL && owner.window.0 != window {
            owner = owner.parent.upgrade()?;
        }
        Some(owner)
    }

    fn route(&self, window: Id, deliver: impl FnOnce(&Self) -> bool) -> bool {
        if window == self.window.0 {
            return deliver(self);
        }
        if window == NIL {
            return false;
        }
        Self::owner(window).is_some_and(|owner| {
            #[cfg(feature = "input")]
            owner.sync_focus(yes(window, c"isKeyWindow"));
            deliver(&owner)
        })
    }

    fn dispatch(&self, event: Id) {
        let window = send!(event,c"window";Id);
        if self.route(window, |owner| owner.handle_event(event)) {
            return;
        }
        send!(self.app,c"sendEvent:",Id=>event);
        send!(self.app, c"updateWindows");
    }

    fn handle_event(&self, event: Id) -> bool {
        let kind = send!(event,c"type";usize);
        if kind == 10 {
            self.state
                .key_down(send!(event,c"keyCode";u16), yes(event, c"isARepeat"));
        }
        #[cfg(feature = "input")]
        self.input(event, kind);
        #[cfg(feature = "ime")]
        if kind == 10
            && self.state.input.borrow().ime.is_some()
            && send!(event,c"modifierFlags";usize) & (1 << 20) == 0
        {
            let events = send!(get(c"NSArray"),c"arrayWithObject:",Id=>event;Id);
            send!(self.view.0,c"interpretKeyEvents:",Id=>events);
            return true;
        }
        false
    }
}

#[cfg(feature = "input")]
mod input;

#[cfg(any(not(feature = "metal"), feature = "soft-present"))]
struct Bitmap {
    rep: Owned,
    image: Owned,
    size: [u32; 2],
    len: usize,
}
#[cfg(any(not(feature = "metal"), feature = "soft-present"))]
impl Bitmap {
    fn new([w, h]: [u32; 2]) -> DrawResult<Self> {
        let len = super::present_len(w, h)?;
        let rep = bitmap_rep(w, h, false)?;
        let image = Owned::new(
            send!(alloc(c"NSImage"),c"initWithSize:",Size=>dimensions([w as i32,h as i32]);Id),
        )?;
        send!(image.0,c"setCacheMode:",usize=>3);
        send!(image.0,c"addRepresentation:",Id=>rep.0);
        let bitmap = Self {
            rep,
            image,
            size: [w, h],
            len,
        };
        let ptr = send!(bitmap.rep.0,c"bitmapData";*mut u8);
        if ptr.is_null() {
            return Err(Error::Presentation);
        }
        // SAFETY: Initialize the entire verified allocation before exposing
        // any Rust slice, even if AppKit returned uninitialized storage.
        unsafe { ptr.write_bytes(0, len) }
        Ok(bitmap)
    }
    fn bytes(&mut self) -> DrawResult<&mut [u8]> {
        let ptr = send!(self.rep.0,c"bitmapData";*mut u8);
        if ptr.is_null() {
            return Err(Error::Presentation);
        }
        // SAFETY: The retained, nonplanar representation owns height rows
        // of the checked stride. Only the main-thread paint borrow writes.
        Ok(unsafe { std::slice::from_raw_parts_mut(ptr, self.len) })
    }
}
#[cfg(any(not(feature = "metal"), feature = "soft-present"))]
impl Connection {
    fn paint(&self, size: [u32; 2], draw: impl FnOnce(&mut [u8]) -> DrawResult) -> DrawResult {
        if self.size().map(|v| v as u32) != size {
            return Err(Error::InvalidSize);
        }
        #[cfg(feature = "soft-present")]
        if matches!(*self.back.borrow(), Back::Lent(_)) {
            return Err(Error::Presentation);
        }
        let _pool = Pool::new();
        let mut storage = self
            .bitmap
            .try_borrow_mut()
            .map_err(|_| Error::Presentation)?;
        if storage.as_ref().is_none_or(|b| b.size != size) {
            *storage = Some(Bitmap::new(size)?);
        }
        let bitmap = storage.as_mut().unwrap();
        draw(bitmap.bytes()?)?;
        self.display(bitmap);
        Ok(())
    }
    fn display(&self, bitmap: &Bitmap) {
        send!(self.view.0,c"setImage:",Id=>bitmap.image.0);
        flag(self.view.0, c"setNeedsDisplay:", true);
        send!(self.view.0, c"displayIfNeeded");
    }
}
#[cfg(feature = "soft-present")]
#[derive(Default)]
enum Back {
    #[default]
    Empty,
    Available(Bitmap),
    Lent(Bitmap),
}

#[cfg(feature = "soft-present")]
impl Connection {
    pub fn present_frame<'a, D: super::DamageArg<'a>>(
        &self,
        pixels: &[u8],
        width: u32,
        height: u32,
        format: crate::PixelFormat,
        damage: D,
    ) -> DrawResult {
        if self.size().map(|n| n as u32) != [width, height] {
            return Ok(());
        }
        let _ = damage.rects();
        self.paint([width, height], |dst| {
            super::copy_present_pixels(dst, pixels, format, false);
            Ok(())
        })
    }
    pub fn cpu_begin(&self, w: u32, h: u32) -> DrawResult<Option<super::CpuBufferToken>> {
        self.cpu_begin_with_format(w, h, crate::PixelFormat::Rgba8Premultiplied)
    }
    pub fn cpu_begin_with_format(
        &self,
        w: u32,
        h: u32,
        format: crate::PixelFormat,
    ) -> DrawResult<Option<super::CpuBufferToken>> {
        if self.size().map(|v| v as u32) != [w, h]
            || format != crate::PixelFormat::Rgba8Premultiplied
        {
            return Ok(None);
        }
        let _pool = Pool::new();
        let mut back = self
            .back
            .try_borrow_mut()
            .map_err(|_| Error::Presentation)?;
        if matches!(*back, Back::Lent(_)) {
            return Err(Error::Presentation);
        }
        let mut bitmap = match std::mem::take(&mut *back) {
            Back::Available(bitmap) if bitmap.size == [w, h] => bitmap,
            _ => Bitmap::new([w, h])?,
        };
        let ptr = bitmap.bytes()?.as_mut_ptr();
        let len = bitmap.len;
        *back = Back::Lent(bitmap);
        Ok(Some(super::CpuBufferToken {
            ptr,
            len,
            width: w,
            height: h,
            index: 0,
            format: 0x3432_4241,
        }))
    }

    pub fn cpu_commit<'a, D: super::DamageArg<'a>>(
        &self,
        _token: &super::CpuBufferToken,
        _damage: D,
    ) -> DrawResult {
        let _pool = Pool::new();
        let Back::Lent(bitmap) = self.back.take() else {
            return Err(Error::Presentation);
        };
        if self.size().map(|v| v as u32) != bitmap.size {
            return Ok(());
        }
        self.display(&bitmap);
        if let Some(previous) = self.bitmap.replace(Some(bitmap)) {
            self.back.replace(Back::Available(previous));
        }
        Ok(())
    }
    pub fn cpu_abandon(&self) {
        if let Back::Lent(bitmap) = self.back.take() {
            self.back.replace(Back::Available(bitmap));
        }
    }
}

const RESTORED: &CStr = c"riscoWindowRestored:";

// Restore notifications can run inside nextEventMatchingMask: while the
// suspended window has no frame deadline. Wake the pump to refresh its state.
extern "C" fn restored(_: Id, _: Sel, _: Id) {
    let app = send!(get(c"NSApplication"),c"sharedApplication";Id);
    post_wake(app);
}

fn post_wake(app: Id) -> bool {
    let event = send!(get(c"NSEvent"),c"otherEventWithType:location:modifierFlags:timestamp:windowNumber:context:subtype:data1:data2:",usize=>15,Point=>Point::default(),usize=>0,f64=>0.,isize=>0,Id=>NIL,i16=>0,isize=>0,isize=>0;Id);
    if event == NIL {
        return false;
    }
    send!(app,c"postEvent:atStart:",Id=>event,ObjBool=>NO);
    true
}

#[cfg(feature = "wake")]
pub(super) struct Signal(usize);
#[cfg(feature = "wake")]
impl Signal {
    pub fn new() -> DrawResult<Self> {
        let app = send!(get(c"NSApplication"),c"sharedApplication";Id);
        if app == NIL {
            return Err(Error::Wake);
        }
        Ok(Self(app.0 as usize))
    }
    pub fn set(&self) -> DrawResult {
        let _pool = Pool::new();
        if !post_wake(Id(self.0 as *mut _)) {
            return Err(Error::Wake);
        }
        Ok(())
    }
    pub fn reset(&self) -> DrawResult {
        Ok(())
    }
}

#[cfg(any(
    not(feature = "metal"),
    feature = "soft-present",
    feature = "clipboard-image"
))]
fn bitmap_rep(w: u32, h: u32, straight: bool) -> DrawResult<Owned> {
    let rep = Owned::new(
        send!(alloc(c"NSBitmapImageRep"),c"initWithBitmapDataPlanes:pixelsWide:pixelsHigh:bitsPerSample:samplesPerPixel:hasAlpha:isPlanar:colorSpaceName:bitmapFormat:bytesPerRow:bitsPerPixel:",
            *mut *mut u8=>std::ptr::null_mut(),isize=>w as isize,isize=>h as isize,isize=>8,isize=>4,ObjBool=>YES,ObjBool=>NO,Id=>string(c"NSDeviceRGBColorSpace"),usize=>if straight{2}else{0},isize=>w as isize*4,isize=>32;Id),
    )?;
    if send!(rep.0,c"bytesPerRow";isize) != w as isize * 4 {
        return Err(Error::Presentation);
    }
    Ok(rep)
}

#[cfg(feature = "input")]
#[test]
fn key_repeats_reach_the_queue_without_repeating_window_actions() {
    use crate::Key;
    let state = State::default();
    state.input.borrow_mut().set_keyboard_focused(true);
    #[cfg(feature = "ime")]
    {
        state.input.borrow_mut().ime = Some([0, 0, 1, 16]);
    }
    state.key_down(51, false);
    state.key_down(51, true);
    state.input.borrow_mut().release_key(Key::BACKSPACE.0);
    state.key_down(53, true);
    state.key_down(49, true);
    assert!(!state.close.get() && !state.space.get());
    let mut events = [InputEvent::Reset; 6];
    let n = state.input.borrow_mut().drain_into(&mut events);
    let pressed = |key| InputEvent::Key { key, pressed: true };
    assert_eq!(
        events[..n],
        [
            pressed(Key::BACKSPACE),
            pressed(Key::BACKSPACE),
            InputEvent::Key {
                key: Key::BACKSPACE,
                pressed: false
            },
            pressed(Key::ESCAPE),
            pressed(Key::SPACE),
        ]
    );
}
