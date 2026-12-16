use super::Event;
use crate::{DrawResult, Error};
use std::{
    cell::Cell,
    ffi::{CStr, c_char, c_void},
    os::fd::{FromRawFd, OwnedFd},
    ptr::{null, null_mut},
};

pub(super) type Ptr = *mut c_void;
type Dispatch =
    unsafe extern "C" fn(*const c_void, Ptr, u32, *const Message, *const Argument) -> i32;

#[repr(C)]
union Argument {
    int: i32,
    uint: u32,
    string: *const c_char,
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

#[link(name = "wayland-client")]
unsafe extern "C" {
    static wl_registry_interface: Interface;
    static wl_compositor_interface: Interface;
    static wl_surface_interface: Interface;
    static wl_callback_interface: Interface;
    static wl_seat_interface: Interface;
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
    keyboard: Cell<Ptr>,
    xdg: Cell<Ptr>,
    top: Cell<Ptr>,
    callback: Cell<Ptr>,
    pending_size: Cell<[i32; 2]>,
    size: Cell<[i32; 2]>,
    ready: Cell<bool>,
    close: Cell<bool>,
    space: Cell<bool>,
    dirty: Cell<bool>,
    failed: Cell<bool>,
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
        if object == s.callback.get() {
            s.callback.set(null_mut());
            s.dirty.set(true);
            wl_proxy_destroy(object);
        } else if object == s.registry.get() && op == 0 {
            let name = CStr::from_ptr((*args.add(1)).string);
            let (slot, api) = match name.to_bytes() {
                b"wl_compositor" => (&s.compositor, &wl_compositor_interface),
                b"xdg_wm_base" => (&s.wm, &WM),
                b"wl_seat" => (&s.seat, &wl_seat_interface),
                _ => return 0,
            };
            if slot.get().is_null() {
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
        } else if object == s.wm.get() && op == 0 {
            wl_proxy_marshal_flags(object, 3, null(), 1, 0, (*args).uint);
        } else if object == s.seat.get() && op == 0 {
            if (*args).uint & 2 != 0 && s.keyboard.get().is_null() {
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
        } else if object == s.keyboard.get() {
            if op == 0 && (*args.add(1)).int >= 0 {
                drop(OwnedFd::from_raw_fd((*args.add(1)).int));
            } else if op == 3 && (*args.add(3)).uint == 1 {
                match (*args.add(2)).uint {
                    1 => s.close.set(true),
                    57 => s.space.set(true),
                    _ => {}
                }
            }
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
        if !s.callback.get().is_null() || !(s.space.get() || s.dirty.get()) {
            return Event::Idle;
        }
        s.dirty.set(false);
        Event::Redraw {
            size: self.size(),
            space_pressed: s.space.replace(false),
        }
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
            fn wl_display_dispatch_timeout(
                display: Ptr,
                timeout: *const [std::ffi::c_long; 2],
            ) -> i32;
        }
        if unsafe { wl_display_dispatch_timeout(self.display, &[0, 0]) } < 0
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

    #[test]
    fn keyboard_actions_only_fire_on_press() {
        let s = State::default();
        let keyboard = std::ptr::from_ref(&s).cast_mut().cast();
        s.keyboard.set(keyboard);
        let key = |code, state| {
            let args = [
                Argument { uint: 0 },
                Argument { uint: 0 },
                Argument { uint: code },
                Argument { uint: state },
            ];
            // SAFETY: This mirrors the four uint arguments of wl_keyboard.key.
            unsafe {
                event(
                    std::ptr::from_ref(&s).cast(),
                    keyboard,
                    3,
                    null(),
                    args.as_ptr(),
                );
            }
        };
        key(57, 0);
        assert!(!s.space.get());
        key(57, 1);
        assert!(s.space.get());
        assert!(!s.close.get());
        key(1, 1);
        assert!(s.close.get());
    }
}
