use super::Event;
#[cfg(feature = "input")]
use super::input::{
    HeldCodes, INPUT_QUEUE_CAPACITY, InputEvent, InputQueue, Key, PointerAxis, PointerButton,
};
use crate::{DrawResult, Error};
#[cfg(feature = "input")]
use std::cell::RefCell;
use std::{
    cell::Cell,
    ffi::{CStr, c_char, c_long, c_void},
    os::fd::{FromRawFd, OwnedFd},
    ptr::{null, null_mut},
};

pub(super) type Ptr = *mut c_void;
type Dispatch =
    unsafe extern "C" fn(*const c_void, Ptr, u32, *const Message, *const Argument) -> i32;

#[repr(C)]
#[allow(dead_code)]
struct WlArray {
    size: usize,
    alloc: usize,
    data: *const c_void,
}

#[repr(C)]
union Argument {
    int: i32,
    uint: u32,
    fixed: i32,
    string: *const c_char,
    object: Ptr,
    array: *mut WlArray,
}

#[repr(C)]
struct Message {
    name: *const c_char,
    signature: *const c_char,
    types: *const *const Interface,
}
#[repr(C)]
struct Interface {
    name: *const c_char,
    version: i32,
    methods_len: i32,
    methods: *const Message,
    events_len: i32,
    events: *const Message,
}

// SAFETY: Protocol descriptors only reference immutable static data.
unsafe impl Sync for Interface {}
unsafe impl Sync for Message {}

#[repr(C)]
struct Timespec {
    sec: c_long,
    nsec: c_long,
}

// Layouts follow wayland-util.h and wayland-client-core.h on the 64-bit
// Linux target this backend builds for.
#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(size_of::<WlArray>() == 24);
    assert!(std::mem::offset_of!(WlArray, size) == 0);
    assert!(std::mem::offset_of!(WlArray, alloc) == 8);
    assert!(std::mem::offset_of!(WlArray, data) == 16);
    assert!(size_of::<Argument>() == 8 && align_of::<Argument>() == 8);
    assert!(size_of::<Message>() == 24);
    assert!(std::mem::offset_of!(Message, name) == 0);
    assert!(std::mem::offset_of!(Message, signature) == 8);
    assert!(std::mem::offset_of!(Message, types) == 16);
    assert!(size_of::<Interface>() == 40);
    assert!(std::mem::offset_of!(Interface, name) == 0);
    assert!(std::mem::offset_of!(Interface, version) == 8);
    assert!(std::mem::offset_of!(Interface, methods_len) == 12);
    assert!(std::mem::offset_of!(Interface, methods) == 16);
    assert!(std::mem::offset_of!(Interface, events_len) == 24);
    assert!(std::mem::offset_of!(Interface, events) == 32);
    assert!(size_of::<Timespec>() == 16 && align_of::<Timespec>() == 8);
    assert!(std::mem::offset_of!(Timespec, sec) == 0);
    assert!(std::mem::offset_of!(Timespec, nsec) == 8);
};

#[link(name = "wayland-client")]
unsafe extern "C" {
    static wl_registry_interface: Interface;
    static wl_compositor_interface: Interface;
    static wl_surface_interface: Interface;
    static wl_callback_interface: Interface;
    static wl_seat_interface: Interface;
    #[cfg(feature = "input")]
    static wl_pointer_interface: Interface;
    static wl_keyboard_interface: Interface;
    fn wl_display_connect(name: *const c_char) -> Ptr;
    fn wl_display_disconnect(display: Ptr);
    fn wl_display_roundtrip(display: Ptr) -> i32;
    fn wl_display_dispatch(display: Ptr) -> i32;
    fn wl_proxy_destroy(proxy: Ptr);
    fn wl_proxy_add_dispatcher(proxy: Ptr, cb: Dispatch, state: *const c_void, data: Ptr) -> i32;
    fn wl_proxy_marshal_flags(
        proxy: Ptr,
        op: u32,
        interface: *const Interface,
        version: u32,
        flags: u32,
        ...
    ) -> Ptr;
}

// The client binds v1. Unused slots keep the wire opcodes of the requests we send.
const fn msg(name: &'static CStr, signature: &'static CStr) -> Message {
    Message {
        name: name.as_ptr(),
        signature: signature.as_ptr(),
        types: [null(); 4].as_ptr(),
    }
}
const fn interface(
    name: &'static CStr,
    methods: &'static [Message],
    events: &'static [Message],
) -> Interface {
    Interface {
        name: name.as_ptr(),
        version: 1,
        methods_len: methods.len() as i32,
        methods: methods.as_ptr(),
        events_len: events.len() as i32,
        events: events.as_ptr(),
    }
}
const DESTROY: Message = msg(c"destroy", c"");
static SURFACE_TYPES: [&Interface; 2] = [&XDG, unsafe { &wl_surface_interface }];
static WM_METHODS: [Message; 4] = [
    DESTROY,
    msg(c"create_positioner", c"n"),
    Message {
        types: SURFACE_TYPES.as_ptr().cast(),
        ..msg(c"get_xdg_surface", c"no")
    },
    msg(c"pong", c"u"),
];
static WM: Interface = interface(c"xdg_wm_base", &WM_METHODS, &[msg(c"ping", c"u")]);
static XDG: Interface = interface(
    c"xdg_surface",
    &[
        DESTROY,
        Message {
            types: [&TOP as *const _].as_ptr(),
            ..msg(c"get_toplevel", c"n")
        },
        msg(c"get_popup", c"n?oo"),
        msg(c"set_window_geometry", c"iiii"),
        msg(c"ack_configure", c"u"),
    ],
    &[msg(c"configure", c"u")],
);
static TOP: Interface = interface(
    c"xdg_toplevel",
    &[
        DESTROY,
        msg(c"set_parent", c"?o"),
        msg(c"set_title", c"s"),
        msg(c"set_app_id", c"s"),
    ],
    &[msg(c"configure", c"iia"), msg(c"close", c"")],
);

#[derive(Default)]
struct State {
    registry: Cell<Ptr>,
    wm: Cell<Ptr>,
    compositor: Cell<Ptr>,
    seat: Cell<Ptr>,
    #[cfg(feature = "input")]
    pointer: Cell<Ptr>,
    keyboard: Cell<Ptr>,
    xdg: Cell<Ptr>,
    top: Cell<Ptr>,
    callback: Cell<Ptr>,
    #[cfg(feature = "input")]
    surface: Cell<Ptr>,
    #[cfg(feature = "input")]
    seat_name: Cell<u32>,
    pending_size: Cell<[i32; 2]>,
    size: Cell<[i32; 2]>,
    ready: Cell<bool>,
    close: Cell<bool>,
    space: Cell<bool>,
    dirty: Cell<bool>,
    #[cfg(feature = "input")]
    pointer_focused: Cell<bool>,
    #[cfg(feature = "input")]
    keyboard_focused: Cell<bool>,
    failed: Cell<bool>,
    #[cfg(feature = "input")]
    input: RefCell<InputQueue>,
    #[cfg(feature = "input")]
    held_keys: RefCell<HeldCodes>,
    #[cfg(feature = "input")]
    held_buttons: RefCell<HeldCodes>,
}

#[cfg(feature = "input")]
fn fixed(value: i32) -> f32 {
    value as f32 / 256.
}

impl State {
    unsafe fn watch(&self, slot: &Cell<Ptr>, proxy: Ptr) {
        slot.set(proxy);
        if proxy.is_null()
            || unsafe {
                wl_proxy_add_dispatcher(proxy, event, std::ptr::from_ref(self).cast(), null_mut())
            } != 0
        {
            self.failed.set(true);
        }
    }
}

#[cfg(feature = "input")]
impl State {
    fn queue(&self, event: InputEvent) {
        if self.input.borrow_mut().push(event) {
            self.dirty.set(true);
        }
    }

    fn queue_reset(&self) {
        self.held_keys.borrow_mut().clear();
        self.held_buttons.borrow_mut().clear();
        self.queue(InputEvent::Reset);
    }

    fn release_buttons(&self) {
        let mut codes = [0; INPUT_QUEUE_CAPACITY / 2];
        let count = self.held_buttons.borrow_mut().take_all(&mut codes);
        for &code in &codes[..count] {
            self.queue(InputEvent::PointerButton {
                button: PointerButton(code),
                pressed: false,
            });
        }
    }

    fn release_keys(&self) {
        let mut codes = [0; INPUT_QUEUE_CAPACITY / 2];
        let count = self.held_keys.borrow_mut().take_all(&mut codes);
        for &code in &codes[..count] {
            self.queue(InputEvent::Key {
                key: Key(code),
                pressed: false,
            });
        }
    }

    // Synthesized releases come before the leave event that caused them, so
    // a caller never sees a button or key still held after focus is gone.
    fn lose_pointer(&self) {
        self.release_buttons();
        if self.pointer_focused.replace(false) {
            self.queue(InputEvent::PointerLeave);
        }
    }

    fn lose_keyboard(&self) {
        self.release_keys();
        if self.keyboard_focused.replace(false) {
            self.queue(InputEvent::KeyboardLeave);
        }
    }

    // Returns false only when a new code cannot join a full held set. The
    // caller then queues Reset and clears the set, so no press stays
    // tracked by the consumer without a matching release path.
    fn press_key(&self, code: u32) -> bool {
        let mut held = self.held_keys.borrow_mut();
        held.contains(code) || held.press(code)
    }

    fn press_button(&self, code: u32) -> bool {
        let mut held = self.held_buttons.borrow_mut();
        held.contains(code) || held.press(code)
    }
}

// SAFETY contract shared by the helpers below: they run only on the
// dispatching thread, with proxies owned by this connection and a State
// that outlives them. Argument pointers and layouts are the v1 layouts
// libwayland passes to the dispatcher, checked against the installed
// wayland-client-protocol.h.

/// Binds pointer and keyboard objects for the reported seat capabilities.
/// The keyboard binding and the Space and Escape key actions are common to
/// both builds. Pointer binding and the focus loss handling for a removed
/// capability exist only with the `input` feature.
///
/// # Safety
/// `object` must be this connection's `wl_seat` proxy, and the caller must
/// be dispatching on the thread that owns the connection.
unsafe fn seat_capabilities(s: &State, object: Ptr, capabilities: u32) {
    unsafe {
        #[cfg(feature = "input")]
        {
            if capabilities & 1 != 0 {
                if s.pointer.get().is_null() {
                    let pointer = wl_proxy_marshal_flags(
                        object,
                        0,
                        &wl_pointer_interface,
                        1,
                        0,
                        null_mut::<c_void>(),
                    );
                    s.watch(&s.pointer, pointer);
                }
            } else if !s.pointer.get().is_null() {
                s.lose_pointer();
                wl_proxy_destroy(s.pointer.replace(null_mut()));
            }
        }
        if capabilities & 2 != 0 && s.keyboard.get().is_null() {
            let keyboard = wl_proxy_marshal_flags(
                object,
                1,
                &wl_keyboard_interface,
                1,
                0,
                null_mut::<c_void>(),
            );
            s.watch(&s.keyboard, keyboard);
        }
        #[cfg(feature = "input")]
        if capabilities & 2 == 0 && !s.keyboard.get().is_null() {
            s.lose_keyboard();
            wl_proxy_destroy(s.keyboard.replace(null_mut()));
        }
    }
}

#[cfg(feature = "input")]
/// Queue one pointer event.
///
/// # Safety
/// `args` must point to the v1 argument array libwayland built for a
/// `wl_pointer` event with opcode `op`, and `s` must be the owning state.
unsafe fn pointer_event(s: &State, op: u32, args: *const Argument) {
    unsafe {
        match op {
            0 if (*args.add(1)).object == s.surface.get() => {
                s.pointer_focused.set(true);
                s.queue(InputEvent::PointerEnter {
                    position: [fixed((*args.add(2)).fixed), fixed((*args.add(3)).fixed)],
                });
            }
            1 if (*args.add(1)).object == s.surface.get() => s.lose_pointer(),
            2 if s.pointer_focused.get() => {
                s.queue(InputEvent::PointerMotion {
                    position: [fixed((*args.add(1)).fixed), fixed((*args.add(2)).fixed)],
                });
            }
            3 if s.pointer_focused.get() => {
                let button = (*args.add(2)).uint;
                match (*args.add(3)).uint {
                    1 => {
                        if s.press_button(button) {
                            s.queue(InputEvent::PointerButton {
                                button: PointerButton(button),
                                pressed: true,
                            });
                        } else {
                            s.queue_reset();
                        }
                    }
                    0 => {
                        s.held_buttons.borrow_mut().release(button);
                        s.queue(InputEvent::PointerButton {
                            button: PointerButton(button),
                            pressed: false,
                        });
                    }
                    _ => {}
                }
            }
            4 if s.pointer_focused.get() => {
                s.queue(InputEvent::PointerAxis {
                    axis: PointerAxis((*args.add(1)).uint),
                    value: fixed((*args.add(2)).fixed),
                });
            }
            _ => {}
        }
    }
}

/// Handles one `wl_keyboard` event. Keymap file descriptors are closed in
/// both builds. Escape closes and Space sets the legacy flag in both
/// builds. Focus tracking, enter seeding and queued key events exist only
/// with the `input` feature.
///
/// # Safety
/// `args` must point to the v1 argument array libwayland built for a
/// `wl_keyboard` event with opcode `op`, and `s` must be the owning state.
unsafe fn keyboard_event(s: &State, op: u32, args: *const Argument) {
    unsafe {
        match op {
            0 if (*args.add(1)).int >= 0 => {
                drop(OwnedFd::from_raw_fd((*args.add(1)).int));
            }
            #[cfg(feature = "input")]
            1 if (*args.add(1)).object == s.surface.get() => {
                // Seed held keys from the array of keys down at focus time.
                // libwayland owns the array only for this call. More held
                // keys than the held set stores queues a counted Reset
                // instead of silently truncating the set.
                let keys = (*args.add(2)).array;
                let total = if keys.is_null() {
                    0
                } else {
                    (*keys).size / size_of::<u32>()
                };
                if total > INPUT_QUEUE_CAPACITY / 2 {
                    s.queue_reset();
                } else {
                    let data = if keys.is_null() {
                        null()
                    } else {
                        (*keys).data.cast::<u32>()
                    };
                    let held: &[u32] = if total == 0 || data.is_null() {
                        &[]
                    } else {
                        // SAFETY: size and data describe total u32 values
                        // allocated by libwayland for this event, and total
                        // is at most the held set capacity here.
                        std::slice::from_raw_parts(data, total)
                    };
                    // Focus reports a snapshot. Replaying presses would trigger
                    // actions such as Delete when switching windows.
                    let mut current = HeldCodes::default();
                    current.seed(held);
                    let previous = s.held_keys.replace(current);
                    for &code in previous.codes() {
                        if !current.contains(code) {
                            s.queue(InputEvent::Key {
                                key: Key(code),
                                pressed: false,
                            });
                        }
                    }
                    for &code in current.codes() {
                        if !previous.contains(code) {
                            s.queue(InputEvent::HeldKey { key: Key(code) });
                        }
                    }
                }
                s.keyboard_focused.set(true);
                s.queue(InputEvent::KeyboardEnter);
            }
            #[cfg(feature = "input")]
            2 if (*args.add(1)).object == s.surface.get() => s.lose_keyboard(),
            3 => {
                #[cfg(feature = "input")]
                if !s.keyboard_focused.get() {
                    return;
                }
                let code = (*args.add(2)).uint;
                let action = (*args.add(3)).uint;
                if action == 1 {
                    match code {
                        1 => s.close.set(true),
                        57 => s.space.set(true),
                        _ => {}
                    }
                }
                #[cfg(feature = "input")]
                match action {
                    1 | 2 => {
                        if s.press_key(code) {
                            s.queue(InputEvent::Key {
                                key: Key(code),
                                pressed: true,
                            });
                        } else {
                            s.queue_reset();
                        }
                    }
                    0 => {
                        s.held_keys.borrow_mut().release(code);
                        s.queue(InputEvent::Key {
                            key: Key(code),
                            pressed: false,
                        });
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

// SAFETY: Every dispatcher belongs to this connection on the calling thread.
// The shared State outlives the proxies. Opcodes and argument layouts are v1.
unsafe extern "C" fn event(
    data: *const c_void,
    object: Ptr,
    op: u32,
    _: *const Message,
    args: *const Argument,
) -> i32 {
    unsafe {
        let s = &*data.cast::<State>();
        #[cfg(feature = "input")]
        if object == s.pointer.get() {
            pointer_event(s, op, args);
            return 0;
        }
        if object == s.callback.get() {
            s.callback.set(null_mut());
            s.dirty.set(true);
            wl_proxy_destroy(object);
        } else if object == s.registry.get() {
            if op == 1 {
                // global_remove. Losing the seat global ends pointer and
                // keyboard focus here, before any later event can arrive.
                #[cfg(feature = "input")]
                if s.seat_name.get() != 0 && (*args).uint == s.seat_name.get() {
                    s.seat_name.set(0);
                    s.lose_pointer();
                    s.lose_keyboard();
                    for slot in [&s.keyboard, &s.pointer, &s.seat] {
                        let proxy = slot.replace(null_mut());
                        if !proxy.is_null() {
                            wl_proxy_destroy(proxy);
                        }
                    }
                }
            } else if op == 0 {
                let name = CStr::from_ptr((*args.add(1)).string);
                #[cfg(feature = "input")]
                let is_seat = name.to_bytes() == b"wl_seat";
                let (slot, api) = match name.to_bytes() {
                    b"wl_compositor" => (&s.compositor, &wl_compositor_interface),
                    b"xdg_wm_base" => (&s.wm, &WM),
                    b"wl_seat" => (&s.seat, &wl_seat_interface),
                    _ => return 0,
                };
                if slot.get().is_null() {
                    // Identity comes from the global name just matched, not
                    // from comparing Cell contents, which would read every
                    // empty slot as the seat when its proxy is still null.
                    #[cfg(feature = "input")]
                    if is_seat {
                        s.seat_name.set((*args).uint);
                    }
                    let proxy = wl_proxy_marshal_flags(
                        object,
                        0,
                        api,
                        1,
                        0,
                        (*args).uint,
                        api.name,
                        1u32,
                        null_mut::<c_void>(),
                    );
                    s.watch(slot, proxy);
                }
            }
        } else if object == s.wm.get() && op == 0 {
            wl_proxy_marshal_flags(object, 3, null(), 1, 0, (*args).uint);
        } else if object == s.seat.get() && op == 0 {
            seat_capabilities(s, object, (*args).uint);
        } else if object == s.keyboard.get() {
            keyboard_event(s, op, args);
        } else if object == s.top.get() {
            if op == 0 {
                s.pending_size.set([(*args).int, (*args.add(1)).int]);
            } else if op == 1 {
                s.close.set(true);
            }
        } else if object == s.xdg.get() && op == 0 {
            wl_proxy_marshal_flags(object, 4, null(), 1, 0, (*args).uint);
            let mut size = s.size.get();
            for (dim, value) in size.iter_mut().zip(s.pending_size.get()) {
                if value > 0 {
                    *dim = value;
                }
            }
            s.size.set(size);
            s.ready.set(true);
            s.dirty.set(true);
        }
    }
    0
}

pub(super) struct Connection {
    pub display: Ptr,
    pub surface: Ptr,
    state: State,
}

impl Connection {
    pub fn with_window<T>(
        title: &CStr,
        [w, h]: [u16; 2],
        use_window: impl FnOnce(&Self) -> DrawResult<T>,
    ) -> DrawResult<T> {
        if w == 0 || h == 0 || title.to_bytes().len() > 1024 || title.to_str().is_err() {
            return Err(Error::InvalidWindow);
        }
        unsafe {
            let display = wl_display_connect(null());
            if display.is_null() {
                return Err(Error::WaylandUnavailable);
            }
            let mut this = Self {
                display,
                surface: null_mut(),
                state: State::default(),
            };
            // The dispatcher stores this address. Keep the owner here until all
            // proxies have been destroyed and expose only a scoped borrow.
            let s = &this.state;
            s.size.set([w.into(), h.into()]);
            let registry = wl_proxy_marshal_flags(
                display,
                1,
                &wl_registry_interface,
                1,
                0,
                null_mut::<c_void>(),
            );
            s.watch(&s.registry, registry);
            if wl_display_roundtrip(display) < 0
                || s.failed.get()
                || s.compositor.get().is_null()
                || s.wm.get().is_null()
            {
                return Err(Error::MissingProtocol);
            }
            this.surface = wl_proxy_marshal_flags(
                s.compositor.get(),
                0,
                &wl_surface_interface,
                1,
                0,
                null_mut::<c_void>(),
            );
            if this.surface.is_null() {
                return Err(Error::SurfaceCreation);
            }
            #[cfg(feature = "input")]
            s.surface.set(this.surface);
            let xdg = wl_proxy_marshal_flags(
                s.wm.get(),
                2,
                &XDG,
                1,
                0,
                null_mut::<c_void>(),
                this.surface,
            );
            s.watch(&s.xdg, xdg);
            if s.failed.get() {
                return Err(Error::SurfaceCreation);
            }
            let top = wl_proxy_marshal_flags(xdg, 1, &TOP, 1, 0, null_mut::<c_void>());
            s.watch(&s.top, top);
            if s.failed.get() {
                return Err(Error::SurfaceCreation);
            }
            wl_proxy_marshal_flags(top, 2, null(), 1, 0, title.as_ptr());
            wl_proxy_marshal_flags(top, 3, null(), 1, 0, c"risco".as_ptr());
            wl_proxy_marshal_flags(this.surface, 6, null(), 1, 0);
            while !s.ready.get() && !s.close.get() {
                this.dispatch()?;
            }
            use_window(&this)
        }
    }

    fn dispatch(&self) -> DrawResult {
        if unsafe { wl_display_dispatch(self.display) } < 0 || self.state.failed.get() {
            return Err(Error::Disconnected);
        }
        Ok(())
    }

    pub fn size(&self) -> [i32; 2] {
        self.state.size.get()
    }

    #[cfg(test)]
    pub(super) fn resize_for_test(&self, size: [i32; 2]) {
        self.state.size.set(size);
    }

    fn pending(&self) -> Event {
        let s = &self.state;
        if s.close.get() {
            return Event::Close;
        }
        // An outstanding frame callback keeps the throttle in both builds.
        // Queued input sets dirty like a configure, so it waits for that
        // callback instead of forcing a redraw.
        if !s.callback.get().is_null() || !(s.space.get() || s.dirty.get()) {
            return Event::Idle;
        }
        s.dirty.set(false);
        Event::Redraw {
            size: self.size(),
            space_pressed: s.space.replace(false),
        }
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

    pub fn wait(&self) -> DrawResult<Event> {
        loop {
            match self.pending() {
                Event::Idle => self.dispatch()?,
                event => return Ok(event),
            }
        }
    }

    pub fn poll(&self) -> DrawResult<Event> {
        #[link(name = "wayland-client")]
        unsafe extern "C" {
            fn wl_display_dispatch_timeout(display: Ptr, timeout: *const Timespec) -> i32;
        }
        if unsafe { wl_display_dispatch_timeout(self.display, &Timespec { sec: 0, nsec: 0 }) } < 0
            || self.state.failed.get()
        {
            return Err(Error::Disconnected);
        }
        Ok(self.pending())
    }

    pub fn request_frame(&self) -> DrawResult {
        if !self.state.callback.get().is_null() {
            return Ok(());
        }
        unsafe {
            let callback = wl_proxy_marshal_flags(
                self.surface,
                3,
                &wl_callback_interface,
                1,
                0,
                null_mut::<c_void>(),
            );
            self.state.watch(&self.state.callback, callback);
        }
        if self.state.failed.get() {
            return Err(Error::FrameCallback);
        }
        Ok(())
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        let s = &self.state;
        unsafe {
            for proxy in [
                s.callback.get(),
                s.top.get(),
                s.xdg.get(),
                self.surface,
                s.keyboard.get(),
                #[cfg(feature = "input")]
                s.pointer.get(),
                s.seat.get(),
                s.wm.get(),
                s.compositor.get(),
                s.registry.get(),
            ] {
                if !proxy.is_null() {
                    wl_proxy_destroy(proxy);
                }
            }
            wl_display_disconnect(self.display);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake(s: &State, offset: usize) -> Ptr {
        std::ptr::from_ref(s)
            .cast_mut()
            .cast::<u8>()
            .wrapping_add(offset)
            .cast()
    }

    // SAFETY: Callers pass argument layouts matching the v1 wire events
    // named at each call site, and the proxies are never destroyed here.
    unsafe fn send(s: &State, object: Ptr, op: u32, args: &[Argument]) {
        unsafe {
            event(
                std::ptr::from_ref(s).cast(),
                object,
                op,
                null(),
                args.as_ptr(),
            );
        }
    }

    #[cfg(feature = "input")]
    fn queued(s: &State) -> Vec<InputEvent> {
        let mut out = [InputEvent::PointerLeave; 64];
        let count = s.input.borrow_mut().drain_into(&mut out);
        out[..count].to_vec()
    }

    #[cfg(feature = "input")]
    fn fixed_of(whole: f32) -> i32 {
        (whole * 256.) as i32
    }

    #[test]
    fn keyboard_actions_only_fire_on_press() {
        let s = State::default();
        let keyboard = fake(&s, 8);
        s.keyboard.set(keyboard);
        #[cfg(feature = "input")]
        s.keyboard_focused.set(true);
        let key = |code, state| {
            let args = [
                Argument { uint: 0 },
                Argument { uint: 0 },
                Argument { uint: code },
                Argument { uint: state },
            ];
            // SAFETY: This mirrors the four uint arguments of wl_keyboard.key.
            unsafe { send(&s, keyboard, 3, &args) };
        };
        key(57, 0);
        assert!(!s.space.get());
        #[cfg(feature = "input")]
        assert_eq!(
            queued(&s),
            [InputEvent::Key {
                key: Key::SPACE,
                pressed: false
            }]
        );
        key(57, 1);
        assert!(s.space.get());
        assert!(!s.close.get());
        key(57, 2);
        assert!(s.space.get());
        key(1, 1);
        assert!(s.close.get());
        #[cfg(feature = "input")]
        assert_eq!(
            queued(&s),
            [
                InputEvent::Key {
                    key: Key::SPACE,
                    pressed: true
                },
                InputEvent::Key {
                    key: Key::SPACE,
                    pressed: true
                },
                InputEvent::Key {
                    key: Key::ESCAPE,
                    pressed: true
                },
            ]
        );
        key(57, 0);
        key(1, 0);
        #[cfg(feature = "input")]
        assert_eq!(
            queued(&s),
            [
                InputEvent::Key {
                    key: Key::SPACE,
                    pressed: false
                },
                InputEvent::Key {
                    key: Key::ESCAPE,
                    pressed: false
                },
            ]
        );
    }

    #[cfg(feature = "input")]
    #[test]
    fn keys_without_keyboard_focus_are_dropped() {
        let s = State::default();
        let keyboard = fake(&s, 8);
        s.keyboard.set(keyboard);
        let args = [
            Argument { uint: 0 },
            Argument { uint: 0 },
            Argument { uint: 57 },
            Argument { uint: 1 },
        ];
        // SAFETY: This mirrors wl_keyboard.key.
        unsafe { send(&s, keyboard, 3, &args) };
        assert!(!s.space.get());
        assert!(queued(&s).is_empty());
    }

    #[cfg(feature = "input")]
    #[test]
    fn keyboard_enter_seeds_held_keys_and_leave_releases_them_first() {
        let s = State::default();
        let keyboard = fake(&s, 8);
        let surface = fake(&s, 16);
        s.keyboard.set(keyboard);
        s.surface.set(surface);
        let codes = [57_u32, 30];
        let mut array = WlArray {
            size: codes.len() * 4,
            alloc: codes.len() * 4,
            data: codes.as_ptr().cast(),
        };
        let enter = [
            Argument { uint: 0 },
            Argument { object: surface },
            Argument {
                array: std::ptr::from_mut(&mut array),
            },
        ];
        // SAFETY: This mirrors wl_keyboard.enter with a two-key array.
        unsafe { send(&s, keyboard, 1, &enter) };
        assert!(s.keyboard_focused.get());
        assert!(s.held_keys.borrow().contains(57));
        assert!(s.held_keys.borrow().contains(30));
        let other = [
            Argument { uint: 0 },
            Argument {
                object: fake(&s, 24),
            },
            Argument {
                array: std::ptr::from_mut(&mut array),
            },
        ];
        // SAFETY: This mirrors an enter for a different surface.
        unsafe { send(&s, keyboard, 1, &other) };
        assert_eq!(
            queued(&s),
            [
                InputEvent::HeldKey { key: Key::SPACE },
                InputEvent::HeldKey { key: Key::A },
                InputEvent::KeyboardEnter,
            ]
        );
        let leave = [Argument { uint: 0 }, Argument { object: surface }];
        // SAFETY: This mirrors wl_keyboard.leave.
        unsafe { send(&s, keyboard, 2, &leave) };
        assert!(!s.keyboard_focused.get());
        assert_eq!(
            queued(&s),
            [
                InputEvent::Key {
                    key: Key::SPACE,
                    pressed: false
                },
                InputEvent::Key {
                    key: Key::A,
                    pressed: false
                },
                InputEvent::KeyboardLeave,
            ]
        );
    }

    #[cfg(feature = "input")]
    #[test]
    fn keyboard_reenter_resyncs_the_consumer_visible_held_set() {
        let s = State::default();
        let keyboard = fake(&s, 8);
        let surface = fake(&s, 16);
        s.keyboard.set(keyboard);
        s.surface.set(surface);
        s.held_keys.borrow_mut().seed(&[42, 30]);
        let codes = [30_u32, 57];
        let mut array = WlArray {
            size: codes.len() * 4,
            alloc: codes.len() * 4,
            data: codes.as_ptr().cast(),
        };
        let enter = [
            Argument { uint: 0 },
            Argument { object: surface },
            Argument {
                array: std::ptr::from_mut(&mut array),
            },
        ];
        // SAFETY: This mirrors a second wl_keyboard.enter whose array
        // drops shift, keeps A and adds space.
        unsafe { send(&s, keyboard, 1, &enter) };
        assert_eq!(
            queued(&s),
            [
                InputEvent::Key {
                    key: Key::LEFT_SHIFT,
                    pressed: false
                },
                InputEvent::HeldKey { key: Key::SPACE },
                InputEvent::KeyboardEnter,
            ]
        );
        assert!(!s.held_keys.borrow().contains(42));
        assert!(s.held_keys.borrow().contains(30));
        assert!(s.held_keys.borrow().contains(57));
    }

    #[cfg(feature = "input")]
    #[test]
    fn pointer_sequence_coalesces_motion_and_leave_releases_buttons_first() {
        let s = State::default();
        let pointer = fake(&s, 8);
        let surface = fake(&s, 16);
        s.pointer.set(pointer);
        s.surface.set(surface);
        let enter = [
            Argument { uint: 0 },
            Argument { object: surface },
            Argument {
                fixed: fixed_of(10.5),
            },
            Argument {
                fixed: fixed_of(20.25),
            },
        ];
        // SAFETY: This mirrors wl_pointer.enter.
        unsafe { send(&s, pointer, 0, &enter) };
        for x in [11., 12.] {
            let motion = [
                Argument { uint: 0 },
                Argument { fixed: fixed_of(x) },
                Argument {
                    fixed: fixed_of(21.),
                },
            ];
            // SAFETY: This mirrors wl_pointer.motion.
            unsafe { send(&s, pointer, 2, &motion) };
        }
        let press = [
            Argument { uint: 0 },
            Argument { uint: 0 },
            Argument { uint: 0x110 },
            Argument { uint: 1 },
        ];
        // SAFETY: This mirrors wl_pointer.button.
        unsafe { send(&s, pointer, 3, &press) };
        let axis = [
            Argument { uint: 0 },
            Argument { uint: 0 },
            Argument {
                fixed: fixed_of(15.),
            },
        ];
        // SAFETY: This mirrors wl_pointer.axis.
        unsafe { send(&s, pointer, 4, &axis) };
        let leave = [Argument { uint: 0 }, Argument { object: surface }];
        // SAFETY: This mirrors wl_pointer.leave.
        unsafe { send(&s, pointer, 1, &leave) };
        assert_eq!(
            queued(&s),
            [
                InputEvent::PointerEnter {
                    position: [10.5, 20.25]
                },
                InputEvent::PointerMotion {
                    position: [12., 21.]
                },
                InputEvent::PointerButton {
                    button: PointerButton::LEFT,
                    pressed: true
                },
                InputEvent::PointerAxis {
                    axis: PointerAxis::VERTICAL,
                    value: 15.
                },
                InputEvent::PointerButton {
                    button: PointerButton::LEFT,
                    pressed: false
                },
                InputEvent::PointerLeave,
            ]
        );
    }

    #[cfg(feature = "input")]
    #[test]
    fn pointer_events_outside_focus_or_on_other_surfaces_are_dropped() {
        let s = State::default();
        let pointer = fake(&s, 8);
        let surface = fake(&s, 16);
        s.pointer.set(pointer);
        s.surface.set(surface);
        let motion = [
            Argument { uint: 0 },
            Argument {
                fixed: fixed_of(1.),
            },
            Argument {
                fixed: fixed_of(2.),
            },
        ];
        // SAFETY: This mirrors a wl_pointer.motion before any enter.
        unsafe { send(&s, pointer, 2, &motion) };
        let foreign_enter = [
            Argument { uint: 0 },
            Argument {
                object: fake(&s, 24),
            },
            Argument {
                fixed: fixed_of(1.),
            },
            Argument {
                fixed: fixed_of(2.),
            },
        ];
        // SAFETY: This mirrors a wl_pointer.enter for another surface.
        unsafe { send(&s, pointer, 0, &foreign_enter) };
        assert!(!s.pointer_focused.get());
        assert!(queued(&s).is_empty());
    }

    #[cfg(feature = "input")]
    #[test]
    fn unknown_button_and_key_states_are_dropped() {
        let s = State::default();
        let pointer = fake(&s, 8);
        let keyboard = fake(&s, 16);
        s.pointer.set(pointer);
        s.keyboard.set(keyboard);
        s.pointer_focused.set(true);
        s.keyboard_focused.set(true);
        let button = [
            Argument { uint: 0 },
            Argument { uint: 0 },
            Argument { uint: 0x110 },
            Argument { uint: 7 },
        ];
        // SAFETY: This mirrors wl_pointer.button with an unknown state.
        unsafe { send(&s, pointer, 3, &button) };
        let key = [
            Argument { uint: 0 },
            Argument { uint: 0 },
            Argument { uint: 30 },
            Argument { uint: 9 },
        ];
        // SAFETY: This mirrors wl_keyboard.key with an unknown state.
        unsafe { send(&s, keyboard, 3, &key) };
        assert!(queued(&s).is_empty());
        assert!(!s.held_buttons.borrow().contains(0x110));
        assert!(!s.held_keys.borrow().contains(30));
    }

    #[cfg(feature = "input")]
    #[test]
    fn losing_seat_releases_held_inputs_before_leave_events() {
        let s = State::default();
        s.pointer_focused.set(true);
        s.keyboard_focused.set(true);
        s.held_buttons.borrow_mut().seed(&[0x110, 0x112]);
        s.held_keys.borrow_mut().seed(&[42, 30]);
        s.lose_pointer();
        s.lose_keyboard();
        assert_eq!(
            queued(&s),
            [
                InputEvent::PointerButton {
                    button: PointerButton::LEFT,
                    pressed: false
                },
                InputEvent::PointerButton {
                    button: PointerButton::MIDDLE,
                    pressed: false
                },
                InputEvent::PointerLeave,
                InputEvent::Key {
                    key: Key::LEFT_SHIFT,
                    pressed: false
                },
                InputEvent::Key {
                    key: Key::A,
                    pressed: false
                },
                InputEvent::KeyboardLeave,
            ]
        );
        s.lose_pointer();
        s.lose_keyboard();
        assert!(queued(&s).is_empty());
    }

    #[cfg(feature = "input")]
    #[test]
    fn held_key_overflow_queues_reset_and_clears_the_set() {
        let s = State::default();
        let keyboard = fake(&s, 8);
        s.keyboard.set(keyboard);
        s.keyboard_focused.set(true);
        s.held_keys
            .borrow_mut()
            .seed(&(0..(INPUT_QUEUE_CAPACITY / 2) as u32).collect::<Vec<_>>());
        let args = [
            Argument { uint: 0 },
            Argument { uint: 0 },
            Argument { uint: 999 },
            Argument { uint: 1 },
        ];
        // SAFETY: This mirrors wl_keyboard.key for a 33rd distinct key.
        unsafe { send(&s, keyboard, 3, &args) };
        assert_eq!(queued(&s), [InputEvent::Reset]);
        assert_eq!(s.input.borrow().dropped(), 1);
        assert!(!s.held_keys.borrow().contains(0));
        assert!(!s.held_keys.borrow().contains(999));
        let release = [
            Argument { uint: 0 },
            Argument { uint: 0 },
            Argument { uint: 999 },
            Argument { uint: 0 },
        ];
        // SAFETY: This mirrors the release arriving after the reset.
        unsafe { send(&s, keyboard, 3, &release) };
        assert_eq!(
            queued(&s),
            [InputEvent::Key {
                key: Key(999),
                pressed: false
            }]
        );
    }

    #[cfg(feature = "input")]
    #[test]
    fn keyboard_enter_with_more_held_keys_than_the_set_holds_queues_a_counted_reset() {
        let s = State::default();
        let keyboard = fake(&s, 8);
        let surface = fake(&s, 16);
        s.keyboard.set(keyboard);
        s.surface.set(surface);
        let codes: Vec<u32> = (0..(INPUT_QUEUE_CAPACITY / 2 + 1) as u32).collect();
        let mut array = WlArray {
            size: codes.len() * 4,
            alloc: codes.len() * 4,
            data: codes.as_ptr().cast(),
        };
        let enter = [
            Argument { uint: 0 },
            Argument { object: surface },
            Argument {
                array: std::ptr::from_mut(&mut array),
            },
        ];
        // SAFETY: This mirrors wl_keyboard.enter with 33 held keys.
        unsafe { send(&s, keyboard, 1, &enter) };
        assert_eq!(queued(&s), [InputEvent::Reset, InputEvent::KeyboardEnter]);
        assert_eq!(s.input.borrow().dropped(), 1);
        assert!(s.keyboard_focused.get());
        assert!(!s.held_keys.borrow().contains(0));
        assert!(!s.held_keys.borrow().contains(32));
    }

    #[cfg(feature = "input")]
    #[test]
    fn queued_input_waits_for_the_outstanding_frame_callback() {
        let connection = Connection {
            display: null_mut(),
            surface: null_mut(),
            state: State::default(),
        };
        let s = &connection.state;
        s.callback.set(fake(s, 8));
        s.queue(InputEvent::Key {
            key: Key::A,
            pressed: true,
        });
        assert_eq!(connection.pending(), Event::Idle);
        s.callback.set(null_mut());
        assert!(matches!(connection.pending(), Event::Redraw { .. }));
        assert!(!s.dirty.get());
        // The null display was never connected, so Drop must not run.
        std::mem::forget(connection);
    }
}
