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

// Most interfaces bind v1. Unused slots keep the wire opcodes of the requests we send.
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

// Fractional scale and viewporter layouts come from the protocol XML
// shipped with Qt on this system. libwayland-client has no generated
// interfaces for them, so they use local descriptors like xdg-shell.
static FRACTIONAL: Interface = interface(
    c"wp_fractional_scale_v1",
    &[DESTROY],
    &[msg(c"preferred_scale", c"u")],
);
static FRACTIONAL_TYPES: [&Interface; 2] = [&FRACTIONAL, unsafe { &wl_surface_interface }];
static FRACTIONAL_MANAGER: Interface = interface(
    c"wp_fractional_scale_manager_v1",
    &[
        DESTROY,
        Message {
            types: FRACTIONAL_TYPES.as_ptr().cast(),
            ..msg(c"get_fractional_scale", c"no")
        },
    ],
    &[],
);
static VIEWPORT: Interface = interface(
    c"wp_viewport",
    &[
        DESTROY,
        msg(c"set_source", c"ffff"),
        msg(c"set_destination", c"ii"),
    ],
    &[],
);
static VIEWPORT_TYPES: [&Interface; 2] = [&VIEWPORT, unsafe { &wl_surface_interface }];
static VIEWPORTER: Interface = interface(
    c"wp_viewporter",
    &[
        DESTROY,
        Message {
            types: VIEWPORT_TYPES.as_ptr().cast(),
            ..msg(c"get_viewport", c"no")
        },
    ],
    &[],
);

/// Preferred buffer scale in 120ths. 120 means scale 1.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Scale120(u64);

impl Default for Scale120 {
    fn default() -> Self {
        Self(120)
    }
}

#[derive(Default)]
struct State {
    registry: Cell<Ptr>,
    wm: Cell<Ptr>,
    compositor: Cell<Ptr>,
    compositor_version: Cell<u32>,
    seat: Cell<Ptr>,
    #[cfg(feature = "input")]
    pointer: Cell<Ptr>,
    keyboard: Cell<Ptr>,
    xdg: Cell<Ptr>,
    top: Cell<Ptr>,
    callback: Cell<Ptr>,
    surface: Cell<Ptr>,
    fractional_manager: Cell<Ptr>,
    viewporter: Cell<Ptr>,
    fractional_scale: Cell<Ptr>,
    viewport: Cell<Ptr>,
    #[cfg(feature = "input")]
    seat_name: Cell<u32>,
    pending_size: Cell<[i32; 2]>,
    logical: Cell<[i32; 2]>,
    pixels: Cell<[i32; 2]>,
    scale120: Cell<Scale120>,
    fractional_active: Cell<bool>,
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

/// Buffer pixels for one logical dimension, where scale 1.0 is 120.
/// Positive values round half away from zero, matching the rounding
/// the fractional scale protocol specifies for toplevel surfaces, and
/// never round a positive dimension down to zero. Non-positive
/// dimensions and a zero scale pass through unchanged. A product
/// beyond `i32::MAX` returns zero instead. Zero is not a usable size,
/// so both backends reject it with `InvalidWindow` before allocating,
/// rather than presenting a buffer whose size is not the logical size
/// times the integer scale.
fn pixel_dimension(logical: i32, scale120: u64) -> i32 {
    if logical <= 0 || scale120 == 0 {
        return logical;
    }
    let rounded = (logical as u128 * scale120 as u128 + 60) / 120;
    i32::try_from(rounded).map_or(0, |pixels| pixels.max(1))
}

fn pixel_size(logical: [i32; 2], scale120: u64) -> [i32; 2] {
    [
        pixel_dimension(logical[0], scale120),
        pixel_dimension(logical[1], scale120),
    ]
}

/// Buffer pixels per logical unit on one axis. The pixel to logical
/// ratio inverts the compositor viewport mapping exactly. It differs
/// from the ideal scale only when rounding changed the pixel size.
#[cfg(any(feature = "input", test))]
fn axis_factor(logical: i32, pixels: i32, scale120: u64) -> f32 {
    if logical > 0 && pixels > 0 {
        pixels as f32 / logical as f32
    } else {
        scale120 as f32 / 120.
    }
}

#[cfg(any(feature = "input", test))]
fn map_position(
    position: [f32; 2],
    logical: [i32; 2],
    pixels: [i32; 2],
    scale120: u64,
) -> [f32; 2] {
    [
        position[0] * axis_factor(logical[0], pixels[0], scale120),
        position[1] * axis_factor(logical[1], pixels[1], scale120),
    ]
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

    fn set_logical(&self, logical: [i32; 2]) {
        self.logical.set(logical);
        self.pixels.set(pixel_size(logical, self.scale120.get().0));
    }

    fn set_scale120(&self, scale120: u64) -> bool {
        let scale = Scale120(scale120);
        if self.scale120.get() == scale {
            return false;
        }
        self.scale120.set(scale);
        self.pixels.set(pixel_size(self.logical.get(), scale120));
        // The scale itself is observable in a frame even when rounding
        // keeps the pixel size unchanged, so every change redraws.
        self.dirty.set(true);
        true
    }

    /// Record a `wl_surface.preferred_buffer_scale` factor and return it
    /// when the caller must send `wl_surface.set_buffer_scale`. Fractional
    /// mode keeps buffer scale at 1 and ignores the integer preference.
    fn preferred_buffer_scale(&self, factor: i32) -> Option<i32> {
        if factor <= 0 || self.fractional_active.get() {
            return None;
        }
        self.set_scale120(factor as u64 * 120).then_some(factor)
    }

    /// Record a `wp_fractional_scale_v1.preferred_scale` value, in 120ths.
    /// Returns true when the scale changed.
    fn preferred_fractional_scale(&self, scale120: u32) -> bool {
        if scale120 == 0 || !self.fractional_active.get() {
            return false;
        }
        self.set_scale120(scale120 as u64)
    }

    #[cfg(feature = "input")]
    fn surface_point(&self, point: [i32; 2]) -> [f32; 2] {
        map_position(
            [fixed(point[0]), fixed(point[1])],
            self.logical.get(),
            self.pixels.get(),
            self.scale120.get().0,
        )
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
// that outlives them. Argument pointers and layouts are the layouts
// libwayland passes to the dispatcher, checked against the installed
// wayland-client-protocol.h and the fractional scale protocol XML.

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
                    position: s.surface_point([(*args.add(2)).fixed, (*args.add(3)).fixed]),
                });
            }
            1 if (*args.add(1)).object == s.surface.get() => s.lose_pointer(),
            2 if s.pointer_focused.get() => {
                s.queue(InputEvent::PointerMotion {
                    position: s.surface_point([(*args.add(1)).fixed, (*args.add(2)).fixed]),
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
                let axis = PointerAxis((*args.add(1)).uint);
                let logical = s.logical.get();
                let pixels = s.pixels.get();
                let dim = match axis {
                    PointerAxis::HORIZONTAL => 0,
                    _ => 1,
                };
                s.queue(InputEvent::PointerAxis {
                    axis,
                    value: fixed((*args.add(2)).fixed)
                        * axis_factor(logical[dim], pixels[dim], s.scale120.get().0),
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
// The shared State outlives the proxies. Opcodes and argument layouts follow
// the bound interface versions, checked against the installed headers.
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
        if !s.fractional_scale.get().is_null() && object == s.fractional_scale.get() {
            if op == 0 {
                s.preferred_fractional_scale((*args).uint);
            }
            return 0;
        }
        if !s.surface.get().is_null() && object == s.surface.get() {
            // wl_surface events since v6 carry the preferred scale at
            // opcode 2. Enter and leave at opcodes 0 and 1 need no state.
            if op == 2
                && let Some(factor) = s.preferred_buffer_scale((*args).int)
                && s.compositor_version.get() >= 3
            {
                wl_proxy_marshal_flags(object, 8, null(), s.compositor_version.get(), 0, factor);
            }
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
                let is_compositor = name.to_bytes() == b"wl_compositor";
                // The compositor binds at most v6, which adds the surface
                // preferred scale events. Older compositors keep the v1
                // behavior of a scale fixed at 1.
                let advertised = (*args.add(2)).uint;
                let (slot, api, bind_version) = match name.to_bytes() {
                    b"wl_compositor" => (
                        &s.compositor,
                        &wl_compositor_interface,
                        advertised.clamp(1, 6),
                    ),
                    b"xdg_wm_base" => (&s.wm, &WM, 1),
                    b"wl_seat" => (&s.seat, &wl_seat_interface, 1),
                    b"wp_fractional_scale_manager_v1" => {
                        (&s.fractional_manager, &FRACTIONAL_MANAGER, 1)
                    }
                    b"wp_viewporter" => (&s.viewporter, &VIEWPORTER, 1),
                    _ => return 0,
                };
                // A slot that already holds a proxy keeps its first
                // binding. A duplicate or replacement global never
                // rebinds, so the compositor version stays the bound
                // one and the surface never gains a second fractional
                // scale or viewport object.
                if slot.get().is_null() {
                    // Identity comes from the global name just matched, not
                    // from comparing Cell contents, which would read every
                    // empty slot as the seat when its proxy is still null.
                    #[cfg(feature = "input")]
                    if is_seat {
                        s.seat_name.set((*args).uint);
                    }
                    if is_compositor {
                        s.compositor_version.set(bind_version);
                    }
                    let proxy = wl_proxy_marshal_flags(
                        object,
                        0,
                        api,
                        bind_version,
                        0,
                        (*args).uint,
                        api.name,
                        bind_version,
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
            let before = s.logical.get();
            let mut logical = before;
            for (dim, value) in logical.iter_mut().zip(s.pending_size.get()) {
                if value > 0 {
                    *dim = value;
                }
            }
            s.set_logical(logical);
            // The viewport destination is the logical size. Sending a
            // zero or negative pair raises a protocol error, and the
            // initial destination was set when the viewport was created.
            if s.fractional_active.get()
                && logical != before
                && logical[0] > 0
                && logical[1] > 0
                && !s.viewport.get().is_null()
            {
                wl_proxy_marshal_flags(s.viewport.get(), 2, null(), 1, 0, logical[0], logical[1]);
            }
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
            s.set_logical([w.into(), h.into()]);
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
                s.compositor_version.get(),
                0,
                null_mut::<c_void>(),
            );
            if this.surface.is_null() {
                return Err(Error::SurfaceCreation);
            }
            s.watch(&s.surface, this.surface);
            if s.failed.get() {
                return Err(Error::SurfaceCreation);
            }
            // Fractional scaling needs both globals. Without them the
            // surface uses the integer preferred scale, or scale 1 on
            // compositors older than v6.
            if !s.fractional_manager.get().is_null() && !s.viewporter.get().is_null() {
                s.fractional_active.set(true);
                let fractional = wl_proxy_marshal_flags(
                    s.fractional_manager.get(),
                    1,
                    &FRACTIONAL,
                    1,
                    0,
                    null_mut::<c_void>(),
                    this.surface,
                );
                s.watch(&s.fractional_scale, fractional);
                let viewport = wl_proxy_marshal_flags(
                    s.viewporter.get(),
                    1,
                    &VIEWPORT,
                    1,
                    0,
                    null_mut::<c_void>(),
                    this.surface,
                );
                s.watch(&s.viewport, viewport);
                if s.failed.get() {
                    return Err(Error::SurfaceCreation);
                }
                let logical = s.logical.get();
                wl_proxy_marshal_flags(viewport, 2, null(), 1, 0, logical[0], logical[1]);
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

    /// Buffer size in pixels. Both backends draw and present at this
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

    /// Buffer pixels per logical unit, from the compositor preferred
    /// scale. This is 1.0 without a scale event, on v1 compositors and
    /// until the first preferred scale arrives.
    pub fn buffer_scale(&self) -> f32 {
        self.state.scale120.get().0 as f32 / 120.
    }

    #[cfg(test)]
    pub(super) fn resize_for_test(&self, size: [i32; 2]) {
        self.state.set_logical(size);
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
                s.fractional_scale.get(),
                s.viewport.get(),
                self.surface,
                s.keyboard.get(),
                #[cfg(feature = "input")]
                s.pointer.get(),
                s.seat.get(),
                s.wm.get(),
                s.fractional_manager.get(),
                s.viewporter.get(),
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

    #[test]
    fn pixel_size_applies_integer_and_fractional_scales() {
        assert_eq!(pixel_size([200, 100], 120), [200, 100]);
        assert_eq!(pixel_size([200, 100], 240), [400, 200]);
        assert_eq!(pixel_size([201, 101], 180), [302, 152]);
        assert_eq!(pixel_size([100, 100], 150), [125, 125]);
        assert_eq!(pixel_size([3, 3], 60), [2, 2]);
        // A positive logical dimension never rounds down to zero pixels.
        assert_eq!(pixel_size([1, 1], 1), [1, 1]);
        assert_eq!(pixel_size([1, 2], 60), [1, 1]);
        assert_eq!(pixel_size([0, 0], 240), [0, 0]);
        assert_eq!(pixel_size([-4, 0], 240), [-4, 0]);
        assert_eq!(pixel_size([200, 100], 0), [200, 100]);
    }

    #[test]
    fn pixel_size_rejects_overflow_instead_of_wrapping() {
        // Zero marks an impossible size. Backends reject it before
        // allocating, instead of presenting a buffer whose size is not
        // the logical size times the integer scale.
        assert_eq!(pixel_size([i32::MAX, i32::MAX], 240), [0, 0]);
        assert_eq!(pixel_size([1_000_000, 2], u32::MAX as u64), [0, 71_582_788]);
    }

    #[test]
    fn fractional_and_viewport_descriptors_type_both_object_arguments() {
        // The get requests take a new_id and a wl_surface, in that
        // order, as the protocol XML defines for signature "no".
        assert_eq!(FRACTIONAL_TYPES.len(), 2);
        assert!(std::ptr::eq(FRACTIONAL_TYPES[0], &FRACTIONAL));
        assert!(std::ptr::eq(FRACTIONAL_TYPES[1], unsafe {
            &wl_surface_interface
        }));
        assert_eq!(VIEWPORT_TYPES.len(), 2);
        assert!(std::ptr::eq(VIEWPORT_TYPES[0], &VIEWPORT));
        assert!(std::ptr::eq(VIEWPORT_TYPES[1], unsafe {
            &wl_surface_interface
        }));
        // SAFETY: The signatures are static protocol strings, and the
        // method tables hold at least the destroy and get entries.
        let fractional_method = unsafe { &*FRACTIONAL_MANAGER.methods.add(1) };
        let fractional_args = unsafe { CStr::from_ptr(fractional_method.signature) };
        assert_eq!(fractional_args.to_bytes(), b"no");
        let viewport_method = unsafe { &*VIEWPORTER.methods.add(1) };
        let viewport_args = unsafe { CStr::from_ptr(viewport_method.signature) };
        assert_eq!(viewport_args.to_bytes(), b"no");
    }

    fn scaled_state() -> State {
        let s = State::default();
        s.set_logical([200, 100]);
        s
    }

    #[test]
    fn preferred_buffer_scale_updates_pixels_once_per_change() {
        let s = scaled_state();
        assert_eq!(s.pixels.get(), [200, 100]);
        assert_eq!(s.preferred_buffer_scale(2), Some(2));
        assert_eq!(s.pixels.get(), [400, 200]);
        assert!(s.dirty.get());
        s.dirty.set(false);
        assert_eq!(s.preferred_buffer_scale(2), None);
        assert!(!s.dirty.get());
        assert_eq!(s.preferred_buffer_scale(0), None);
        assert_eq!(s.preferred_buffer_scale(-3), None);
        assert_eq!(s.scale120.get().0, 240);
        assert_eq!(s.preferred_buffer_scale(3), Some(3));
        assert_eq!(s.pixels.get(), [600, 300]);
        assert!(s.dirty.get());
    }

    #[test]
    fn scale_change_marks_dirty_even_when_pixels_stay_the_same() {
        // The frame scale is observable, so a change from 120 to 121
        // redraws even though 2 logical pixels stay 2 buffer pixels.
        let s = State::default();
        s.set_logical([2, 2]);
        s.fractional_active.set(true);
        assert!(s.preferred_fractional_scale(121));
        assert_eq!(s.pixels.get(), [2, 2]);
        assert!(s.dirty.get());
        s.dirty.set(false);
        assert!(!s.preferred_fractional_scale(121));
        assert!(!s.dirty.get());
        // A scale arriving before any logical size also redraws. The
        // first frame after ready consumes it, as a configure would.
        let bare = State::default();
        assert_eq!(bare.preferred_buffer_scale(2), Some(2));
        assert!(bare.dirty.get());
    }

    #[test]
    fn fractional_scale_wins_over_integer_preferred() {
        let s = State::default();
        s.set_logical([201, 101]);
        s.fractional_active.set(true);
        assert_eq!(s.preferred_buffer_scale(2), None);
        assert_eq!(s.scale120.get().0, 120);
        assert!(s.preferred_fractional_scale(180));
        assert_eq!(s.pixels.get(), [302, 152]);
        assert!(s.dirty.get());
        s.dirty.set(false);
        assert!(!s.preferred_fractional_scale(180));
        assert!(!s.preferred_fractional_scale(0));
        assert_eq!(s.scale120.get().0, 180);
        assert!(!s.dirty.get());
    }

    #[test]
    fn pointer_mapping_uses_the_pixel_to_logical_ratio() {
        assert_eq!(
            map_position([10.5, 20.25], [200, 100], [400, 200], 240),
            [21., 40.5]
        );
        assert_eq!(
            map_position([201., 101.], [201, 101], [302, 152], 180),
            [302., 152.]
        );
        assert_eq!(
            map_position([100.5, 50.5], [201, 101], [302, 152], 180),
            [151., 76.]
        );
        // No logical size yet. Fall back to the ideal scale factor.
        assert_eq!(map_position([10., 20.], [0, 0], [0, 0], 240), [20., 40.]);
        assert_eq!(
            map_position([10., 20.], [200, 100], [200, 100], 120),
            [10., 20.]
        );
    }

    #[test]
    fn connection_reports_logical_pixel_and_scale_sizes() {
        let connection = Connection {
            display: null_mut(),
            surface: null_mut(),
            state: State::default(),
        };
        let s = &connection.state;
        s.set_logical([200, 100]);
        assert_eq!(s.preferred_buffer_scale(2), Some(2));
        assert_eq!(connection.size(), [400, 200]);
        assert_eq!(connection.pixel_size(), [400, 200]);
        assert_eq!(connection.logical_size(), [200, 100]);
        assert_eq!(connection.buffer_scale(), 2.);
        // The null display was never connected, so Drop must not run.
        std::mem::forget(connection);
    }

    #[cfg(feature = "input")]
    #[test]
    fn pointer_positions_and_scroll_follow_the_buffer_scale() {
        let s = scaled_state();
        let pointer = fake(&s, 8);
        let surface = fake(&s, 16);
        s.pointer.set(pointer);
        s.surface.set(surface);
        assert_eq!(s.preferred_buffer_scale(2), Some(2));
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
        let axis = [
            Argument { uint: 0 },
            Argument { uint: 0 },
            Argument {
                fixed: fixed_of(15.),
            },
        ];
        // SAFETY: This mirrors wl_pointer.axis.
        unsafe { send(&s, pointer, 4, &axis) };
        assert_eq!(
            queued(&s),
            [
                InputEvent::PointerEnter {
                    position: [21., 40.5]
                },
                InputEvent::PointerAxis {
                    axis: PointerAxis::VERTICAL,
                    value: 30.
                },
            ]
        );
    }

    #[cfg(feature = "input")]
    #[test]
    fn pointer_mapping_uses_the_viewport_ratio_at_fractional_scale() {
        let s = State::default();
        let pointer = fake(&s, 8);
        let surface = fake(&s, 16);
        s.pointer.set(pointer);
        s.surface.set(surface);
        s.set_logical([201, 101]);
        s.fractional_active.set(true);
        assert!(s.preferred_fractional_scale(180));
        let enter = [
            Argument { uint: 0 },
            Argument { object: surface },
            Argument {
                fixed: fixed_of(201.),
            },
            Argument {
                fixed: fixed_of(101.),
            },
        ];
        // SAFETY: This mirrors wl_pointer.enter at the right edge.
        unsafe { send(&s, pointer, 0, &enter) };
        assert_eq!(
            queued(&s),
            [InputEvent::PointerEnter {
                position: [302., 152.]
            }]
        );
    }
}
