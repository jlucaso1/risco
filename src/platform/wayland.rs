#[cfg(feature = "input")]
use super::CursorShape;
#[cfg(feature = "input")]
use super::ResizeEdge;
#[cfg(feature = "input")]
use super::input::{InputEvent, InputTracker, PointerAxis};
use super::{
    Decorations, Event, NativeHandle, Pacing, WindowCapabilities, WindowOptions, WindowState,
    capped_wait, check_bound, check_bound_pair, check_title, options_bounds, pixel_dimension,
    remaining,
};
use crate::{DrawResult, Error};
#[cfg(feature = "wake")]
mod wake;
use std::{
    cell::{Cell, RefCell},
    ffi::{CStr, c_char, c_long, c_void},
    io::{self, ErrorKind},
    marker::PhantomData,
    os::fd::{FromRawFd, OwnedFd},
    ptr::{null, null_mut},
    time::{Duration, Instant},
};
#[cfg(feature = "wake")]
pub(super) use wake::Signal;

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
    fd: i32,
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
    static wl_output_interface: Interface;
    #[cfg(feature = "input")]
    static wl_pointer_interface: Interface;
    static wl_keyboard_interface: Interface;
    #[cfg(feature = "soft-present")]
    static wl_shm_interface: Interface;
    #[cfg(feature = "soft-present")]
    static wl_shm_pool_interface: Interface;
    #[cfg(feature = "soft-present")]
    static wl_buffer_interface: Interface;
    fn wl_display_connect(name: *const c_char) -> Ptr;
    fn wl_display_disconnect(display: Ptr);
    fn wl_display_roundtrip(display: Ptr) -> i32;
    fn wl_display_dispatch(display: Ptr) -> i32;
    // The prepare/flush/poll/read set is as old as libwayland
    // itself, unlike wl_display_dispatch_timeout (1.24), so timed
    // waits built on it add no new link requirement for callers
    // that only use wait().
    fn wl_display_get_fd(display: Ptr) -> i32;
    fn wl_display_prepare_read(display: Ptr) -> i32;
    fn wl_display_flush(display: Ptr) -> i32;
    fn wl_display_cancel_read(display: Ptr);
    fn wl_display_read_events(display: Ptr) -> i32;
    fn wl_display_dispatch_pending(display: Ptr) -> i32;
    fn wl_proxy_destroy(proxy: Ptr);
    fn wl_proxy_get_version(proxy: Ptr) -> u32;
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

const POLLIN: i16 = 1;
const POLLOUT: i16 = 4;

#[repr(C)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}
const _: () = assert!(size_of::<PollFd>() == 8 && align_of::<PollFd>() == 4);

#[cfg(feature = "soft-present")]
unsafe extern "C" {
    fn memfd_create(name: *const c_char, flags: u32) -> i32;
    fn ftruncate(fd: i32, len: i64) -> i32;
    fn mmap(
        addr: *mut c_void,
        len: usize,
        prot: i32,
        flags: i32,
        fd: i32,
        offset: i64,
    ) -> *mut c_void;
    fn munmap(addr: *mut c_void, len: usize) -> i32;
    fn close(fd: i32) -> i32;
}

unsafe extern "C" {
    // ppoll takes a timespec, so the timed wait keeps
    // sub-millisecond deadlines instead of rounding up to whole
    // milliseconds. It is as old as the prepare/read set above.
    fn ppoll(
        fds: *mut PollFd,
        count: usize,
        timeout: *const Timespec,
        sigmask: *const c_void,
    ) -> i32;
}

// SAFETY: wl_surface_interface is libwayland's immutable descriptor for wl_surface.
static SURFACE_IFACE: &Interface = unsafe { &wl_surface_interface };

/// Marshal one flags-0 request with a null interface. Sites that
/// construct an object or pass nonzero flags stay on the direct call.
macro_rules! marshal {
    ($proxy:expr, $op:expr, $version:expr $(, $arg:expr)*) => {
        wl_proxy_marshal_flags($proxy, $op, null(), $version, 0 $(, $arg)*)
    };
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
static SURFACE_TYPES: [&Interface; 2] = [&XDG, SURFACE_IFACE];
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
// Every xdg_toplevel request in wire order, destroy first.
static TOP_METHODS: [Message; 14] = [
    DESTROY,
    msg(c"set_parent", c"?o"),
    msg(c"set_title", c"s"),
    msg(c"set_app_id", c"s"),
    msg(c"show_window_menu", c"ouii"),
    msg(c"move", c"ou"),
    msg(c"resize", c"ouu"),
    msg(c"set_max_size", c"ii"),
    msg(c"set_min_size", c"ii"),
    msg(c"set_maximized", c""),
    msg(c"unset_maximized", c""),
    msg(c"set_fullscreen", c"?o"),
    msg(c"unset_fullscreen", c""),
    msg(c"set_minimized", c""),
];
static TOP: Interface = Interface {
    version: 6,
    ..interface(
        c"xdg_toplevel",
        &TOP_METHODS,
        &[
            msg(c"configure", c"iia"),
            msg(c"close", c""),
            msg(c"configure_bounds", c"ii"),
            msg(c"wm_capabilities", c"a"),
        ],
    )
};

// Window decoration negotiation. Without it a compositor such
// as KWin treats the client as self-decorating and draws no
// title bar or controls at all. The manager creates one
// decoration object per toplevel. Mode 1 is client side and
// mode 2 is server side in the protocol enum.
static DECORATION_TYPES: [&Interface; 2] = [&DECORATION, &TOP];
static DECORATION_MANAGER: Interface = interface(
    c"zxdg_decoration_manager_v1",
    &[
        DESTROY,
        Message {
            types: DECORATION_TYPES.as_ptr().cast(),
            ..msg(c"get_toplevel_decoration", c"no")
        },
    ],
    &[],
);
static DECORATION: Interface = Interface {
    version: 2,
    ..interface(
        c"zxdg_toplevel_decoration_v1",
        &[DESTROY, msg(c"set_mode", c"u"), msg(c"unset_mode", c"")],
        &[msg(c"configure", c"u")],
    )
};

fn decoration_wire(mode: Decorations) -> u32 {
    match mode {
        Decorations::ClientSide => 1,
        Decorations::ServerSide => 2,
    }
}

fn decoration_from_wire(value: u32) -> Option<Decorations> {
    match value {
        1 => Some(Decorations::ClientSide),
        2 => Some(Decorations::ServerSide),
        _ => None,
    }
}

/// `xdg_toplevel.resize` edge values in wire order.
#[cfg(feature = "input")]
fn resize_edge_wire(edge: ResizeEdge) -> u32 {
    match edge {
        ResizeEdge::Top => 1,
        ResizeEdge::Bottom => 2,
        ResizeEdge::Left => 4,
        ResizeEdge::TopLeft => 5,
        ResizeEdge::BottomLeft => 6,
        ResizeEdge::Right => 8,
        ResizeEdge::TopRight => 9,
        ResizeEdge::BottomRight => 10,
    }
}

/// View the `u32` values of one protocol array argument. The
/// array and its data belong to libwayland for the duration of
/// the dispatcher call, exactly as the keyboard held-key array
/// is read in `keyboard_event`.
///
/// # Safety
/// `array` must be null or point to the `WlArray` libwayland
/// built for the event being dispatched.
unsafe fn array_u32s<'a>(array: *mut WlArray) -> &'a [u32] {
    if array.is_null() {
        return &[];
    }
    // SAFETY: The caller contract covers the array and its data.
    unsafe {
        let count = (*array).size / size_of::<u32>();
        if count == 0 || (*array).data.is_null() {
            &[]
        } else {
            std::slice::from_raw_parts((*array).data.cast::<u32>(), count)
        }
    }
}

// Fractional scale and viewporter layouts come from the protocol XML
// shipped with Qt on this system. libwayland-client has no generated
// interfaces for them, so they use local descriptors like xdg-shell.
static FRACTIONAL: Interface = interface(
    c"wp_fractional_scale_v1",
    &[DESTROY],
    &[msg(c"preferred_scale", c"u")],
);
static FRACTIONAL_TYPES: [&Interface; 2] = [&FRACTIONAL, SURFACE_IFACE];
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
static VIEWPORT_TYPES: [&Interface; 2] = [&VIEWPORT, SURFACE_IFACE];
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

// Text input v3 and cursor-shape descriptors follow the same local
// pattern as xdg-shell above. Only the requests and events the
// backend sends or reads appear, in wire order. Enter and leave
// carry the surface, so their messages name its interface.
#[cfg(feature = "input")]
static TEXT_INPUT_SURFACE_TYPES: [&Interface; 1] = [unsafe { &wl_surface_interface }];
#[cfg(feature = "input")]
static TEXT_INPUT: Interface = interface(
    c"zwp_text_input_v3",
    &[
        DESTROY,
        msg(c"enable", c""),
        msg(c"disable", c""),
        msg(c"set_surrounding_text", c"sii"),
        msg(c"set_text_change_cause", c"u"),
        msg(c"set_content_type", c"uu"),
        msg(c"set_cursor_rectangle", c"iiii"),
        msg(c"commit", c""),
        msg(c"set_available_actions", c"a"),
        msg(c"show_input_panel", c""),
        msg(c"hide_input_panel", c""),
    ],
    &[
        Message {
            types: TEXT_INPUT_SURFACE_TYPES.as_ptr().cast(),
            ..msg(c"enter", c"o")
        },
        Message {
            types: TEXT_INPUT_SURFACE_TYPES.as_ptr().cast(),
            ..msg(c"leave", c"o")
        },
        msg(c"preedit_string", c"?sii"),
        msg(c"commit_string", c"?s"),
        msg(c"delete_surrounding_text", c"uu"),
        msg(c"done", c"u"),
        msg(c"action", c"uu"),
        msg(c"language", c"s"),
        msg(c"preedit_hint", c"uuu"),
    ],
);
#[cfg(feature = "input")]
static TEXT_INPUT_TYPES: [&Interface; 2] = [&TEXT_INPUT, unsafe { &wl_seat_interface }];
#[cfg(feature = "input")]
static TEXT_INPUT_MANAGER: Interface = interface(
    c"zwp_text_input_manager_v3",
    &[
        DESTROY,
        Message {
            types: TEXT_INPUT_TYPES.as_ptr().cast(),
            ..msg(c"get_text_input", c"no")
        },
    ],
    &[],
);
#[cfg(feature = "input")]
static CURSOR_DEVICE: Interface = interface(
    c"wp_cursor_shape_device_v1",
    &[DESTROY, msg(c"set_shape", c"uu")],
    &[],
);
#[cfg(feature = "input")]
static CURSOR_POINTER_TYPES: [&Interface; 2] = [&CURSOR_DEVICE, unsafe { &wl_pointer_interface }];
#[cfg(feature = "input")]
static CURSOR_MANAGER: Interface = interface(
    c"wp_cursor_shape_manager_v1",
    &[
        DESTROY,
        Message {
            types: CURSOR_POINTER_TYPES.as_ptr().cast(),
            ..msg(c"get_pointer", c"no")
        },
    ],
    &[],
);

// Clipboard selection through wl_data_device, the same local
// descriptor pattern as above. Requests and events stay in wire
// order; only the ones the backend sends or reads carry a real
// signature, and the rest keep their opcode slot. The types
// tables name the interface of each object or new-id argument by
// argument position, which is how libwayland indexes them.
#[cfg(feature = "clipboard")]
static DATA_SOURCE: Interface = interface(
    c"wl_data_source",
    &[msg(c"offer", c"s"), DESTROY, msg(c"set_actions", c"u")],
    &[
        msg(c"target", c"s"),
        msg(c"send", c"sh"),
        msg(c"cancelled", c""),
        msg(c"dnd_drop_performed", c""),
        msg(c"dnd_finished", c""),
        msg(c"action", c"u"),
    ],
);
#[cfg(feature = "clipboard")]
static DATA_OFFER: Interface = interface(
    c"wl_data_offer",
    &[
        msg(c"accept", c"us"),
        msg(c"receive", c"sh"),
        DESTROY,
        msg(c"finish", c""),
        msg(c"set_actions", c"uu"),
    ],
    &[
        msg(c"offer", c"s"),
        msg(c"source_actions", c"u"),
        msg(c"action", c"u"),
    ],
);
#[cfg(feature = "clipboard")]
static DATA_SOURCE_TYPES: [&Interface; 1] = [&DATA_SOURCE];
#[cfg(feature = "clipboard")]
static DATA_OFFER_TYPES: [&Interface; 1] = [&DATA_OFFER];
// The enter event carries objects at argument positions 1 and 4.
#[cfg(feature = "clipboard")]
static DATA_ENTER_TYPES: [&Interface; 5] = [
    &DATA_DEVICE,
    SURFACE_IFACE,
    &DATA_DEVICE,
    &DATA_DEVICE,
    &DATA_OFFER,
];
#[cfg(feature = "clipboard")]
static DATA_DEVICE: Interface = interface(
    c"wl_data_device",
    &[
        msg(c"start_drag", c"oous"),
        Message {
            types: DATA_SOURCE_TYPES.as_ptr().cast(),
            ..msg(c"set_selection", c"ou")
        },
        msg(c"release", c""),
    ],
    &[
        Message {
            types: DATA_OFFER_TYPES.as_ptr().cast(),
            ..msg(c"data_offer", c"n")
        },
        Message {
            types: DATA_ENTER_TYPES.as_ptr().cast(),
            ..msg(c"enter", c"uoffo")
        },
        msg(c"leave", c""),
        msg(c"motion", c"uff"),
        msg(c"drop", c""),
        Message {
            types: DATA_OFFER_TYPES.as_ptr().cast(),
            ..msg(c"selection", c"?o")
        },
    ],
);
#[cfg(feature = "clipboard")]
static DATA_DEVICE_TYPES: [&Interface; 2] = [&DATA_DEVICE, unsafe { &wl_seat_interface }];
#[cfg(feature = "clipboard")]
static DATA_MANAGER: Interface = interface(
    c"wl_data_device_manager",
    &[
        Message {
            types: DATA_SOURCE_TYPES.as_ptr().cast(),
            ..msg(c"create_data_source", c"n")
        },
        Message {
            types: DATA_DEVICE_TYPES.as_ptr().cast(),
            ..msg(c"get_data_device", c"no")
        },
        msg(c"release", c""),
    ],
    &[],
);

/// Wire value of one shape in `wp_cursor_shape_device_v1.set_shape`.
/// `Hidden` has no shape value and hides through the classic
/// `wl_pointer.set_cursor` path instead.
#[cfg(feature = "input")]
fn wayland_cursor_shape(shape: CursorShape) -> Option<u32> {
    Some(match shape {
        CursorShape::Default => 1,
        CursorShape::Pointer => 4,
        CursorShape::Text => 9,
        CursorShape::Move => 13,
        CursorShape::ResizeEw => 26,
        CursorShape::ResizeNs => 27,
        CursorShape::ResizeNesw => 28,
        CursorShape::ResizeNwse => 29,
        CursorShape::Hidden => return None,
    })
}

/// Preferred buffer scale in 120ths. 120 means scale 1.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Scale120(u64);

impl Default for Scale120 {
    fn default() -> Self {
        Self(120)
    }
}

/// Compositors from version 3 to 5 can set a buffer scale but send no
/// preferred scale event. Without fractional globals they fall back to
/// the scale of the output under the surface.
fn output_fallback_needed(compositor_version: u32, fractional_ready: bool) -> bool {
    (3..6).contains(&compositor_version) && !fractional_ready
}

const MAX_OUTPUTS: usize = 8;

/// How long a withheld completion may wait for a done before
/// `wait` synthesizes one. Dones arrive within a compositor tick
/// or two in every healthy run measured (125 us at the bench rate,
/// 16 ms at 60 Hz); past this bound the compositor has lost the
/// callback or the whole activation burst, and failing open
/// (one synthesized allowance, then re-arm) beats wedging the
/// window on a done that will never come.
const WITHHOLD_GRACE: Duration = Duration::from_millis(50);

/// Output binding decision, taken once after the first registry
/// roundtrip. `Pending` records outputs without binding them.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum OutputMode {
    #[default]
    Pending,
    Fallback,
    NoFallback,
}

#[derive(Clone, Copy, Default)]
struct OutputSlot {
    present: bool,
    proxy: Ptr,
    name: u32,
    version: u32,
    scale: i32,
}

#[derive(Default)]
struct Outputs {
    slots: [OutputSlot; MAX_OUTPUTS],
    entered: [u8; MAX_OUTPUTS],
    entered_len: usize,
}

impl Outputs {
    fn effective_scale(&self) -> Option<i32> {
        self.entered
            .get(..self.entered_len)
            .and_then(|entered| entered.last())
            .map(|&idx| self.slots[idx as usize].scale.max(1))
    }

    fn enter(&mut self, idx: usize) {
        self.leave(idx);
        // Removing any previous entry guarantees a free slot.
        self.entered[self.entered_len] = idx as u8;
        self.entered_len += 1;
    }

    fn leave(&mut self, idx: usize) {
        let Some(position) = self.entered[..self.entered_len]
            .iter()
            .position(|&entered| entered as usize == idx)
        else {
            return;
        };
        self.entered
            .copy_within(position + 1..self.entered_len, position);
        self.entered_len -= 1;
    }
}

#[derive(Default)]
struct State {
    #[cfg(feature = "gestures")]
    gestures: gestures::Devices,
    #[cfg(feature = "wake")]
    wake: super::wake::Wake,
    registry: Cell<Ptr>,
    #[cfg(feature = "soft-present")]
    shm: Cell<Ptr>,
    #[cfg(feature = "soft-present")]
    cpu_buffers: [Cell<Ptr>; 4],
    #[cfg(feature = "soft-present")]
    cpu_released: [Cell<bool>; 4],
    #[cfg(feature = "soft-present")]
    shm_format: Cell<u32>,
    #[cfg(feature = "soft-present")]
    shm_argb_advertised: Cell<bool>,
    #[cfg(feature = "soft-present")]
    cpu_frame_active: Cell<bool>,
    #[cfg(feature = "soft-present")]
    cpu_pool_switched: Cell<bool>,
    wm: Cell<Ptr>,
    compositor: Cell<Ptr>,
    compositor_version: Cell<u32>,
    seat: Cell<Ptr>,
    #[cfg(feature = "input")]
    pointer: Cell<Ptr>,
    keyboard: Cell<Ptr>,
    seat_version: Cell<u32>,
    xdg: Cell<Ptr>,
    top: Cell<Ptr>,
    callback: Cell<Ptr>,
    pacing: Cell<Pacing>,
    frame_requested: Cell<bool>,
    presented: Cell<bool>,
    withheld_since: RefCell<Option<Instant>>,
    surface: Cell<Ptr>,
    fractional_manager: Cell<Ptr>,
    viewporter: Cell<Ptr>,
    fractional_scale: Cell<Ptr>,
    viewport: Cell<Ptr>,
    #[cfg(feature = "input")]
    seat_name: Cell<u32>,
    wm_version: Cell<u32>,
    decoration_manager: Cell<Ptr>,
    decoration: Cell<Ptr>,
    decoration_version: Cell<u32>,
    decoration_effective: Cell<Option<Decorations>>,
    window_state: Cell<WindowState>,
    pending_window_state: Cell<WindowState>,
    capabilities: Cell<Option<WindowCapabilities>>,
    configure_bounds: Cell<[i32; 2]>,
    min_size: Cell<[i32; 2]>,
    max_size: Cell<[i32; 2]>,
    #[cfg(feature = "input")]
    drag_serial: Cell<u32>,
    #[cfg(feature = "input")]
    text_input_manager: Cell<Ptr>,
    #[cfg(feature = "input")]
    text_input: Cell<Ptr>,
    #[cfg(feature = "ime")]
    composition: RefCell<composition::Pending>,
    #[cfg(feature = "ime")]
    text_input_focused: Cell<bool>,
    #[cfg(feature = "input")]
    text_input_version: Cell<u32>,
    #[cfg(feature = "input")]
    keys: RefCell<Option<KeymapState>>,
    #[cfg(feature = "input")]
    cursor_manager: Cell<Ptr>,
    #[cfg(feature = "input")]
    cursor_device: Cell<Ptr>,
    #[cfg(feature = "input")]
    pointer_serial: Cell<u32>,
    #[cfg(feature = "input")]
    cursor_shape: Cell<CursorShape>,
    // Clipboard selection state. The current offer is the
    // selection the compositor last announced; a pending offer
    // has been created but not yet assigned by a selection or
    // enter event, and a drag offer is the pending one a drag
    // claimed. Keeping them apart stops a drag over the window
    // from clobbering the pasteable selection. Mime ranks come
    // from `super::clipboard::mime_rank`. The payload is the
    // text this window published while its source is alive.
    #[cfg(feature = "clipboard")]
    data_manager: Cell<Ptr>,
    #[cfg(feature = "clipboard")]
    data_manager_version: Cell<u32>,
    #[cfg(feature = "clipboard")]
    data_manager_name: Cell<u32>,
    #[cfg(feature = "clipboard")]
    data_device: Cell<Ptr>,
    #[cfg(feature = "clipboard")]
    data_source: Cell<Ptr>,
    #[cfg(feature = "clipboard")]
    data_offer: Cell<Ptr>,
    #[cfg(feature = "clipboard")]
    pending_offer: Cell<Ptr>,
    #[cfg(feature = "clipboard")]
    drag_offer: Cell<Ptr>,
    #[cfg(feature = "clipboard")]
    offer_mime: Cell<super::clipboard::Formats>,
    #[cfg(feature = "clipboard")]
    pending_mime: Cell<super::clipboard::Formats>,
    #[cfg(feature = "clipboard")]
    clipboard_payload: RefCell<super::clipboard::Payload>,
    // The previous source and its payload, retained while a
    // newer submission is unconfirmed. The protocol has no
    // acceptance reply, so a submission the compositor
    // silently ignores leaves this source as the selection;
    // destroying it at submission time would clear that
    // selection instead. It dies when the compositor cancels
    // it, which is how a selection change away from it is
    // announced, whether the successor is ours or another
    // client's. A submission accepted in the usual way is
    // therefore retired only until the roundtrip after it
    // dispatches the cancellation.
    #[cfg(feature = "clipboard")]
    retired_source: Cell<Ptr>,
    #[cfg(feature = "clipboard")]
    retired_payload: RefCell<super::clipboard::Payload>,
    // Incomplete delivery of the transfer a paste is reading,
    // keyed to that transfer's pipe so another client's short
    // read of the same source cannot reject a complete paste.
    #[cfg(feature = "clipboard")]
    clipboard_serve_failures: std::sync::Arc<super::clipboard::ServeFailures>,
    pending_size: Cell<[i32; 2]>,
    logical: Cell<[i32; 2]>,
    pixels: Cell<[i32; 2]>,
    scale120: Cell<Scale120>,
    fractional_active: Cell<bool>,
    outputs: RefCell<Outputs>,
    output_mode: Cell<OutputMode>,
    ready: Cell<bool>,
    close: Cell<bool>,
    space: Cell<bool>,
    dirty: Cell<bool>,
    failed: Cell<bool>,
    #[cfg(feature = "input")]
    input: RefCell<InputTracker>,
}

fn pixel_size(logical: [i32; 2], scale120: u64) -> [i32; 2] {
    [
        pixel_dimension(logical[0], scale120, 120),
        pixel_dimension(logical[1], scale120, 120),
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

    #[cfg(feature = "ime")]
    fn refresh_caret(&self) {
        if self.text_input_focused.get() && self.input.borrow().ime.is_some() {
            update_text_input(self, TextInputUpdate::MoveCaret);
        }
    }

    /// Take effect the state from the latest toplevel configure.
    /// The caller is the matching surface configure handler, so
    /// callers only observe the state on the redraw that the
    /// configure pair raises.
    fn apply_configure_state(&self) {
        self.window_state.set(self.pending_window_state.get());
    }

    fn set_scale120(&self, scale120: u64) -> bool {
        let scale = Scale120(scale120);
        if self.scale120.get() == scale {
            return false;
        }
        #[cfg(feature = "input")]
        let axis_factors =
            |scale120| map_position([1., 1.], self.logical.get(), self.pixels.get(), scale120);
        #[cfg(feature = "input")]
        let old_factors = axis_factors(self.scale120.get().0);
        self.scale120.set(scale);
        self.pixels.set(pixel_size(self.logical.get(), scale120));
        #[cfg(feature = "input")]
        {
            // Events queued before this change carry old-scale
            // buffer pixels. Rescale them so every queued event
            // means the same logical point at the new scale.
            let new_factors = axis_factors(scale120);
            let factor = [
                new_factors[0] / old_factors[0],
                new_factors[1] / old_factors[1],
            ];
            if factor != [1., 1.] {
                self.input.borrow_mut().rescale_queued(factor);
                #[cfg(feature = "ime")]
                self.refresh_caret();
            }
        }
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

    fn output_fallback(&self) -> bool {
        matches!(self.output_mode.get(), OutputMode::Fallback)
    }

    /// Record one output global without binding it yet. Returns the
    /// slot index when the caller must bind it now, which is only the
    /// case after the fallback decision. Before the decision the
    /// caller binds recorded outputs, and after a negative decision
    /// outputs stay unbound for the life of the connection.
    fn note_output(&self, name: u32, version: u32) -> Option<usize> {
        if matches!(self.output_mode.get(), OutputMode::NoFallback) {
            return None;
        }
        let (idx, bind_now) = {
            let mut outputs = self.outputs.borrow_mut();
            if outputs
                .slots
                .iter()
                .any(|slot| slot.present && slot.name == name)
            {
                return None;
            }
            let idx = outputs.slots.iter().position(|slot| !slot.present)?;
            outputs.slots[idx] = OutputSlot {
                present: true,
                proxy: null_mut(),
                name,
                version,
                scale: 1,
            };
            (idx, self.output_fallback())
        };
        bind_now.then_some(idx)
    }

    fn pending_output(&self, idx: usize) -> Option<(u32, u32)> {
        let slot = self.outputs.borrow().slots[idx];
        (slot.present && slot.proxy.is_null()).then_some((slot.name, slot.version))
    }

    // SAFETY: The proxy must be newly bound on this connection, or null
    // on a failed bind. State outlives every attached dispatcher.
    unsafe fn watch_output(&self, idx: usize, proxy: Ptr) {
        self.outputs.borrow_mut().slots[idx].proxy = proxy;
        if proxy.is_null()
            || unsafe {
                wl_proxy_add_dispatcher(proxy, event, std::ptr::from_ref(self).cast(), null_mut())
            } != 0
        {
            self.failed.set(true);
        }
    }

    fn output_index(&self, proxy: Ptr) -> Option<usize> {
        if proxy.is_null() {
            return None;
        }
        self.outputs
            .borrow()
            .slots
            .iter()
            .position(|slot| slot.present && !slot.proxy.is_null() && slot.proxy == proxy)
    }

    /// Apply one legacy output scale factor. Returns the factor when
    /// the caller must send `wl_surface.set_buffer_scale`.
    fn apply_output_scale(&self, factor: i32) -> Option<i32> {
        if factor <= 0 || !self.output_fallback() || self.fractional_active.get() {
            return None;
        }
        self.set_scale120(factor as u64 * 120).then_some(factor)
    }

    fn output_crossing(&self, proxy: Ptr, entering: bool) -> Option<i32> {
        if !self.output_fallback() {
            return None;
        }
        let effective = {
            let idx = self.output_index(proxy)?;
            let mut outputs = self.outputs.borrow_mut();
            if entering {
                outputs.enter(idx);
            } else {
                outputs.leave(idx);
            }
            outputs.effective_scale()?
        };
        self.apply_output_scale(effective)
    }

    fn output_scale_changed(&self, idx: usize, factor: i32) -> Option<i32> {
        if !self.output_fallback() || factor <= 0 {
            return None;
        }
        let effective = {
            let mut outputs = self.outputs.borrow_mut();
            let slot = outputs.slots.get_mut(idx)?;
            if !slot.present {
                return None;
            }
            slot.scale = factor;
            let is_effective =
                outputs.entered_len > 0 && outputs.entered[outputs.entered_len - 1] as usize == idx;
            is_effective.then_some(factor)
        };
        effective.and_then(|factor| self.apply_output_scale(factor))
    }

    /// Forget one output global. Returns its proxy for the caller to
    /// destroy, and a scale factor when the replacement output under
    /// the surface changes the effective scale.
    fn remove_output(&self, name: u32) -> (Option<Ptr>, Option<i32>) {
        let (proxy, effective) = {
            let mut outputs = self.outputs.borrow_mut();
            let Some(idx) = outputs
                .slots
                .iter()
                .position(|slot| slot.present && slot.name == name)
            else {
                return (None, None);
            };
            let slot = std::mem::take(&mut outputs.slots[idx]);
            outputs.leave(idx);
            (
                (!slot.proxy.is_null()).then_some(slot.proxy),
                outputs.effective_scale(),
            )
        };
        let factor = effective.and_then(|factor| self.apply_output_scale(factor));
        (proxy, factor)
    }

    escape_pressed_method!();

    /// Send the stored cursor shape with the latest pointer serial.
    /// A zero serial means no enter or button event has supplied
    /// one yet, and the request waits for the next such event.
    ///
    /// # Safety
    /// Any proxy marshaled here is owned by this connection and the
    /// caller runs on the dispatching thread.
    #[cfg(feature = "input")]
    unsafe fn apply_cursor(&self) {
        let serial = self.pointer_serial.get();
        if serial == 0 {
            return;
        }
        let shape = self.cursor_shape.get();
        let device = self.cursor_device.get();
        // SAFETY: The caller contract covers every proxy used below.
        unsafe {
            match (wayland_cursor_shape(shape), device.is_null()) {
                (Some(value), false) => {
                    // Null interface for the same reason as in
                    // update_text_input. This request
                    // constructs nothing.
                    wl_proxy_marshal_flags(device, 1, null(), 1, 0, serial, value);
                }
                (None, _) => {
                    let pointer = self.pointer.get();
                    if !pointer.is_null() {
                        marshal!(pointer, 0, 1, serial, null_mut::<c_void>(), 0, 0);
                    }
                }
                (Some(_), true) => {}
            }
        }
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
    sync_input_dirty_method!();
}

// SAFETY contract shared by the helpers below: they run only on the
// dispatching thread, with proxies owned by this connection and a State
// that outlives them. Argument pointers and layouts are the layouts
// libwayland passes to the dispatcher, checked against the installed
// wayland-client-protocol.h and the fractional scale protocol XML.

/// Marshal one new-id request, watch the returned proxy in `slot`, and
/// return it. With `surface`, the surface proxy is the trailing new-id
/// argument the fractional, viewport, and xdg binds take.
///
/// # Safety
/// `src` must be a live proxy or display on this connection, `iface` an
/// immutable protocol descriptor, and `surface` this connection's surface
/// when present. The state must outlive the proxies it watches.
unsafe fn bind_new(
    s: &State,
    slot: &Cell<Ptr>,
    src: Ptr,
    opcode: u32,
    iface: &Interface,
    version: u32,
    surface: Option<Ptr>,
) -> Ptr {
    // SAFETY: The caller contract above covers every argument. The
    // trailing argument list matches the new-id request shape. The
    // proxy belongs to this connection and the dispatcher is
    // registered on it.
    unsafe {
        let proxy = match surface {
            Some(surface) => wl_proxy_marshal_flags(
                src,
                opcode,
                iface,
                version,
                0,
                null_mut::<c_void>(),
                surface,
            ),
            None => wl_proxy_marshal_flags(src, opcode, iface, version, 0, null_mut::<c_void>()),
        };
        s.watch(slot, proxy);
        proxy
    }
}

/// Marshal a registry bind for one global and return the proxy.
///
/// # Safety
/// `registry` must be this connection's `wl_registry` proxy and
/// `iface` an immutable protocol descriptor.
unsafe fn bind_global(registry: Ptr, iface: &Interface, version: u32, name: u32) -> Ptr {
    unsafe {
        wl_proxy_marshal_flags(
            registry,
            0,
            iface,
            version,
            0,
            name,
            iface.name,
            version,
            null_mut::<c_void>(),
        )
    }
}

/// Version to bind an interface at. The advertised version wins
/// unless the descriptor this build marshals with is older. Seat
/// devices bind at the seat version through the same cap, so a
/// compositor advertising a newer seat never sees version 1
/// pointer or keyboard objects from this client.
fn capped_bind_version(advertised: u32, descriptor_version: i32) -> u32 {
    advertised.clamp(1, descriptor_version.max(1) as u32)
}

/// Binds pointer and keyboard objects for the reported seat
/// capabilities. Keyboard binding and the Space and Escape actions
/// are common to both builds; pointer binding and focus loss on a
/// removed capability exist only with the `input` feature.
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
                    let version =
                        capped_bind_version(s.seat_version.get(), wl_pointer_interface.version);
                    bind_new(
                        s,
                        &s.pointer,
                        object,
                        0,
                        &wl_pointer_interface,
                        version,
                        None,
                    );
                    maybe_create_cursor_device(s);
                    #[cfg(feature = "gestures")]
                    s.gestures.bind(s);
                }
            } else if !s.pointer.get().is_null() {
                #[cfg(feature = "gestures")]
                s.gestures.clear(s);
                s.input.borrow_mut().lose_pointer();
                let device = s.cursor_device.replace(null_mut());
                if !device.is_null() {
                    wl_proxy_destroy(device);
                }
                wl_proxy_destroy(s.pointer.replace(null_mut()));
            }
        }
        if capabilities & 2 != 0 && s.keyboard.get().is_null() {
            let version = capped_bind_version(s.seat_version.get(), wl_keyboard_interface.version);
            bind_new(
                s,
                &s.keyboard,
                object,
                1,
                &wl_keyboard_interface,
                version,
                None,
            );
        }
        #[cfg(feature = "input")]
        if capabilities & 2 == 0 && !s.keyboard.get().is_null() {
            s.input.borrow_mut().lose_keyboard();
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
                s.pointer_serial.set((*args).uint);
                s.input
                    .borrow_mut()
                    .enter_pointer(s.surface_point([(*args.add(2)).fixed, (*args.add(3)).fixed]));
                // The cursor device and pointer belong to this
                // connection on the dispatching thread.
                s.apply_cursor();
            }
            1 if (*args.add(1)).object == s.surface.get() => {
                s.input.borrow_mut().lose_pointer();
            }
            2 if s.input.borrow().pointer_focused() => {
                s.input.borrow_mut().queue(InputEvent::PointerMotion {
                    position: s.surface_point([(*args.add(1)).fixed, (*args.add(2)).fixed]),
                });
            }
            3 if s.input.borrow().pointer_focused() => {
                // The press serial is what a move, resize or
                // window menu request must present to match it.
                if (*args.add(3)).uint == 1 {
                    s.drag_serial.set((*args).uint);
                }
                let button = (*args.add(2)).uint;
                match (*args.add(3)).uint {
                    1 => {
                        s.input.borrow_mut().press_button_event(button);
                    }
                    0 => {
                        s.input.borrow_mut().release_button(button);
                    }
                    _ => {}
                }
            }
            4 if s.input.borrow().pointer_focused() => {
                let axis = PointerAxis((*args.add(1)).uint);
                let logical = s.logical.get();
                let pixels = s.pixels.get();
                let dim = match axis {
                    PointerAxis::HORIZONTAL => 0,
                    _ => 1,
                };
                s.input.borrow_mut().queue(InputEvent::PointerAxis {
                    axis,
                    value: fixed((*args.add(2)).fixed)
                        * axis_factor(logical[dim], pixels[dim], s.scale120.get().0),
                });
            }
            _ => {}
        }
    }
}

#[cfg(feature = "input")]
mod keymap {
    use super::*;

    unsafe extern "C" {
        // dlopen and dlsym come from libc on current glibc and musl.
        fn dlopen(filename: *const c_char, flags: i32) -> Ptr;
        fn dlsym(handle: Ptr, symbol: *const c_char) -> Ptr;
    }

    /// Entry points resolved once from the system keymap library.
    #[derive(Clone, Copy)]
    struct XkbFns {
        context_new: unsafe extern "C" fn(u32) -> Ptr,
        context_unref: unsafe extern "C" fn(Ptr),
        keymap_new_from_string: unsafe extern "C" fn(Ptr, *const c_char, u32, u32) -> Ptr,
        keymap_unref: unsafe extern "C" fn(Ptr),
        state_new: unsafe extern "C" fn(Ptr) -> Ptr,
        state_unref: unsafe extern "C" fn(Ptr),
        state_update_mask: unsafe extern "C" fn(Ptr, u32, u32, u32, u32, u32, u32),
        state_key_get_utf32: unsafe extern "C" fn(Ptr, u32) -> u32,
        state_key_get_utf8: unsafe extern "C" fn(Ptr, u32, *mut c_char, usize) -> i32,
        state_key_get_one_sym: unsafe extern "C" fn(Ptr, u32) -> u32,
        state_mod_name_is_active: unsafe extern "C" fn(Ptr, *const c_char, u32) -> i32,
    }

    static XKB_FNS: std::sync::OnceLock<Option<XkbFns>> = std::sync::OnceLock::new();

    /// Resolve the keymap library entry points, or none when it is
    /// absent: key events still flow and text arrives only from the
    /// input method, losing typing without losing the window.
    ///
    /// # Safety
    /// Called once through the `OnceLock` on the first keymap.
    #[allow(clippy::missing_transmute_annotations)]
    unsafe fn load_xkb_fns() -> Option<XkbFns> {
        // SAFETY: Static names, immediate binding; a successful
        // handle is leaked so the pointers outlive keymap states.
        unsafe {
            let mut handle = dlopen(c"libxkbcommon.so.0".as_ptr(), 2);
            if handle.is_null() {
                handle = dlopen(c"libxkbcommon.so".as_ptr(), 2);
            }
            if handle.is_null() {
                return None;
            }
            // The field types in XkbFns pin each transmute target,
            // so the symbol name alone identifies the entry point.
            macro_rules! resolve {
                ($name:literal) => {{
                    let ptr = dlsym(handle, $name.as_ptr().cast());
                    (!ptr.is_null()).then(|| std::mem::transmute::<Ptr, _>(ptr))?
                }};
            }
            Some(XkbFns {
                context_new: resolve!(c"xkb_context_new"),
                context_unref: resolve!(c"xkb_context_unref"),
                keymap_new_from_string: resolve!(c"xkb_keymap_new_from_string"),
                keymap_unref: resolve!(c"xkb_keymap_unref"),
                state_new: resolve!(c"xkb_state_new"),
                state_unref: resolve!(c"xkb_state_unref"),
                state_update_mask: resolve!(c"xkb_state_update_mask"),
                state_key_get_utf32: resolve!(c"xkb_state_key_get_utf32"),
                state_key_get_utf8: resolve!(c"xkb_state_key_get_utf8"),
                state_key_get_one_sym: resolve!(c"xkb_state_key_get_one_sym"),
                state_mod_name_is_active: resolve!(c"xkb_state_mod_name_is_active"),
            })
        }
    }

    /// The scalars one key press produced. Sixteen scalars cover the
    /// multi-character strings rare keys emit while staying a stack
    /// value with no allocation on the dispatch path.
    #[derive(Clone, Copy, Default)]
    struct SynthText {
        chars: [char; 16],
        len: usize,
    }

    impl SynthText {
        fn push(&mut self, ch: char) {
            if self.len < self.chars.len()
                && !(ch.is_control() && !matches!(ch, '\r' | '\n' | '\t'))
            {
                self.chars[self.len] = ch;
                self.len += 1;
            }
        }

        fn matches(&self, text: &str) -> bool {
            self.len > 0 && text.chars().eq(self.chars[..self.len].iter().copied())
        }

        /// Push one character, composing it with a pending dead key
        /// when there is one. A pair that does not compose keeps the
        /// dead key's spacing form ahead of the character.
        fn push_with_dead(&mut self, dead: Option<u32>, ch: char) {
            if let Some(composed) = dead.and_then(|dead| compose_dead(dead, ch)) {
                self.push(composed);
                return;
            }
            if let Some(spacing) = dead.and_then(spacing_dead) {
                self.push(spacing);
            }
            self.push(ch);
        }
    }

    /// Dead keysyms with their spacing form and the base and
    /// composed letters they pair, in the same order.
    const DEAD_KEYS: &[(u32, Option<char>, &str, &str)] = &[
        (0xfe50, Some('`'), "aeiou", "àèìòù"),
        (0xfe51, Some('´'), "aceilnorsuyz", "áćéíĺńóŕśúýź"),
        (0xfe52, Some('^'), "aeiouy", "âêîôûŷ"),
        (0xfe53, Some('˜'), "ainou", "ãĩñõũ"),
        (0xfe54, Some('¯'), "aeiouy", "āēīōūȳ"),
        (0xfe55, Some('˘'), "aegiou", "ăĕğĭŏŭ"),
        (0xfe56, Some('˙'), "cegz", "ċėġż"),
        (0xfe57, Some('¨'), "aeiouy", "äëïöüÿ"),
        (0xfe58, Some('˚'), "au", "åů"),
        (0xfe59, Some('˝'), "ou", "őű"),
        (0xfe5a, Some('ˇ'), "cdelnrstz", "čďěľňřšťž"),
        (0xfe5b, Some('¸'), "cgklnrst", "çģķļņŗşţ"),
        (0xfe5c, Some('˛'), "aeiou", "ąęįǫų"),
        (0xfe63, None, "dho", "đħø"),
        (0xfe60, None, "adeiostuy", "ạḍẹịọṣṭụỵ"),
        (0xfe66, None, "aeiou", "ȁȅȉȍȕ"),
        (0xfe6d, None, "aeiou", "ȃȇȋȏȗ"),
        (0xfe90, Some('_'), "", ""),
    ];
    /// Modifier keysyms whose press alone must not cancel a pending
    /// dead-key composition: users press Shift after the dead key to
    /// uppercase the accented letter that follows.
    fn is_modifier_sym(sym: u32) -> bool {
        // ISO_Level3_Shift, ISO_Level5_Shift, Num_Lock, and the
        // contiguous Shift_L..Hyper_R block.
        matches!(sym, 0xfe03 | 0xfe11 | 0xff7f | 0xffe1..=0xffee)
    }

    fn is_dead_sym(sym: u32) -> bool {
        matches!(sym, 0xfe50..=0xfe6f | 0xfe80..=0xfe8e | 0xfe90..=0xfe93)
    }

    fn spacing_dead(dead: u32) -> Option<char> {
        DEAD_KEYS
            .iter()
            .find(|&&(sym, ..)| sym == dead)
            .and_then(|&(_, spacing, ..)| spacing)
    }

    /// Compose one dead keysym with the following character over the
    /// Latin letters the common layouts accent. Uppercase input keeps
    /// the composed letter uppercase when that stays one scalar.
    fn compose_dead(dead: u32, base: char) -> Option<char> {
        if base == ' ' {
            return spacing_dead(dead);
        }
        let mut iter = base.to_lowercase();
        let lower = iter.next()?;
        if iter.next().is_some() {
            return None;
        }
        let &(_, _, bases, composed) = DEAD_KEYS.iter().find(|&&(sym, ..)| sym == dead)?;
        let composed = bases
            .chars()
            .position(|candidate| candidate == lower)
            .and_then(|index| composed.chars().nth(index))?;
        if base.is_uppercase() {
            let mut upper = composed.to_uppercase();
            if let Some(first) = upper.next()
                && upper.next().is_none()
            {
                return Some(first);
            }
        }
        Some(composed)
    }

    /// Client keymap state fed by the compositor keymap and masks.
    /// The library owns groups, levels, capitalization and LevelThree;
    /// dead keys produce no scalar there, so composing them stays here.
    pub(super) struct KeymapState {
        fns: XkbFns,
        context: Ptr,
        keymap: Ptr,
        state: Ptr,
        pending_dead: Option<u32>,
        dead_held: Option<u32>,
        pending_synth: SynthText,
        ime_commits: bool,
    }

    impl KeymapState {
        /// Build from a format-1 keymap string. Malformed input
        /// yields none, keeping key events without text.
        pub(super) fn new(text: &[u8]) -> Option<Self> {
            let fns = (*XKB_FNS.get_or_init(|| unsafe { load_xkb_fns() }))?;
            let text = std::ffi::CString::new(text).ok()?;
            // SAFETY: Pointers come from these constructors; a partial
            // value drops through Drop, whose unrefs accept null. The
            // library handle behind the pointers is never closed.
            let mut keys = Self {
                fns,
                context: null_mut(),
                keymap: null_mut(),
                state: null_mut(),
                pending_dead: None,
                dead_held: None,
                pending_synth: SynthText::default(),
                ime_commits: false,
            };
            unsafe {
                keys.context = (fns.context_new)(0);
                if !keys.context.is_null() {
                    keys.keymap = (fns.keymap_new_from_string)(keys.context, text.as_ptr(), 1, 0);
                }
                if !keys.keymap.is_null() {
                    keys.state = (fns.state_new)(keys.keymap);
                }
            }
            (!keys.state.is_null()).then_some(keys)
        }

        pub(super) fn update_mask(
            &mut self,
            depressed: u32,
            latched: u32,
            locked: u32,
            group: u32,
        ) {
            // SAFETY: The state pointer comes from this type's own
            // construction and outlives every call here. The protocol
            // group is already the effective layout, so it goes in
            // as the locked component alone. Repeating it in all
            // three slots would sum the components and select a
            // different layout on multi-group keymaps.
            unsafe {
                (self.fns.state_update_mask)(self.state, depressed, latched, locked, 0, 0, group)
            };
        }

        fn pressed_sym(&self, evdev: u32) -> u32 {
            let Some(keycode) = evdev.checked_add(8) else {
                return 0;
            };
            // SAFETY: The state pointer is owned by this value.
            unsafe { (self.fns.state_key_get_one_sym)(self.state, keycode) }
        }

        pub(super) fn release(&mut self, evdev: u32) {
            let _ = self.dead_held.take_if(|held| *held == evdev);
        }

        fn mod_active(&self, name: &CStr) -> bool {
            // SAFETY: The state pointer is owned by this value and the
            // name is a static string. Component 8 is the effective
            // mask, depressed, latched and locked combined.
            unsafe { (self.fns.state_mod_name_is_active)(self.state, name.as_ptr(), 8) == 1 }
        }

        /// Whether the effective modifiers turn this press into a
        /// chord instead of typing. AltGr reaches its level through
        /// Mod3 or the LevelThree virtual modifier, never Mod1, so
        /// Mod1 stays Alt here.
        fn chord_active(&self) -> bool {
            self.mod_active(c"Control") || self.mod_active(c"Mod1") || self.mod_active(c"Mod4")
        }

        /// Drop a commit repeating what the last translated press
        /// queued, and report whether it did. Any other commit ends
        /// client translation for this focus: an input method that
        /// commits once owns the text from then on.
        pub(super) fn absorb_commit(&mut self, committed: &str) -> bool {
            if committed.is_empty() {
                return false;
            }
            let duplicate = self.pending_synth.matches(committed);
            self.pending_synth = SynthText::default();
            self.ime_commits = true;
            duplicate
        }

        /// Translate one press or repeat by evdev code. The library
        /// reads the state fed by modifier events, which the protocol
        /// sends after the key that changed them, so a letter press
        /// already sees held Shift and locked Caps.
        fn translate(&mut self, evdev: u32, repeat: bool) -> SynthText {
            let mut out = SynthText::default();
            let Some(keycode) = evdev.checked_add(8) else {
                return out;
            };
            let sym = self.pressed_sym(evdev);
            // SAFETY: The state pointer is owned by this value. The
            // library only reads its own state and keymap through it.
            unsafe {
                if is_dead_sym(sym) {
                    // An autorepeat of the *held* dead key must not
                    // flush its spacing form. A fresh press after
                    // release is a different signal and resolves it.
                    if repeat && self.pending_dead == Some(sym) && self.dead_held == Some(evdev) {
                        return out;
                    }
                    if let Some(previous) = self.pending_dead.take()
                        && let Some(spacing) = spacing_dead(previous)
                    {
                        out.push(spacing);
                    }
                    self.pending_dead = Some(sym);
                    self.dead_held = Some(evdev);
                    return out;
                }
                let code = (self.fns.state_key_get_utf32)(self.state, keycode);
                if code != 0
                    && let Some(ch) = char::from_u32(code)
                {
                    out.push_with_dead(self.pending_dead.take(), ch);
                    return out;
                }
                if code == 0 {
                    // Keys that yield several keysyms report no single
                    // scalar above. Their UTF-8 form still carries the
                    // text, which the single-scalar call cannot.
                    let mut buffer = [0u8; 24];
                    let count = (self.fns.state_key_get_utf8)(
                        self.state,
                        keycode,
                        buffer.as_mut_ptr().cast(),
                        buffer.len(),
                    );
                    if count > 0
                        && let Ok(text) =
                            std::str::from_utf8(&buffer[..(count as usize).min(buffer.len())])
                    {
                        let mut pending = self.pending_dead.take();
                        for ch in text.chars() {
                            out.push_with_dead(pending.take(), ch);
                        }
                        return out;
                    }
                }
            }
            // A press with no text cancels a pending dead key, the
            // same way abandoning a composition does. Modifier-only
            // presses keep it, so Shift can still uppercase the
            // accented letter that follows the dead key.
            self.pending_dead = self.pending_dead.filter(|_| is_modifier_sym(sym));
            out
        }
    }

    impl Drop for KeymapState {
        fn drop(&mut self) {
            // SAFETY: Constructor pointers, released once innermost
            // first; the unrefs accept null from partial construction.
            unsafe {
                (self.fns.state_unref)(self.state);
                (self.fns.keymap_unref)(self.keymap);
                (self.fns.context_unref)(self.context);
            }
        }
    }

    /// Queue one translated press's text, unless an input method owns
    /// text for this focus or the press is a chord. The scalars stay
    /// recorded so a matching `commit_string` is dropped, not doubled.
    pub(super) fn synthesize_key_text(s: &State, evdev: u32, repeat: bool) {
        #[cfg(feature = "ime")]
        if s.composition.borrow().active() {
            return;
        }
        let text = {
            let mut keys = s.keys.borrow_mut();
            let Some(keys) = keys.as_mut() else {
                return;
            };
            if keys.ime_commits || keys.chord_active() {
                if !keys.ime_commits && !is_modifier_sym(keys.pressed_sym(evdev)) {
                    keys.pending_dead = None;
                }
                keys.pending_synth = SynthText::default();
                return;
            }
            let text = keys.translate(evdev, repeat);
            keys.pending_synth = text;
            text
        };
        for &ch in &text.chars[..text.len] {
            s.input.borrow_mut().queue_text(ch);
        }
    }

    /// Forget per-focus translation state at a keyboard enter or
    /// leave boundary.
    pub(super) fn reset_key_session(s: &State) {
        #[cfg(feature = "ime")]
        s.composition.borrow_mut().cancel(&mut s.input.borrow_mut());
        if let Some(keys) = s.keys.borrow_mut().as_mut() {
            keys.pending_dead = None;
            keys.dead_held = None;
            keys.pending_synth = SynthText::default();
            keys.ime_commits = false;
        }
    }

    /// Read a keymap fd with a hard bound. Compositor dumps run to
    /// tens of kilobytes. Anything past the bound is rejected whole
    /// rather than allocated against, because the fd contents are
    /// compositor input, not a trusted local file.
    pub(super) fn read_keymap(fd: OwnedFd, size: u32) -> Option<Vec<u8>> {
        use std::io::{Read, Seek, SeekFrom};
        const MAX_KEYMAP: u64 = 1 << 20;
        let mut file = std::fs::File::from(fd);
        if size as u64 > MAX_KEYMAP {
            return None;
        }
        // The compositor writes the keymap into the fd and may leave
        // its offset at the end, where a plain read returns nothing
        // and the library rejects the empty string. Readers are
        // expected to map or seek the fd, so rewind first. A pipe
        // cannot seek, and its bytes are already at the read end, so
        // a failed seek just falls through to reading in place.
        let _ = file.seek(SeekFrom::Start(0));
        // Read exactly the announced length when there is one. The
        // dump may carry NUL padding inside that length, which the
        // trim below drops before the string reaches the library.
        let limit = if size > 0 {
            u64::from(size)
        } else {
            MAX_KEYMAP + 1
        };
        let mut text = Vec::with_capacity((size as usize).min(1 << 16));
        file.take(limit).read_to_end(&mut text).ok()?;
        if text.len() as u64 > MAX_KEYMAP {
            return None;
        }
        while text.pop_if(|byte| *byte == 0).is_some() {}
        Some(text)
    }
}

#[cfg(feature = "input")]
use keymap::{KeymapState, read_keymap, reset_key_session, synthesize_key_text};

/// Handles one `wl_keyboard` event. Keymap fds close in both builds;
/// a fresh Escape closes per the window policy and Space sets the
/// legacy flag. Focus tracking, seeding and queued keys need `input`.
///
/// # Safety
/// `args` must point to the v1 argument array libwayland built for a
/// `wl_keyboard` event with opcode `op`, and `s` must be the owning state.
unsafe fn keyboard_event(s: &State, op: u32, args: *const Argument) {
    unsafe {
        match op {
            0 if (*args.add(1)).int >= 0 => {
                // SAFETY: The fd arrived owned by this event; the
                // guard closes it on every path that does not hand
                // it to read_keymap.
                let _fd = OwnedFd::from_raw_fd((*args.add(1)).int);
                #[cfg(feature = "input")]
                {
                    *s.keys.borrow_mut() = if (*args).uint == 1 {
                        read_keymap(_fd, (*args.add(2)).uint)
                            .and_then(|text| KeymapState::new(&text))
                    } else {
                        None
                    };
                }
            }
            #[cfg(feature = "input")]
            1 if (*args.add(1)).object == s.surface.get() => {
                s.drag_serial.set((*args).uint);
                // Seed held keys from the array of keys down at focus time.
                // libwayland owns the array only for this call. The tracker
                // queues a counted Reset when distinct keys overflow the
                // held set. Focus reports a snapshot, so seeding must not
                // replay presses, which would trigger actions such as
                // Delete when switching windows.
                let keys = (*args.add(2)).array;
                let total = if keys.is_null() {
                    0
                } else {
                    (*keys).size / size_of::<u32>()
                };
                let data = if keys.is_null() {
                    null()
                } else {
                    (*keys).data.cast::<u32>()
                };
                let held: &[u32] = if total == 0 || data.is_null() {
                    &[]
                } else {
                    // SAFETY: size and data describe total u32 values
                    // allocated by libwayland for this event.
                    std::slice::from_raw_parts(data, total)
                };
                s.input.borrow_mut().seed_keyboard(held.iter().copied());
                reset_key_session(s);
                // The manager and seat proxies, when present, belong
                // to this connection on this thread. Enabling waits
                // for the text input enter event below.
                maybe_create_text_input(s);
            }
            #[cfg(feature = "input")]
            2 if (*args.add(1)).object == s.surface.get() => {
                s.input.borrow_mut().lose_keyboard();
                reset_key_session(s);
            }
            #[cfg(feature = "input")]
            4 => {
                if let Some(keys) = s.keys.borrow_mut().as_mut() {
                    keys.update_mask(
                        (*args.add(1)).uint,
                        (*args.add(2)).uint,
                        (*args.add(3)).uint,
                        (*args.add(4)).uint,
                    );
                }
            }
            3 => {
                #[cfg(feature = "input")]
                if !s.input.borrow().keyboard_focused() {
                    return;
                }
                let code = (*args.add(2)).uint;
                let action = (*args.add(3)).uint;
                // A fresh press is a user action a move, resize
                // or window menu request can answer. Its serial
                // replaces the focus-entry and pointer serials.
                #[cfg(feature = "input")]
                if action == 1 {
                    s.drag_serial.set((*args).uint);
                }
                if action == 1 {
                    match code {
                        1 => s.escape_pressed(),
                        57 => s.space.set(true),
                        _ => {}
                    }
                }
                #[cfg(feature = "input")]
                match action {
                    1 | 2 => {
                        s.input.borrow_mut().press_key_event(code);
                        synthesize_key_text(s, code, action == 2);
                    }
                    0 => {
                        s.input.borrow_mut().release_key(code);
                        if let Some(keys) = s.keys.borrow_mut().as_mut() {
                            keys.release(code);
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

/// Send one pending `wl_surface.set_buffer_scale` request, opcode 8
/// since compositor version 3.
///
/// # Safety
/// `s` must own a live surface proxy on this connection, or no surface.
unsafe fn marshal_buffer_scale(s: &State, factor: i32) {
    if s.compositor_version.get() >= 3 && !s.surface.get().is_null() {
        // SAFETY: The surface proxy belongs to this connection.
        unsafe { marshal!(s.surface.get(), 8, s.compositor_version.get(), factor) };
    }
}

/// Create the text input object once manager and seat both exist,
/// in either advertisement order. Enabling waits for its enter event.
///
/// # Safety
/// The manager and seat proxies, when present, belong to this
/// connection and the caller dispatches on its owning thread.
#[cfg(feature = "input")]
unsafe fn maybe_create_text_input(s: &State) {
    if !s.text_input.get().is_null()
        || s.text_input_manager.get().is_null()
        || s.seat.get().is_null()
    {
        return;
    }
    let version = s.text_input_version.get().clamp(1, 2);
    // SAFETY: The caller contract covers the manager and seat.
    unsafe {
        bind_new(
            s,
            &s.text_input,
            s.text_input_manager.get(),
            1,
            &TEXT_INPUT,
            version,
            Some(s.seat.get()),
        );
    }
}

/// Create the cursor-shape device for the live pointer once both
/// its manager and the pointer exist.
///
/// # Safety
/// The manager and pointer proxies, when present, belong to this
/// connection and the caller dispatches on its owning thread.
#[cfg(feature = "input")]
unsafe fn maybe_create_cursor_device(s: &State) {
    if !s.cursor_device.get().is_null()
        || s.cursor_manager.get().is_null()
        || s.pointer.get().is_null()
    {
        return;
    }
    // SAFETY: The caller contract covers the manager and pointer.
    unsafe {
        bind_new(
            s,
            &s.cursor_device,
            s.cursor_manager.get(),
            1,
            &CURSOR_DEVICE,
            1,
            Some(s.pointer.get()),
        );
        // A shape requested before the device existed applies now
        // that it can be sent.
        s.apply_cursor();
    }
}

#[cfg(feature = "input")]
enum TextInputUpdate {
    Enable,
    Disable,
    #[cfg(feature = "ime")]
    MoveCaret,
}

#[cfg(feature = "input")]
fn update_text_input(s: &State, update: TextInputUpdate) {
    let proxy = s.text_input.get();
    if proxy.is_null() {
        return;
    }
    let version = s.text_input_version.get().clamp(1, 2);
    // SAFETY: The connection owns this proxy. These requests create no
    // objects and apply together on commit.
    unsafe {
        match update {
            TextInputUpdate::Enable => {
                wl_proxy_marshal_flags(proxy, 1, null(), version, 0);
            }
            TextInputUpdate::Disable => {
                wl_proxy_marshal_flags(proxy, 2, null(), version, 0);
            }
            #[cfg(feature = "ime")]
            TextInputUpdate::MoveCaret => {}
        }
        #[cfg(feature = "ime")]
        if !matches!(update, TextInputUpdate::Disable)
            && let Some(rect) = s.input.borrow().ime
        {
            let [x, y, w, h] = logical_caret(s, rect);
            wl_proxy_marshal_flags(proxy, 6, null(), version, 0, x, y, w, h);
        }
        wl_proxy_marshal_flags(proxy, 7, null(), version, 0);
    }
}

/// Destroy one clipboard proxy through its destructor request
/// when the bound version has one, so the compositor releases
/// its side at once instead of at disconnect. The source and
/// offer destroy requests exist from version 1 and the device
/// `release` from version 2, but the manager `release` exists
/// only from version 4, past the version 3 this backend binds,
/// so the manager always destroys locally: sending its opcode
/// to a version 3 compositor is a protocol error that would
/// disconnect the window over a clipboard teardown.
///
/// # Safety
/// `proxy` must be a live clipboard proxy of this connection, or
/// null, and `opcode` its destructor opcode.
#[cfg(feature = "clipboard")]
unsafe fn destroy_data_proxy(proxy: Ptr, opcode: u32, version: u32, request_since: u32) {
    if proxy.is_null() {
        return;
    }
    // SAFETY: The caller contract covers the proxy. Flag 1 is
    // WL_MARSHAL_FLAG_DESTROY, which frees the local proxy after
    // sending the request.
    unsafe {
        if version >= request_since {
            wl_proxy_marshal_flags(proxy, opcode, null(), version.max(1), 1);
        } else {
            wl_proxy_destroy(proxy);
        }
    }
}

/// Watch one clipboard proxy without poisoning the connection
/// on failure: a clipboard that cannot register its dispatcher
/// reports `Error::Clipboard` on use and the window stays
/// usable, unlike a core proxy whose loss ends the session.
///
/// # Safety
/// `proxy` must be newly created on this connection, or null,
/// and the state must outlive it.
#[cfg(feature = "clipboard")]
unsafe fn watch_data(s: &State, slot: &Cell<Ptr>, proxy: Ptr) -> bool {
    // SAFETY: The caller contract covers the proxy and state.
    let watched = !proxy.is_null()
        && unsafe {
            wl_proxy_add_dispatcher(proxy, event, std::ptr::from_ref(s).cast(), null_mut())
        } == 0;
    if watched {
        slot.set(proxy);
    } else if !proxy.is_null() {
        // SAFETY: The proxy was created by this call site and
        // never stored, so destroying it here leaks nothing.
        unsafe { wl_proxy_destroy(proxy) };
    }
    watched
}

/// Create the data device once manager and seat both exist, in
/// either advertisement order.
///
/// # Safety
/// The manager and seat proxies, when present, belong to this
/// connection and the caller dispatches on its owning thread.
#[cfg(feature = "clipboard")]
unsafe fn maybe_create_data_device(s: &State) {
    if !s.data_device.get().is_null() || s.data_manager.get().is_null() || s.seat.get().is_null() {
        return;
    }
    let version = s.data_manager_version.get().clamp(1, 3);
    // SAFETY: The caller contract covers the manager and seat.
    unsafe {
        let device = wl_proxy_marshal_flags(
            s.data_manager.get(),
            1,
            &DATA_DEVICE,
            version,
            0,
            null_mut::<c_void>(),
            s.seat.get(),
        );
        watch_data(s, &s.data_device, device);
    }
}

/// Forget the current selection offer, destroying its proxy.
/// The pending and drag offers are separate objects and stay.
///
/// # Safety
/// The offer proxy, when present, belongs to this connection.
#[cfg(feature = "clipboard")]
unsafe fn clear_data_offer(s: &State) {
    s.offer_mime.set(Default::default());
    // SAFETY: The caller contract covers the offer proxy.
    unsafe {
        destroy_data_proxy(
            s.data_offer.replace(null_mut()),
            2,
            s.data_manager_version.get(),
            1,
        );
    }
}

/// Tear down every clipboard object tied to the seat: source,
/// offers and device, children first. The manager stays when
/// `keep_manager` holds, so a replacement seat gets a fresh
/// device from the same manager; losing the manager global
/// itself tears that down too. The published payload dies with
/// its source either way.
///
/// # Safety
/// Every clipboard proxy present belongs to this connection
/// and the caller dispatches on its owning thread.
#[cfg(feature = "clipboard")]
unsafe fn clear_data_device(s: &State, keep_manager: bool) {
    let version = s.data_manager_version.get();
    s.clipboard_payload.borrow_mut().clear();
    s.retired_payload.borrow_mut().clear();
    s.offer_mime.set(Default::default());
    s.pending_mime.set(Default::default());
    // SAFETY: The caller contract covers every proxy below.
    // Slots clear before destruction, so an event already
    // queued for a dying proxy matches no slot and is ignored,
    // and a repeated teardown destroys nothing twice.
    unsafe {
        destroy_data_proxy(s.data_source.replace(null_mut()), 1, version, 1);
        destroy_data_proxy(s.retired_source.replace(null_mut()), 1, version, 1);
        destroy_data_proxy(s.data_offer.replace(null_mut()), 2, version, 1);
        let pending = s.pending_offer.replace(null_mut());
        let drag = s.drag_offer.replace(null_mut());
        destroy_data_proxy(pending, 2, version, 1);
        if drag != pending {
            destroy_data_proxy(drag, 2, version, 1);
        }
        destroy_data_proxy(s.data_device.replace(null_mut()), 2, version, 2);
        if !keep_manager {
            destroy_data_proxy(s.data_manager.replace(null_mut()), 2, version, 4);
            s.data_manager_name.set(0);
            s.data_manager_version.set(0);
        }
    }
}

/// Handle one clipboard event: device, offer or source. The
/// dispatcher routes here by proxy identity, so `object` is one
/// of the clipboard slots and `op` its wire opcode.
///
/// # Safety
/// `args` must point to the argument array libwayland built for
/// this event, and `s` must be the owning state.
#[cfg(feature = "clipboard")]
unsafe fn data_event(s: &State, object: Ptr, op: u32, args: *const Argument) {
    // SAFETY: The caller contract covers the argument layouts
    // read below, one per wire signature in the descriptors.
    unsafe {
        if object == s.data_device.get() {
            match op {
                // data_offer: a new offer whose role the next
                // selection or enter event decides. It replaces
                // any unassigned predecessor, never the current
                // selection.
                0 => {
                    let offer = (*args).object;
                    let stale = s.pending_offer.replace(null_mut());
                    s.pending_mime.set(Default::default());
                    if stale != s.data_offer.get() && stale != s.drag_offer.get() {
                        destroy_data_proxy(stale, 2, s.data_manager_version.get(), 1);
                    }
                    watch_data(s, &s.pending_offer, offer);
                }
                // enter: the drag claims the pending offer. It
                // is not the selection and must not become it.
                1 => {
                    s.drag_offer.set((*args.add(4)).object);
                }
                // leave and drop end the drag. This backend
                // accepts no drag, so the offer dies here
                // instead of lingering as a stale pending one.
                2 | 4 => {
                    let drag = s.drag_offer.replace(null_mut());
                    if s.pending_offer.get() == drag {
                        s.pending_offer.set(null_mut());
                        s.pending_mime.set(Default::default());
                    }
                    if drag != s.data_offer.get() {
                        destroy_data_proxy(drag, 2, s.data_manager_version.get(), 1);
                    }
                }
                // selection: the announced offer becomes the
                // pasteable one, with the mime rank its offer
                // events already reported. Null means no
                // selection is available to this window now;
                // our own source, when alive, still owns the
                // clipboard for other windows and for the local
                // paste fallback.
                5 => {
                    let offered = (*args).object;
                    if offered.is_null() {
                        clear_data_offer(s);
                    } else if offered != s.data_offer.get() {
                        let rank = if offered == s.pending_offer.get() {
                            s.pending_offer.set(null_mut());
                            s.pending_mime.take()
                        } else {
                            Default::default()
                        };
                        clear_data_offer(s);
                        s.data_offer.set(offered);
                        s.offer_mime.set(rank);
                    }
                }
                _ => {}
            }
        } else if object == s.data_source.get() || object == s.retired_source.get() {
            // The current source serves the published payload
            // and the retired one the payload it was submitted
            // with: while a submission is unconfirmed the
            // compositor may still be selecting either, and a
            // send names the one it chose.
            let retired = object == s.retired_source.get() && object != s.data_source.get();
            match op {
                // send: serve the stored payload to the
                // request descriptor without blocking dispatch.
                // An unadvertised type gets an empty reply by
                // closing the descriptor.
                1 => {
                    let mime = (*args).string;
                    let fd = (*args.add(1)).fd;
                    let payload = if retired {
                        s.retired_payload.borrow()
                    } else {
                        s.clipboard_payload.borrow()
                    };
                    let accepted =
                        !mime.is_null() && payload.mimes().contains(&CStr::from_ptr(mime));
                    super::clipboard::serve(
                        fd,
                        if accepted { payload.bytes() } else { &[] },
                        &s.clipboard_serve_failures,
                    );
                }
                // cancelled: another selection replaced this
                // source, whether it was the current submission
                // or the retired predecessor a newer submission
                // has now displaced. The source and its payload
                // die together, so a later paste cannot
                // resurrect stale text.
                2 => {
                    if retired {
                        s.retired_payload.borrow_mut().clear();
                        destroy_data_proxy(
                            s.retired_source.replace(null_mut()),
                            1,
                            s.data_manager_version.get(),
                            1,
                        );
                    } else {
                        s.clipboard_payload.borrow_mut().clear();
                        destroy_data_proxy(
                            s.data_source.replace(null_mut()),
                            1,
                            s.data_manager_version.get(),
                            1,
                        );
                    }
                }
                _ => {}
            }
        } else {
            // An offer advertising one mime type. The rank only
            // ever improves, so a plain type listed after the
            // UTF-8 one cannot downgrade the selection.
            if op == 0 {
                let mime = (*args).string;
                if !mime.is_null() {
                    let advertised = CStr::from_ptr(mime).to_bytes();
                    if object == s.pending_offer.get() {
                        s.pending_mime.set(s.pending_mime.get().add(advertised));
                    } else if object == s.data_offer.get() {
                        s.offer_mime.set(s.offer_mime.get().add(advertised));
                    }
                }
            }
        }
    }
}

/// Bind one recorded output global that has no proxy yet.
///
/// # Safety
/// `registry` must be this connection's `wl_registry` proxy, and `idx`
/// must name a slot in `s.outputs`.
unsafe fn bind_pending_output(s: &State, registry: Ptr, idx: usize) {
    let Some((name, version)) = s.pending_output(idx) else {
        return;
    };
    let bind_version = version.clamp(1, 4);
    // SAFETY: The registry proxy belongs to this connection, and the
    // output interface descriptor is immutable static data.
    unsafe {
        let proxy = bind_global(registry, &wl_output_interface, bind_version, name);
        s.watch_output(idx, proxy);
    }
}

#[cfg(feature = "input")]
#[inline(never)]
unsafe fn seat_global_removed(s: &State, name: u32) {
    unsafe {
        if s.seat_name.get() == 0 || name != s.seat_name.get() {
            return;
        }
        s.seat_name.set(0);
        #[cfg(feature = "ime")]
        s.text_input_focused.set(false);
        #[cfg(feature = "gestures")]
        s.gestures.clear(s);
        s.input.borrow_mut().lose_pointer();
        s.input.borrow_mut().lose_keyboard();
        // The data device belongs to the seat, so it and its
        // source and offers die before the seat does. The
        // manager survives for a replacement seat.
        #[cfg(feature = "clipboard")]
        clear_data_device(s, true);
        // Children first, then the devices and the seat itself.
        for slot in [
            &s.text_input,
            &s.cursor_device,
            &s.keyboard,
            &s.pointer,
            &s.seat,
        ] {
            let proxy = slot.replace(null_mut());
            if !proxy.is_null() {
                wl_proxy_destroy(proxy);
            }
        }
    }
}

#[cfg(feature = "input")]
#[inline(never)]
unsafe fn registry_input_bound(
    s: &State,
    seat: bool,
    text_input_manager: bool,
    cursor_manager: bool,
    bind_version: u32,
) {
    unsafe {
        if !(seat || text_input_manager || cursor_manager) {
            return;
        }
        // The seat, text input manager and cursor manager can arrive
        // in any order. Creating after each relevant bind covers the
        // last arrival without binding anything twice.
        if text_input_manager {
            s.text_input_version.set(bind_version);
        }
        maybe_create_text_input(s);
        maybe_create_cursor_device(s);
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
        #[cfg(feature = "gestures")]
        if s.gestures.dispatch(s, object, op, args) {
            return 0;
        }
        #[cfg(feature = "input")]
        if object == s.pointer.get() {
            pointer_event(s, op, args);
            return 0;
        }
        #[cfg(feature = "clipboard")]
        if (!s.data_device.get().is_null() && object == s.data_device.get())
            || (!s.data_source.get().is_null() && object == s.data_source.get())
            || (!s.retired_source.get().is_null() && object == s.retired_source.get())
            || (!s.data_offer.get().is_null() && object == s.data_offer.get())
            || (!s.pending_offer.get().is_null() && object == s.pending_offer.get())
            || (!s.drag_offer.get().is_null() && object == s.drag_offer.get())
        {
            data_event(s, object, op, args);
            return 0;
        }
        #[cfg(feature = "input")]
        if !s.text_input.get().is_null() && object == s.text_input.get() {
            match op {
                0 => {
                    #[cfg(feature = "ime")]
                    s.text_input_focused.set(true);
                    update_text_input(s, TextInputUpdate::Enable);
                }
                1 => {
                    #[cfg(feature = "ime")]
                    s.text_input_focused.set(false);
                    update_text_input(s, TextInputUpdate::Disable);
                    reset_key_session(s);
                }
                #[cfg(feature = "ime")]
                2 if s.input.borrow().keyboard_focused() && s.input.borrow().ime.is_some() => {
                    let raw = (*args).string;
                    let text = if raw.is_null() {
                        ""
                    } else {
                        CStr::from_ptr(raw).to_str().unwrap_or_default()
                    };
                    let selection = match (
                        usize::try_from((*args.add(1)).int),
                        usize::try_from((*args.add(2)).int),
                    ) {
                        (Ok(a), Ok(b)) => Some([a, b]),
                        _ => None,
                    };
                    s.composition.borrow_mut().preview(text, selection);
                }
                #[cfg(feature = "ime")]
                5 if s.input.borrow().keyboard_focused() && s.input.borrow().ime.is_some() => {
                    s.composition.borrow_mut().done(&mut s.input.borrow_mut());
                }
                3 if s.input.borrow().keyboard_focused() => {
                    let text = (*args).string;
                    if !text.is_null() {
                        // SAFETY: The string belongs to this event
                        // and stays valid for the call.
                        let committed = CStr::from_ptr(text).to_str().unwrap_or_default();
                        let duplicate = s
                            .keys
                            .borrow_mut()
                            .as_mut()
                            .is_some_and(|keys| keys.absorb_commit(committed));
                        if duplicate {
                            return 0;
                        }
                        #[cfg(feature = "ime")]
                        if s.input.borrow().ime.is_some() {
                            s.composition.borrow_mut().commit(committed);
                        } else {
                            s.input.borrow_mut().commit_text(committed);
                        }
                        #[cfg(not(feature = "ime"))]
                        for scalar in committed.chars() {
                            s.input.borrow_mut().queue_text(scalar);
                        }
                    }
                }
                _ => {}
            }
            return 0;
        }
        if !s.decoration.get().is_null() && object == s.decoration.get() {
            // The compositor reports the mode it enforces. The
            // matching surface configure that follows raises the
            // redraw that observes it.
            if op == 0
                && let Some(mode) = decoration_from_wire((*args).uint)
            {
                s.decoration_effective.set(Some(mode));
            }
            return 0;
        }
        if !s.fractional_scale.get().is_null() && object == s.fractional_scale.get() {
            if op == 0 {
                s.preferred_fractional_scale((*args).uint);
            }
            return 0;
        }
        // wl_output.scale is opcode 3. Frame callbacks and input events
        // need no output lookup.
        if op == 3
            && s.output_fallback()
            && let Some(idx) = s.output_index(object)
        {
            if let Some(factor) = s.output_scale_changed(idx, (*args).int) {
                marshal_buffer_scale(s, factor);
            }
            return 0;
        }
        if !s.surface.get().is_null() && object == s.surface.get() {
            // Enter and leave at opcodes 0 and 1 drive the legacy
            // output fallback. Since version 6 the preferred scale
            // arrives at opcode 2 instead.
            if op == 0 {
                if let Some(factor) = s.output_crossing((*args).object, true) {
                    marshal_buffer_scale(s, factor);
                }
            } else if op == 1 {
                if let Some(factor) = s.output_crossing((*args).object, false) {
                    marshal_buffer_scale(s, factor);
                }
            } else if op == 2
                && let Some(factor) = s.preferred_buffer_scale((*args).int)
            {
                marshal_buffer_scale(s, factor);
            }
            return 0;
        }
        #[cfg(feature = "soft-present")]
        if op == 0 && object == s.shm.get() {
            // wl_shm.format. The direct presentation routes need
            // the byte orders that match the premultiplied
            // rasterizer layouts: ABGR8888 bytes run red first,
            // ARGB8888 bytes run blue first.
            if (*args).uint == SHM_FORMAT_ABGR8888 {
                s.shm_format.set(SHM_FORMAT_ABGR8888);
            } else if (*args).uint == SHM_FORMAT_ARGB8888 {
                s.shm_argb_advertised.set(true);
            }
            return 0;
        }
        #[cfg(feature = "soft-present")]
        if op == 0
            && let Some(slot) = (0..4).find(|&i| object == s.cpu_buffers[i].get())
        {
            s.cpu_released[slot].set(true);
            return 0;
        }
        if object == s.callback.get() {
            s.callback.set(null_mut());
            s.presented.set(false);
            s.dirty.set(true);
            wl_proxy_destroy(object);
        } else if object == s.registry.get() {
            if op == 1 {
                // global_remove. Losing the seat global ends pointer and
                // keyboard focus here, before any later event can arrive.
                #[cfg(feature = "input")]
                seat_global_removed(s, (*args).uint);
                #[cfg(feature = "gestures")]
                s.gestures.remove(s, (*args).uint);
                // Losing the data device manager ends the
                // clipboard with it, manager included.
                #[cfg(feature = "clipboard")]
                if s.data_manager_name.get() != 0 && (*args).uint == s.data_manager_name.get() {
                    clear_data_device(s, false);
                }
                let (proxy, factor) = s.remove_output((*args).uint);
                if let Some(proxy) = proxy {
                    let version = wl_proxy_get_version(proxy);
                    if version >= 3 {
                        // wl_output.release with WL_MARSHAL_FLAG_DESTROY.
                        wl_proxy_marshal_flags(proxy, 0, null(), version, 1);
                    } else {
                        wl_proxy_destroy(proxy);
                    }
                }
                if let Some(factor) = factor {
                    marshal_buffer_scale(s, factor);
                }
            } else if op == 0 {
                let name = CStr::from_ptr((*args.add(1)).string);
                let is_seat = name.to_bytes() == b"wl_seat";
                #[cfg(feature = "input")]
                let is_text_input_manager = name.to_bytes() == b"zwp_text_input_manager_v3";
                #[cfg(feature = "input")]
                let is_cursor_manager = name.to_bytes() == b"wp_cursor_shape_manager_v1";
                #[cfg(feature = "clipboard")]
                let is_data_manager = name.to_bytes() == b"wl_data_device_manager";
                let is_compositor = name.to_bytes() == b"wl_compositor";
                let is_wm = name.to_bytes() == b"xdg_wm_base";
                let is_decoration_manager = name.to_bytes() == b"zxdg_decoration_manager_v1";
                if name.to_bytes() == b"wl_output" {
                    // Outputs bind only when the legacy fallback is
                    // needed. Recording them here lets the decision
                    // after the roundtrip bind each pending output,
                    // and later outputs bind at once when it is active.
                    if let Some(idx) = s.note_output((*args).uint, (*args.add(2)).uint) {
                        bind_pending_output(s, object, idx);
                    }
                    return 0;
                }
                let advertised = (*args.add(2)).uint;
                let (slot, api, bind_version) = match name.to_bytes() {
                    b"wl_compositor" => (
                        &s.compositor,
                        &wl_compositor_interface,
                        advertised.clamp(1, 6),
                    ),
                    #[cfg(feature = "soft-present")]
                    b"wl_shm" => (&s.shm, &wl_shm_interface, 1),
                    b"xdg_wm_base" => (&s.wm, &WM, advertised.clamp(1, 6)),
                    b"wl_seat" => (
                        &s.seat,
                        &wl_seat_interface,
                        capped_bind_version(advertised, wl_seat_interface.version),
                    ),
                    b"zxdg_decoration_manager_v1" => (
                        &s.decoration_manager,
                        &DECORATION_MANAGER,
                        advertised.clamp(1, 2),
                    ),
                    b"wp_fractional_scale_manager_v1" => {
                        (&s.fractional_manager, &FRACTIONAL_MANAGER, 1)
                    }
                    b"wp_viewporter" => (&s.viewporter, &VIEWPORTER, 1),
                    #[cfg(feature = "input")]
                    b"zwp_text_input_manager_v3" => (
                        &s.text_input_manager,
                        &TEXT_INPUT_MANAGER,
                        (*args.add(2)).uint.clamp(1, 2),
                    ),
                    #[cfg(feature = "input")]
                    b"wp_cursor_shape_manager_v1" => (&s.cursor_manager, &CURSOR_MANAGER, 1),
                    #[cfg(feature = "gestures")]
                    b"zwp_pointer_gestures_v1" => (&s.gestures.manager, &gestures::MANAGER, 1),
                    #[cfg(feature = "clipboard")]
                    b"wl_data_device_manager" => {
                        (&s.data_manager, &DATA_MANAGER, advertised.clamp(1, 3))
                    }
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
                    if is_seat {
                        s.seat_version.set(bind_version);
                    }
                    if is_compositor {
                        s.compositor_version.set(bind_version);
                    }
                    if is_wm {
                        s.wm_version.set(bind_version);
                    }
                    if is_decoration_manager {
                        s.decoration_version.set(bind_version);
                    }
                    let proxy = bind_global(object, api, bind_version, (*args).uint);
                    // A clipboard manager that cannot bind must
                    // not poison the window: clipboard calls
                    // report the failure and drawing continues.
                    #[cfg(feature = "clipboard")]
                    if is_data_manager {
                        watch_data(s, slot, proxy);
                    } else {
                        s.watch(slot, proxy);
                    }
                    #[cfg(not(feature = "clipboard"))]
                    s.watch(slot, proxy);
                    #[cfg(feature = "input")]
                    registry_input_bound(
                        s,
                        is_seat,
                        is_text_input_manager,
                        is_cursor_manager,
                        bind_version,
                    );
                    #[cfg(feature = "gestures")]
                    if name.to_bytes() == b"zwp_pointer_gestures_v1" {
                        s.gestures.global.set((*args).uint);
                        s.gestures.bind(s);
                    }
                    // The manager and the seat can arrive in
                    // either order. Creating after each bind
                    // covers the last arrival, as above.
                    #[cfg(feature = "clipboard")]
                    {
                        if is_data_manager {
                            s.data_manager_name.set((*args).uint);
                            s.data_manager_version.set(bind_version);
                        }
                        maybe_create_data_device(s);
                    }
                }
            }
        } else if object == s.wm.get() && op == 0 {
            marshal!(object, 3, s.wm_version.get().max(1), (*args).uint);
        } else if object == s.seat.get() && op == 0 {
            seat_capabilities(s, object, (*args).uint);
        } else if object == s.keyboard.get() {
            keyboard_event(s, op, args);
        } else if !s.top.get().is_null() && object == s.top.get() {
            match op {
                0 => {
                    s.pending_size.set([(*args).int, (*args.add(1)).int]);
                    // SAFETY: The states array belongs to this
                    // configure event for the duration of the call.
                    let states = array_u32s((*args.add(2)).array);
                    s.pending_window_state.set(WindowState::from_wire(states));
                }
                1 => {
                    s.close.set(true);
                }
                2 if s.wm_version.get() >= 4 => {
                    s.configure_bounds.set([(*args).int, (*args.add(1)).int]);
                }
                3 if s.wm_version.get() >= 5 => {
                    // SAFETY: The capabilities array belongs to
                    // this event for the duration of the call.
                    let values = array_u32s((*args).array);
                    s.capabilities
                        .set(Some(WindowCapabilities::from_wire(values)));
                }
                _ => {}
            }
        } else if object == s.xdg.get() && op == 0 {
            marshal!(object, 4, s.wm_version.get().max(1), (*args).uint);
            s.apply_configure_state();
            let before = s.logical.get();
            let mut logical = before;
            for (dim, value) in logical.iter_mut().zip(s.pending_size.get()) {
                if value > 0 {
                    *dim = value;
                }
            }
            s.set_logical(logical);
            #[cfg(feature = "ime")]
            if logical != before {
                s.refresh_caret();
            }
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
    #[cfg(feature = "embed")]
    owned: bool,
    state: State,
    #[cfg(feature = "soft-present")]
    cpu_pool: std::cell::RefCell<Option<CpuPool>>,
    #[cfg(feature = "soft-present")]
    cpu_retired: std::cell::RefCell<Option<CpuPool>>,
}

#[cfg(feature = "soft-present")]
struct CpuPool {
    pool: Ptr,
    buffers: [Ptr; 2],
    next: usize,
    map: *mut u8,
    len: usize,
    width: u32,
    height: u32,
    format: u32,
}

/// wl_shm format whose memory bytes run red, green, blue, alpha.
/// That is the byte order the CPU rasterizer writes, so a buffer
/// in this format needs no channel swap copy.
#[cfg(feature = "soft-present")]
const SHM_FORMAT_ABGR8888: u32 = 0x3432_4241;

/// wl_shm format whose memory bytes run blue, green, red, alpha
/// on a little-endian machine. A buffer in this format matches
/// premultiplied BGRA8 storage, so drawing into it needs no
/// channel swap copy either.
#[cfg(feature = "soft-present")]
const SHM_FORMAT_ARGB8888: u32 = 0;

/// The wl_shm format a direct frame in `requested` premultiplied
/// layout needs, when the compositor advertised that format.
/// Straight layouts never qualify here. The caller in
/// `platform::Window` rejects them earlier, and this guard keeps
/// the backend from acquiring a buffer whose bytes the
/// compositor would read as premultiplied.
#[cfg(feature = "soft-present")]
fn direct_shm_format(
    requested: crate::PixelFormat,
    abgr_advertised: bool,
    argb_advertised: bool,
) -> Option<u32> {
    match requested {
        crate::PixelFormat::Rgba8Premultiplied if abgr_advertised => Some(SHM_FORMAT_ABGR8888),
        crate::PixelFormat::Bgra8Premultiplied if argb_advertised => Some(SHM_FORMAT_ARGB8888),
        _ => None,
    }
}

/// Whether abandoning the active frame must roll a pool
/// replacement back. That is the case only when the acquire
/// installed a replacement pool, retiring the previous one,
/// and no commit has presented through the replacement yet.
/// Rolling back restores the still-attached previous pool, so
/// the next acquire never waits for releases that only a
/// replacement commit could produce.
#[cfg(feature = "soft-present")]
fn cpu_abandon_rolls_back(switched: bool, retired_present: bool) -> bool {
    switched && retired_present
}

/// The damage rectangles a commit sends, or `None` for the
/// whole frame. A pool created since the last commit, first
/// or replacement, widens whatever the caller named: no
/// previous frame bounds what the compositor must repaint.
#[cfg(feature = "soft-present")]
fn cpu_commit_rects<'a, D: super::DamageArg<'a>>(
    pool_created: bool,
    damage: D,
) -> Option<&'a [super::DamageRect]> {
    if pool_created { None } else { damage.rects() }
}

/// Display socket candidates from a runtime directory.
/// Only socket entries named `wayland-*` or `gamescope-*`
/// qualify, and the `-ei` external-input suffix never does.
/// Ordering is part of the fallback contract, not just
/// determinism. The environment answer already failed by
/// the time this scan runs, so a live outer socket must not
/// win over a nested one. The first `gamescope-*` socket
/// found wins over the first `wayland-*` socket, which
/// prefers the nested display in exactly that case, and
/// the caller's own session compositor is the only
/// candidate left when no nested display exists.
#[cfg(all(feature = "std", target_os = "linux"))]
fn display_candidates(dir: &std::path::Path) -> Vec<String> {
    use std::ffi::c_void;
    use std::os::unix::ffi::OsStrExt;
    // Reading the runtime directory through std::fs pulled
    // the whole read_dir and path machinery into every
    // window binary (about 23 KB on the panel example) for
    // one connect-time scan. The libc calls below are the
    // same traversal without that surface. Dirent layout is
    // the glibc and musl struct dirent on Linux: inode,
    // offset, record length, type, then the name. Names are
    // collected as plain strings, with no PathBuf joins, for
    // the same size reason.
    #[repr(C)]
    struct Dirent {
        d_ino: u64,
        d_off: i64,
        d_reclen: u16,
        d_type: u8,
        d_name: [u8; 256],
    }
    unsafe extern "C" {
        fn opendir(name: *const c_char) -> *mut c_void;
        fn readdir(dir: *mut c_void) -> *mut Dirent;
        fn closedir(dir: *mut c_void) -> i32;
    }
    const DT_SOCK: u8 = 12;
    const DT_UNKNOWN: u8 = 0;
    let Ok(cdir) = std::ffi::CString::new(dir.as_os_str().as_bytes()) else {
        return Vec::new();
    };
    let mut gamescope: Option<String> = None;
    let mut wayland: Option<String> = None;
    // SAFETY: `cdir` outlives the opendir call. Each readdir
    // result stays valid until the next readdir or closedir
    // on the same stream, and names are copied into owned
    // strings before advancing. DT_UNKNOWN entries are kept
    // by name only, since some filesystems do not report
    // types through readdir. Connecting to a path that turns
    // out not to be a socket simply fails in connect_display.
    unsafe {
        let stream = opendir(cdir.as_ptr());
        if stream.is_null() {
            return Vec::new();
        }
        loop {
            let entry = readdir(stream);
            if entry.is_null() {
                break;
            }
            if (*entry).d_type != DT_SOCK && (*entry).d_type != DT_UNKNOWN {
                continue;
            }
            let name = std::ffi::CStr::from_ptr((*entry).d_name.as_ptr().cast());
            let Ok(name) = name.to_str() else {
                continue;
            };
            if name.starts_with("gamescope-") && !name.ends_with("-ei") {
                if gamescope.is_none() {
                    gamescope = Some(name.to_owned());
                }
            } else if name.starts_with("wayland-") && wayland.is_none() {
                wayland = Some(name.to_owned());
            }
        }
        closedir(stream);
    }
    [gamescope, wayland].into_iter().flatten().collect()
}

/// Connect to the compositor display. The environment answer
/// wins when it connects. When it does not, scan the runtime
/// directory for a fresher nested display instead of failing
/// on a stale inherited `WAYLAND_DISPLAY`. This is the one
/// unsafe block for every display connection in this module.
fn connect_display() -> Ptr {
    // SAFETY: A null name means libwayland reads
    // WAYLAND_DISPLAY itself (or its default), which is the
    // documented lookup. Candidate names are owned CStrings
    // that outlive each connect call, and libwayland owns the
    // returned display once connected.
    unsafe {
        let display = wl_display_connect(null());
        if !display.is_null() {
            return display;
        }
        #[cfg(all(feature = "std", target_os = "linux"))]
        if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR") {
            use std::os::unix::ffi::OsStrExt;
            for candidate in display_candidates(std::path::Path::new(&dir)) {
                let mut full = dir.as_os_str().as_bytes().to_vec();
                full.push(b'/');
                full.extend_from_slice(candidate.as_bytes());
                let Ok(name) = std::ffi::CString::new(full) else {
                    continue;
                };
                let display = wl_display_connect(name.as_ptr());
                if !display.is_null() {
                    return display;
                }
            }
        }
        null_mut()
    }
}

impl Connection {
    pub fn with_window_options<T>(
        options: &WindowOptions<'_>,
        use_window: impl FnOnce(&Self) -> DrawResult<T>,
    ) -> DrawResult<T> {
        options.validate()?;
        let (title, [w, h]) = (options.title, options.size);
        unsafe {
            let display = connect_display();
            if display.is_null() {
                return Err(Error::WaylandUnavailable);
            }
            let mut this = Self {
                display,
                surface: null_mut(),
                #[cfg(feature = "embed")]
                owned: true,
                state: State::default(),
                #[cfg(feature = "soft-present")]
                cpu_pool: std::cell::RefCell::new(None),
                #[cfg(feature = "soft-present")]
                cpu_retired: std::cell::RefCell::new(None),
            };
            // The dispatcher stores this address. Keep the owner here until all
            // proxies have been destroyed and expose only a scoped borrow.
            let s = &this.state;
            s.pacing.set(options.pacing);
            s.set_logical([w.into(), h.into()]);
            let (min_size, max_size) = options_bounds(options);
            s.min_size.set(min_size);
            s.max_size.set(max_size);
            bind_new(s, &s.registry, display, 1, &wl_registry_interface, 1, None);
            if wl_display_roundtrip(display) < 0
                || s.failed.get()
                || s.compositor.get().is_null()
                || s.wm.get().is_null()
            {
                return Err(Error::MissingProtocol);
            }
            // Compositors from version 3 to 5 send no preferred scale
            // and may offer no fractional scaling. Bind the recorded
            // outputs only for that case, before the surface exists
            // to enter one of them.
            let fractional_ready =
                !s.fractional_manager.get().is_null() && !s.viewporter.get().is_null();
            s.output_mode.set(
                if output_fallback_needed(s.compositor_version.get(), fractional_ready) {
                    OutputMode::Fallback
                } else {
                    OutputMode::NoFallback
                },
            );
            if s.output_fallback() {
                for idx in 0..MAX_OUTPUTS {
                    bind_pending_output(s, s.registry.get(), idx);
                }
                if s.failed.get() {
                    return Err(Error::MissingProtocol);
                }
            }
            this.surface = bind_new(
                s,
                &s.surface,
                s.compositor.get(),
                0,
                &wl_surface_interface,
                s.compositor_version.get(),
                None,
            );
            if this.surface.is_null() || s.failed.get() {
                return Err(Error::SurfaceCreation);
            }
            // Fractional scaling needs both globals. Without them the
            // surface uses the integer preferred scale, or scale 1 on
            // compositors older than v6.
            if !s.fractional_manager.get().is_null() && !s.viewporter.get().is_null() {
                s.fractional_active.set(true);
                bind_new(
                    s,
                    &s.fractional_scale,
                    s.fractional_manager.get(),
                    1,
                    &FRACTIONAL,
                    1,
                    Some(this.surface),
                );
                let viewport = bind_new(
                    s,
                    &s.viewport,
                    s.viewporter.get(),
                    1,
                    &VIEWPORT,
                    1,
                    Some(this.surface),
                );
                if s.failed.get() {
                    return Err(Error::SurfaceCreation);
                }
                let logical = s.logical.get();
                wl_proxy_marshal_flags(viewport, 2, null(), 1, 0, logical[0], logical[1]);
            }
            let wm_version = s.wm_version.get().max(1);
            let xdg = bind_new(
                s,
                &s.xdg,
                s.wm.get(),
                2,
                &XDG,
                wm_version,
                Some(this.surface),
            );
            if s.failed.get() {
                return Err(Error::SurfaceCreation);
            }
            let top = bind_new(s, &s.top, xdg, 1, &TOP, wm_version, None);
            if s.failed.get() {
                return Err(Error::SurfaceCreation);
            }
            wl_proxy_marshal_flags(top, 2, null(), wm_version, 0, title.as_ptr());
            marshal!(
                top,
                3,
                wm_version,
                options.app_id.unwrap_or(c"risco").as_ptr()
            );
            if min_size != [0, 0] {
                wl_proxy_marshal_flags(top, 8, null(), wm_version, 0, min_size[0], min_size[1]);
            }
            if max_size != [0, 0] {
                wl_proxy_marshal_flags(top, 7, null(), wm_version, 0, max_size[0], max_size[1]);
            }
            // Negotiate decorations before the first commit. A
            // version 1 decoration object created after a commit
            // is a protocol error, and waiting would leave every
            // such compositor with a self-decorated window.
            if !s.decoration_manager.get().is_null() {
                let decoration = bind_new(
                    s,
                    &s.decoration,
                    s.decoration_manager.get(),
                    1,
                    &DECORATION,
                    s.decoration_version.get().max(1),
                    Some(top),
                );
                if s.failed.get() || decoration.is_null() {
                    return Err(Error::SurfaceCreation);
                }
                marshal!(
                    decoration,
                    1,
                    s.decoration_version.get().max(1),
                    decoration_wire(options.decorations)
                );
            }
            if options.maximized {
                wl_proxy_marshal_flags(top, 9, null(), wm_version, 0);
            }
            if options.fullscreen {
                wl_proxy_marshal_flags(top, 11, null(), wm_version, 0, null_mut::<c_void>());
            }
            wl_proxy_marshal_flags(this.surface, 6, null(), 1, 0);
            while !s.ready.get() && !s.close.get() {
                this.dispatch()?;
            }
            use_window(&this)
        }
    }

    /// Whether a frame request is outstanding and uncompleted.
    /// Compositor pacing tracks it with the callback proxy.
    /// Unlocked pacing has no proxy, so the flag is the request.
    /// Every site that waits beside the display consults this one
    /// predicate, so a signaled wake descriptor can neither spin
    /// a blocking wait nor pierce pacing in either pacing. Only
    /// the wake-gated waits and the tests consult it.
    #[cfg(any(feature = "wake", test))]
    fn frame_outstanding(&self) -> bool {
        !self.state.callback.get().is_null()
            || (self.state.pacing.get() == Pacing::Unlocked && self.state.frame_requested.get())
    }

    fn dispatch(&self) -> DrawResult {
        #[cfg(feature = "wake")]
        if !self.frame_outstanding()
            && let Some(signal) = self.state.wake.signal()
        {
            return signal.dispatch(self);
        }
        if unsafe { wl_display_dispatch(self.display) } < 0 || self.state.failed.get() {
            return Err(Error::Disconnected);
        }
        Ok(())
    }

    /// One bounded dispatch turn: flush, wait at most `timeout`
    /// for the display (and the wake descriptor, when supplied) to
    /// become readable, then read and dispatch what arrived. No
    /// timeout waits without a deadline and is how the wake path
    /// of `wait` blocks. Every successful prepare ends in
    /// exactly one read or one cancellation, including wake-only
    /// returns, interrupts, flush failures and timeouts. A wake
    /// descriptor that fires marks the window dirty but is not
    /// consumed here; delivery of the redraw consumes it, so a
    /// request that arrives while a frame callback is outstanding
    /// stays pending instead of spinning. Callers pass no wake
    /// descriptor in that state, exactly as `dispatch` does.
    fn dispatch_timed(&self, timeout: Option<Duration>, wake_fd: Option<i32>) -> DrawResult {
        let display = self.display;
        // SAFETY: The connection owns the display and the wake
        // descriptor throughout the wait. poll writes only the
        // revents fields of the two supplied entries, and a
        // negative descriptor is ignored by poll.
        unsafe {
            if wl_display_prepare_read(display) == 0 {
                match self.wait_ready(timeout, wake_fd) {
                    Ok(true) => {
                        if wl_display_read_events(display) < 0 {
                            return Err(Error::Disconnected);
                        }
                    }
                    other => {
                        wl_display_cancel_read(display);
                        other?;
                    }
                }
            } else if io::Error::last_os_error().kind() != ErrorKind::WouldBlock {
                return Err(Error::Disconnected);
            }
            if wl_display_dispatch_pending(display) < 0 || self.state.failed.get() {
                return Err(Error::Disconnected);
            }
        }
        Ok(())
    }

    /// Wait for the display or wake descriptor after a successful
    /// prepare. Returns true when display events are ready to read.
    /// Timeout, interruption and wake-only readiness return false;
    /// the caller cancels the read and dispatches what is queued.
    fn wait_ready(&self, timeout: Option<Duration>, wake_fd: Option<i32>) -> DrawResult<bool> {
        let display = self.display;
        // SAFETY: Both descriptors stay open for the whole wait.
        unsafe {
            let mut events = POLLIN;
            if wl_display_flush(display) < 0 {
                match io::Error::last_os_error().kind() {
                    // A blocked flush waits for writability beside
                    // readability, bounded by the same timeout.
                    ErrorKind::WouldBlock => events |= POLLOUT,
                    ErrorKind::Interrupted => return Ok(false),
                    _ => return Err(Error::Disconnected),
                }
            }
            let mut fds = [
                PollFd {
                    fd: wl_display_get_fd(display),
                    events,
                    revents: 0,
                },
                PollFd {
                    fd: wake_fd.unwrap_or(-1),
                    events: POLLIN,
                    revents: 0,
                },
            ];
            let timeout = timeout.map(|left| Timespec {
                sec: left.as_secs() as c_long,
                nsec: i64::from(left.subsec_nanos()) as c_long,
            });
            let timeout_ptr = timeout.as_ref().map_or(null(), |t| t as *const Timespec);
            if ppoll(fds.as_mut_ptr(), fds.len(), timeout_ptr, null()) < 0 {
                return match io::Error::last_os_error().kind() {
                    ErrorKind::Interrupted => Ok(false),
                    _ => Err(Error::Disconnected),
                };
            }
            if fds.iter().any(|p| p.revents & !p.events != 0) {
                return Err(Error::Disconnected);
            }
            if fds[1].revents & POLLIN != 0 {
                self.state.dirty.set(true);
            }
            Ok(fds[0].revents & POLLIN != 0)
        }
    }

    /// Wake descriptor to wait on beside the display, if any. An
    /// outstanding frame request excludes it, so a signaled wake
    /// request cannot busy-loop the wait or pierce frame pacing;
    /// the request stays pending until the present or callback
    /// delivers the redraw. No descriptor is created here: waiting
    /// for time never forces the wake signal into existence.
    fn wake_fd(&self) -> Option<i32> {
        #[cfg(feature = "wake")]
        if !self.frame_outstanding() {
            return self.state.wake.signal().map(|signal| signal.fd());
        }
        None
    }

    #[cfg(feature = "ime")]
    pub fn set_ime_cursor(&self, rect: Option<[i32; 4]>) -> DrawResult {
        let s = &self.state;
        let old = s.input.borrow().ime;
        if old == rect {
            return Ok(());
        }
        if old.is_some() && rect.is_none() {
            s.composition.borrow_mut().cancel(&mut s.input.borrow_mut());
        }
        s.input.borrow_mut().ime = rect;
        if s.text_input_focused.get() {
            // The first commit after enable determines whether the compositor
            // accepts cursor rectangles. Moving a live caret must not reset IME.
            let update = if old.is_some() && rect.is_some() {
                TextInputUpdate::MoveCaret
            } else {
                TextInputUpdate::Enable
            };
            update_text_input(s, update);
        }
        Ok(())
    }

    connection_methods!(apply_bounds);

    pub fn native_handle(&self) -> NativeHandle<'_> {
        NativeHandle::Wayland {
            display: self.display,
            surface: self.surface,
            _borrow: PhantomData,
        }
    }

    #[cfg(feature = "input")]
    pub fn set_cursor(&self, shape: CursorShape) {
        self.state.cursor_shape.set(shape);
        // SAFETY: This connection owns the cursor and pointer
        // proxies, and `set_cursor` runs on the window thread that
        // dispatches them, between `wait` calls.
        unsafe { self.state.apply_cursor() };
    }

    /// Submit `text` as the selection. The serial is the
    /// latest press or focus serial the input path recorded,
    /// which is what a copy chord or button press supplies; a
    /// pointer enter serial is the fallback for a copy asked
    /// from hover.
    ///
    /// The protocol has no acceptance reply and no event
    /// names the source a selection came from, so nothing
    /// here can confirm ownership and success never claims
    /// it: success means the request was submitted and no
    /// cancellation of the new source had been observed when
    /// the sync roundtrip after it answered. A compositor may
    /// silently ignore a stale serial, leaving the previous
    /// selection in place and this source alive but
    /// unselected; the previous source and its payload are
    /// therefore retained, still serving pastes, until the
    /// compositor cancels it, so a silently ignored
    /// submission leaves the previous selection pasteable
    /// instead of clearing it. A cancellation the roundtrip
    /// does observe is the error returned here. Events
    /// dispatched by the roundtrip queue as usual for the
    /// next redraw.
    #[cfg(feature = "clipboard")]
    pub fn set_clipboard_text(&self, text: &str) -> DrawResult {
        super::clipboard::check_set_text(text)?;
        use super::clipboard::Payload;
        let mut bytes = String::new();
        if self.state.retired_source.get().is_null()
            && let Payload::Text(old) = &mut *self.state.retired_payload.borrow_mut()
        {
            std::mem::swap(old, &mut bytes);
            bytes.clear();
        }
        bytes
            .try_reserve(text.len())
            .map_err(|_| Error::OutOfMemory)?;
        bytes.push_str(text);
        self.publish(Payload::Text(bytes))
    }

    #[cfg(feature = "clipboard-image")]
    pub fn set_clipboard_image(&self, image: &crate::Image) -> DrawResult {
        self.publish(super::clipboard::Payload::Bitmap(
            super::clipboard::bitmap::encode(image)?,
        ))
    }

    #[cfg(feature = "clipboard")]
    fn publish(&self, value: super::clipboard::Payload) -> DrawResult {
        let s = &self.state;
        let serial = match s.drag_serial.get() {
            0 => s.pointer_serial.get(),
            serial => serial,
        };
        if s.data_manager.get().is_null() || s.data_device.get().is_null() || serial == 0 {
            return Err(Error::Clipboard);
        }
        let version = s.data_manager_version.get().clamp(1, 3);
        // SAFETY: The manager, device and new source belong to
        // this connection on the window thread. Marshaling only
        // queues requests, so no dispatch re-enters here; the
        // roundtrip below is the first dispatch and the payload
        // and source slots are already in place for it.
        unsafe {
            let source = wl_proxy_marshal_flags(
                s.data_manager.get(),
                0,
                &DATA_SOURCE,
                version,
                0,
                null_mut::<c_void>(),
            );
            if source.is_null()
                || wl_proxy_add_dispatcher(source, event, std::ptr::from_ref(s).cast(), null_mut())
                    != 0
            {
                if !source.is_null() {
                    wl_proxy_destroy(source);
                }
                return Err(Error::Clipboard);
            }
            // No set_actions: that request belongs to
            // drag-and-drop sources, and this source owns the
            // selection. Offer and set_selection construct
            // nothing, so their interface stays null.
            for mime in value.mimes() {
                wl_proxy_marshal_flags(source, 0, null(), version, 0, mime.as_ptr());
            }
            // Decide what the new submission displaces. A
            // retired source still alive here has no observed
            // cancellation, so the submission after it was
            // never accepted as far as dispatch has seen:
            // acceptance cancels the predecessor before the
            // roundtrip that followed that submission answered.
            // The retired source is then still the selection
            // and stays retained, while the unselected current
            // source is the one this submission displaces; a
            // cancellation merely queued undispatched is
            // dispatched by the roundtrip below and ends the
            // retention there. With no retired source, the
            // current one retires with its payload until the
            // compositor cancels it.
            let displaced = if s.retired_source.get().is_null() {
                let previous = s.data_source.replace(source);
                let mut retired = s.retired_payload.borrow_mut();
                let mut payload = s.clipboard_payload.borrow_mut();
                std::mem::swap(&mut *retired, &mut *payload);
                *payload = value;
                s.retired_source.set(previous);
                null_mut()
            } else {
                let previous = s.data_source.replace(source);
                let mut payload = s.clipboard_payload.borrow_mut();
                *payload = value;
                previous
            };
            wl_proxy_marshal_flags(s.data_device.get(), 1, null(), version, 0, source, serial);
            // A displaced unselected source dies only after its
            // replacement is queued. The retired source is not
            // destroyed here at all: only its cancellation,
            // dispatched by the roundtrip below when this
            // submission is accepted, ends its retention.
            destroy_data_proxy(displaced, 1, version, 1);
            // A surviving source after the roundtrip proves
            // only that no cancellation was observed, never
            // that the compositor accepted the submission: it
            // may have silently ignored the serial, in which
            // case the retired source above remains the
            // selection. The check exists to surface the
            // cancellation that was observed, nothing more.
            if wl_display_roundtrip(self.display) < 0 || s.data_source.get() != source {
                return Err(Error::Clipboard);
            }
        }
        Ok(())
    }

    /// Read the selection into `out`. A pending selection or
    /// cancellation is dispatched first, so the answer never
    /// uses a selection that already changed. The announced
    /// offer wins when it carries text, including our own
    /// selection offered back; with no offer but a live own
    /// source, the stored payload answers locally, which
    /// covers compositors that do not offer a window its own
    /// selection and focus changes that withdraw the offer.
    /// That local answer is the published text, not proof the
    /// compositor accepted it. The transfer itself is bounded
    /// in size, idle time and total time, dispatches the
    /// display while waiting, and fails whole when this
    /// window's own serve of this transfer delivered only a
    /// prefix; another client's short read of the same source
    /// during the paste is a different transfer and does not
    /// reject a complete reply.
    #[cfg(feature = "clipboard")]
    pub fn clipboard_text(&self, out: &mut String) -> DrawResult<bool> {
        let value = self.receive(
            |formats| formats.text.map(super::clipboard::mime_for_rank),
            c"text/plain",
            |bytes| super::clipboard::decode_utf8_into(out, bytes),
        )?;
        Ok(value.is_some())
    }

    #[cfg(feature = "clipboard-image")]
    pub fn clipboard_image(&self) -> DrawResult<Option<crate::Image>> {
        self.receive(
            |formats| formats.bitmap.then_some(c"image/bmp"),
            c"image/bmp",
            super::clipboard::bitmap::decode,
        )
    }

    #[cfg(feature = "clipboard")]
    fn receive<T>(
        &self,
        select: impl FnOnce(super::clipboard::Formats) -> Option<&'static CStr>,
        local: &CStr,
        decode: impl FnOnce(&[u8]) -> DrawResult<T>,
    ) -> DrawResult<Option<T>> {
        use super::clipboard::{make_pipe, read_reply, transfer_token};
        use std::os::fd::AsRawFd;
        let s = &self.state;
        self.dispatch_timed(Some(Duration::ZERO), None)
            .map_err(|_| Error::Clipboard)?;
        let offer = s.data_offer.get();
        if offer.is_null() {
            let payload = s.clipboard_payload.borrow();
            if !s.data_source.get().is_null() && payload.mimes().contains(&local) {
                return decode(payload.bytes()).map(Some);
            }
            return Ok(None);
        }
        let Some(mime) = select(s.offer_mime.get()) else {
            return Ok(None);
        };
        let (read_end, write_end) = make_pipe().ok_or(Error::Clipboard)?;
        // Watch this transfer's pipe before requesting it, so
        // the serve answering the request can record a short
        // delivery against the watch and no other transfer
        // can: the serving end reports the same pipe identity
        // however the compositor duplicated the descriptor,
        // while another client's request is a different pipe.
        s.clipboard_serve_failures.watch(transfer_token(&read_end));
        let version = s.data_manager_version.get().clamp(1, 3);
        // SAFETY: The offer belongs to this connection. The
        // write end transfers to the compositor in the receive
        // request and our copy closes right after marshaling,
        // so end of file means the owner finished or died.
        unsafe {
            wl_proxy_marshal_flags(
                offer,
                1,
                null(),
                version,
                0,
                mime.as_ptr(),
                write_end.as_raw_fd(),
            );
        }
        // libwayland duplicates the descriptor into the request,
        // so our copy closes here and only the owner's remains.
        drop(write_end);
        let bytes = read_reply(
            &read_end,
            Duration::from_secs(1),
            Duration::from_secs(10),
            &mut || self.dispatch_timed(Some(Duration::ZERO), None).is_ok(),
        );
        // The failure record is made before the serving
        // descriptor closes, so by the time end of file was
        // observed it is already here to refuse the truncated
        // prefix. The watch ends on every path, so a writer
        // finishing after this paste records nothing against
        // the next one.
        let short_delivery = s.clipboard_serve_failures.failed();
        s.clipboard_serve_failures.finish();
        let bytes = bytes?;
        if short_delivery {
            return Err(Error::Clipboard);
        }
        decode(&bytes).map(Some)
    }

    pub fn decorations(&self) -> Option<Decorations> {
        self.state.decoration_effective.get()
    }

    pub fn set_decorations(&self, decorations: Decorations) -> DrawResult {
        let s = &self.state;
        if s.decoration.get().is_null() {
            // A missing manager leaves the window self-decorated,
            // and a version 1 manager cannot create an object
            // after the first commit without a protocol error.
            if s.decoration_manager.get().is_null()
                || s.top.get().is_null()
                || s.decoration_version.get() < 2
            {
                return Ok(());
            }
            // SAFETY: The manager and toplevel belong to this
            // connection on the dispatching thread.
            // SAFETY: The caller contract covers both proxies.
            unsafe {
                bind_new(
                    s,
                    &s.decoration,
                    s.decoration_manager.get(),
                    1,
                    &DECORATION,
                    s.decoration_version.get(),
                    Some(s.top.get()),
                );
            }
            if s.failed.get() {
                return Err(Error::Disconnected);
            }
        }
        let decoration = s.decoration.get();
        if decoration.is_null() {
            return Ok(());
        }
        // SAFETY: The decoration proxy belongs to this connection.
        unsafe {
            marshal!(
                decoration,
                1,
                s.decoration_version.get().max(1),
                decoration_wire(decorations)
            );
        }
        Ok(())
    }

    /// The toplevel proxy, or the invalid-window error every
    /// toplevel request reports before the window exists.
    fn toplevel(&self) -> DrawResult<Ptr> {
        let top = self.state.top.get();
        if top.is_null() {
            Err(Error::InvalidWindow)
        } else {
            Ok(top)
        }
    }

    pub fn set_title(&self, title: &CStr) -> DrawResult {
        check_title(title)?;
        let top = self.toplevel()?;
        // SAFETY: The toplevel belongs to this connection.
        unsafe {
            marshal!(top, 2, self.state.wm_version.get().max(1), title.as_ptr());
        }
        Ok(())
    }

    /// Store and send one validated bound pair. Both requests
    /// are double-buffered, so sending the unchanged bound
    /// beside the changed one applies the pair together.
    fn apply_bounds(&self, minimum: [i32; 2], maximum: [i32; 2]) -> DrawResult {
        check_bound_pair(minimum, maximum)?;
        // Reapplying the pair already in effect sends nothing
        // and schedules nothing. A handler that reapplies its
        // bounds on every redraw must not spin the loop.
        if minimum == self.state.min_size.get() && maximum == self.state.max_size.get() {
            return Ok(());
        }
        let s = &self.state;
        self.toplevel()?;
        s.min_size.set(minimum);
        s.max_size.set(maximum);
        let version = s.wm_version.get().max(1);
        // SAFETY: The toplevel belongs to this connection, and
        // the pair was validated above against the protocol
        // rule that the minimum never exceeds the maximum.
        unsafe {
            wl_proxy_marshal_flags(s.top.get(), 8, null(), version, 0, minimum[0], minimum[1]);
            wl_proxy_marshal_flags(s.top.get(), 7, null(), version, 0, maximum[0], maximum[1]);
        }
        // Bounds apply on the next commit. Scheduling a redraw
        // makes the next presented frame carry them, so even an
        // idle window applies the new constraints right away. A
        // bare commit here would be wrong after a size-changing
        // configure that no frame has answered yet, because it
        // would ack that configure with the old buffer.
        s.dirty.set(true);
        Ok(())
    }

    pub fn set_resizable(&self, resizable: bool) -> DrawResult {
        if resizable {
            self.apply_bounds([0, 0], [0, 0])
        } else {
            let size = self.state.logical.get();
            if size[0] <= 0 || size[1] <= 0 {
                return Err(Error::InvalidWindow);
            }
            self.apply_bounds(size, size)
        }
    }

    pub fn set_maximized(&self, maximized: bool) -> DrawResult {
        let s = &self.state;
        let top = self.toplevel()?;
        // SAFETY: The toplevel belongs to this connection.
        unsafe {
            marshal!(
                top,
                if maximized { 9 } else { 10 },
                s.wm_version.get().max(1)
            );
        }
        Ok(())
    }

    pub fn set_fullscreen(&self, fullscreen: bool) -> DrawResult {
        let s = &self.state;
        let top = self.toplevel()?;
        // SAFETY: The toplevel belongs to this connection. The
        // output argument is null, so the compositor chooses.
        unsafe {
            if fullscreen {
                marshal!(top, 11, s.wm_version.get().max(1), null_mut::<c_void>());
            } else {
                wl_proxy_marshal_flags(top, 12, null(), s.wm_version.get().max(1), 0);
            }
        }
        Ok(())
    }

    pub fn minimize(&self) -> DrawResult {
        let top = self.toplevel()?;
        // SAFETY: The toplevel belongs to this connection.
        unsafe {
            wl_proxy_marshal_flags(top, 13, null(), self.state.wm_version.get().max(1), 0);
        }
        Ok(())
    }

    pub fn window_state(&self) -> WindowState {
        self.state.window_state.get()
    }

    pub fn capabilities(&self) -> Option<WindowCapabilities> {
        self.state.capabilities.get()
    }

    pub fn configure_bounds(&self) -> [i32; 2] {
        self.state.configure_bounds.get()
    }

    /// Seat and press serial for an interactive operation.
    #[cfg(feature = "input")]
    fn drag_parts(&self) -> DrawResult<(Ptr, u32)> {
        let s = &self.state;
        let serial = s.drag_serial.get();
        if serial == 0 || s.seat.get().is_null() || s.top.get().is_null() {
            return Err(Error::InvalidWindow);
        }
        Ok((s.seat.get(), serial))
    }

    #[cfg(feature = "input")]
    pub fn start_drag(&self) -> DrawResult {
        let (seat, serial) = self.drag_parts()?;
        let s = &self.state;
        // SAFETY: Seat and toplevel belong to this connection.
        unsafe {
            marshal!(s.top.get(), 5, s.wm_version.get().max(1), seat, serial);
        }
        Ok(())
    }

    #[cfg(feature = "input")]
    pub fn start_resize(&self, edge: ResizeEdge) -> DrawResult {
        let (seat, serial) = self.drag_parts()?;
        let s = &self.state;
        // SAFETY: Seat and toplevel belong to this connection,
        // and the edge value comes from the closed enum.
        unsafe {
            marshal!(
                s.top.get(),
                6,
                s.wm_version.get().max(1),
                seat,
                serial,
                resize_edge_wire(edge)
            );
        }
        Ok(())
    }

    #[cfg(feature = "input")]
    pub fn show_window_menu(&self, position: [f32; 2]) -> DrawResult {
        if !position[0].is_finite() || !position[1].is_finite() {
            return Err(Error::InvalidWindow);
        }
        let (seat, serial) = self.drag_parts()?;
        let s = &self.state;
        let (logical, pixels, scale120) = (s.logical.get(), s.pixels.get(), s.scale120.get().0);
        let x = (position[0] / axis_factor(logical[0], pixels[0], scale120)) as i32;
        let y = (position[1] / axis_factor(logical[1], pixels[1], scale120)) as i32;
        // SAFETY: Seat and toplevel belong to this connection.
        unsafe {
            marshal!(
                s.top.get(),
                4,
                s.wm_version.get().max(1),
                seat,
                serial,
                x,
                y
            );
        }
        Ok(())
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

    // An outstanding frame callback keeps the throttle in both feature
    // builds until its done arrives: compositor pacing submits one
    // frame per callback period, so presents track the refresh rate
    // while the async present queue still overlaps submission with
    // execution. A callback the compositor drops (gamescope drops
    // the first frame's callback in roughly half of headless runs)
    // cannot wedge the window: past WITHHOLD_GRACE pending
    // synthesizes the lost allowance, so poll and wait_until recover
    // the same way wait does. Queued input sets dirty like a
    // configure, so it waits for that completion instead of forcing
    // a redraw on its own. Unlocked pacing replaces the callback
    // with the frame_requested flag, so the same gate completes on
    // the presented frame alone instead.
    fn pending(&self) -> Event {
        let s = &self.state;
        if s.close.get() {
            #[cfg(feature = "wake")]
            s.wake.close();
            return Event::Close;
        }
        #[cfg(feature = "input")]
        s.sync_input_dirty();
        // Fail a request open once its grace expires, in the one
        // consultation every wait flavor shares: poll and
        // wait_until loops recover from a lost done here exactly
        // like wait, instead of pending forever on a callback the
        // compositor dropped.
        if self.withheld_left() == Some(Duration::ZERO) {
            let proxy = self.synthesize_done();
            if !proxy.is_null() {
                // SAFETY: The live callback proxy of this connection
                // whose done never arrived within the grace bound.
                // The synthesized allowance stands in for it; a late
                // done for a destroyed proxy is discarded by
                // libwayland.
                unsafe { wl_proxy_destroy(proxy) };
            }
        }
        if self.complete_presented() {
            // The presented frame completed the unlocked request;
            // fall through to deliver its redraw below.
        } else if !s.callback.get().is_null()
            || (s.pacing.get() == Pacing::Unlocked && s.frame_requested.get())
            || !(s.space.get() || s.dirty.get())
        {
            // Record when a presented frame starts waiting on its
            // callback, so wait can fail open past WITHHOLD_GRACE
            // instead of blocking on a done that never comes. A
            // healthy done lands within a tick or two, far inside
            // the grace, so synthesis only fires for a lost done.
            if s.presented.get()
                && !s.callback.get().is_null()
                && s.withheld_since.borrow().is_none()
            {
                *s.withheld_since.borrow_mut() = Some(Instant::now());
            }
            return Event::Idle;
        }
        s.withheld_since.borrow_mut().take();
        s.dirty.set(false);
        Event::Redraw {
            size: self.size(),
            space_pressed: s.space.replace(false),
        }
    }

    // Complete an outstanding unlocked request from a presented
    // frame: clear the request and report the completion. A
    // present with no request outstanding changes nothing, so
    // idle presents never manufacture a redraw.
    //
    // Compositor pacing never completes here. Completing on the
    // present while a few frames ran ahead of the last callback
    // let a continuous loop submit about two and a half frames
    // per callback period on a 240 Hz display, most of them
    // mailbox discards the compositor never showed. There the
    // request completes on its callback done in the dispatcher,
    // so presents track the refresh rate while the async GPU
    // queue still overlaps submission with execution. The grace
    // synthesis in pending covers a done the compositor drops.
    fn complete_presented(&self) -> bool {
        let s = &self.state;
        // Unlocked pacing never creates a callback, so the request
        // is the flag alone: a frame presented since it completes
        // it at once. Presentation backpressure in that present
        // already bounded the backlog the caller asked to run
        // ahead with.
        if s.pacing.get() == Pacing::Unlocked && s.frame_requested.get() && s.presented.get() {
            s.frame_requested.set(false);
            s.presented.set(false);
            return true;
        }
        false
    }

    pub(super) fn note_presented(&self) {
        self.state.presented.set(true);
    }

    // Grace remainder left for a withheld request, or None when
    // no completion is being withheld. Zero means expired.
    fn withheld_left(&self) -> Option<Duration> {
        self.state
            .withheld_since
            .borrow()
            .map(|since| WITHHOLD_GRACE.saturating_sub(since.elapsed()))
    }

    // Fail one lost allowance open: take the live callback the
    // compositor never answered and hand it back for the caller
    // to destroy. Setting dirty delivers the redraw the done
    // would have carried; a late done for a destroyed proxy is
    // discarded by libwayland. The next presented request re-arms
    // the grace from its own first pending.
    fn synthesize_done(&self) -> Ptr {
        let s = &self.state;
        s.withheld_since.borrow_mut().take();
        s.presented.set(false);
        s.dirty.set(true);
        s.callback.replace(null_mut())
    }

    pub fn wait(&self) -> DrawResult<Event> {
        loop {
            // Drain whatever already arrived before consulting
            // pending, so a presented frame completing its request
            // at presentation pace cannot leave the default queue
            // unread behind a fast loop: gamescope aborts a client
            // whose socket queue backs up that far. The blocking
            // dispatch below still parks the loop when nothing is
            // pending, so an idle window never spins on this.
            self.dispatch_timed(Some(Duration::ZERO), self.wake_fd())?;
            match self.pending() {
                Event::Idle => {
                    // Waiting on a callback: wait only for the
                    // grace remainder, when pending synthesizes a
                    // lost done, instead of blocking forever. Any
                    // other idle wait parks indefinitely as before.
                    if let Some(left) = self.withheld_left() {
                        self.dispatch_timed(Some(left), self.wake_fd())?;
                    } else {
                        self.dispatch()?;
                    }
                }
                event => {
                    #[cfg(feature = "wake")]
                    self.state.wake.acknowledge()?;
                    return Ok(event);
                }
            }
        }
    }

    pub fn wait_until(&self, deadline: Instant) -> DrawResult<Event> {
        loop {
            // One non-blocking consultation first, so events that
            // are already available, close included, precede both
            // the deadline and any redraw state from before the
            // call. After a timed wait this is also the single
            // non-blocking consultation an expired deadline gets:
            // the loop returns Idle below without consulting again.
            self.dispatch_timed(Some(Duration::ZERO), self.wake_fd())?;
            match self.pending() {
                Event::Idle => {}
                event => {
                    #[cfg(feature = "wake")]
                    self.state.wake.acknowledge()?;
                    return Ok(event);
                }
            }
            // Recompute the remainder from the same absolute
            // deadline after every interruption, irrelevant event
            // batch or capped native wait. Nothing here extends it.
            // A withheld request caps the native wait at its grace
            // remainder too, so the next consultation synthesizes
            // the lost allowance at expiry instead of sleeping
            // until the caller's deadline on a done never coming.
            let Some(left) = remaining(deadline, Instant::now()) else {
                return Ok(Event::Idle);
            };
            let wait_dur = match self.withheld_left() {
                Some(grace_left) => capped_wait(left).min(grace_left),
                None => capped_wait(left),
            };
            self.dispatch_timed(Some(wait_dur), self.wake_fd())?;
        }
    }
}

#[cfg(feature = "soft-present")]
impl Connection {
    /// Whether the compositor advertised `wl_shm`. Checked by
    /// `with_cpu_window` before the body runs.
    pub fn has_shm(&self) -> bool {
        !self.state.shm.get().is_null()
    }

    /// Retire the outstanding frame callback so the queued
    /// redraw behind it can proceed. Used when a present is
    /// skipped: no commit remains to complete the callback.
    fn retire_frame_callback(&self) {
        self.state.presented.set(false);
        self.state.frame_requested.set(false);
        let callback = self.state.callback.replace(null_mut());
        if !callback.is_null() {
            // SAFETY: The callback proxy belongs to this
            // connection and no commit is outstanding on it in
            // the skip paths that call this. Destroying it
            // locally drops any done event the compositor still
            // sends, which libwayland ignores for dead proxies.
            unsafe { wl_proxy_destroy(callback) };
        }
        self.state.dirty.set(true);
    }

    /// Acquire the next presentation buffer half in `format`,
    /// waiting for its release event. Returns `None` when a size
    /// change landed during the wait and the frame must be
    /// skipped. Only one frame may be active at a time: a nested
    /// acquire fails with `InvalidWindow`.
    fn cpu_acquire(
        &self,
        width: u32,
        height: u32,
        format: u32,
    ) -> DrawResult<Option<super::CpuBufferToken>> {
        if self.state.cpu_frame_active.get() {
            return Err(Error::InvalidWindow);
        }
        self.state.cpu_frame_active.set(true);
        let result = self.cpu_acquire_inner(width, height, format);
        if !matches!(result, Ok(Some(_))) {
            self.state.cpu_frame_active.set(false);
        }
        result
    }

    /// Attach, damage and commit one acquired buffer half, then
    /// flip the alternation. Consumes the active frame guard
    /// whether the commit succeeds or the connection is gone.
    /// A damage argument that can narrow the damage sends the
    /// caller's rectangles to the compositor; the plain
    /// presents' zero-sized argument damages the whole frame,
    /// exactly as they always have.
    pub(super) fn cpu_commit<'a, D: super::DamageArg<'a>>(
        &self,
        acquire: &super::CpuBufferToken,
        damage: D,
    ) -> DrawResult {
        self.state.cpu_frame_active.set(false);
        // A pool created since the last commit, first or
        // replacement, means this buffer was never on screen
        // at this size or layout, so
        // no rectangle the caller named against the previous
        // frame can bound what the compositor must repaint.
        // Widen to the whole frame below. The plain path never
        // reads the flag here, so it compiles as before.
        let switched = D::DAMAGED && self.state.cpu_pool_switched.get();
        self.state.cpu_pool_switched.set(false);
        // SAFETY: Acquire installed the pool this index names and
        // the active guard kept every other pool operation out
        // while the caller filled the buffer, so the pool, its
        // mapping and its buffers are the ones acquire handed
        // out. The caller filled exactly `acquire.len` bytes at
        // `acquire.ptr` before this call.
        unsafe {
            let mut slot = self.cpu_pool.borrow_mut();
            let pool = slot.as_mut().expect("pool installed by acquire");
            let index = acquire.index;
            let version = wl_proxy_get_version(self.surface);
            self.state.cpu_released[index].set(false);
            marshal!(self.surface, 1, version, pool.buffers[index], 0, 0);
            if D::DAMAGED
                && let Some(rects) = cpu_commit_rects(switched, damage)
            {
                // One damage request per rectangle that survives
                // clamping; the compositor accumulates them.
                // Rectangles that clamp to nothing send nothing,
                // so an unchanged frame attaches and commits
                // with no damage at all. The buffer itself holds
                // the whole new frame either way: the caller
                // filled it, or the copied present copied it.
                for rect in rects {
                    let Some(rect) = rect.clamped(acquire.width, acquire.height) else {
                        continue;
                    };
                    if version >= 4 {
                        // damage_buffer takes buffer coordinates.
                        marshal!(
                            self.surface,
                            9,
                            version,
                            rect.x as i32,
                            rect.y as i32,
                            rect.width as i32,
                            rect.height as i32
                        );
                    } else {
                        // damage takes surface-local coordinates.
                        let [x, y, width, height] = super::damage_to_logical(
                            rect,
                            [acquire.width, acquire.height],
                            self.state.logical.get(),
                        );
                        marshal!(self.surface, 2, version, x, y, width, height);
                    }
                }
            } else if version >= 4 {
                // damage_buffer takes buffer coordinates.
                marshal!(
                    self.surface,
                    9,
                    version,
                    0,
                    0,
                    acquire.width as i32,
                    acquire.height as i32
                );
            } else {
                // damage takes surface-local coordinates. Cover
                // the whole logical surface, which the buffer
                // region maps onto at any scale.
                let [logical_w, logical_h] = self.size();
                marshal!(self.surface, 2, version, 0, 0, logical_w, logical_h);
            }
            marshal!(self.surface, 6, version);
            // Hand the commit to the compositor now, without a sync
            // roundtrip. Nothing after a commit needs the roundtrip
            // proven complete: the next presents rewrite this buffer
            // only after its release event (the wait above), retired
            // pools are destroyed only after both releases, and
            // every other event this commit can raise (frame
            // callback, configure, close, input) is dispatched by
            // the normal wait/dispatch loop before the caller acts
            // on it. Flushing keeps the commit from sitting in the
            // client queue until that loop runs, so compositor-side
            // pacing starts here instead of a dispatch later. A
            // flush that would block falls back to the roundtrip,
            // which pumps events while it flushes.
            let mut pump = false;
            loop {
                if wl_display_flush(self.display) >= 0 {
                    break;
                }
                match io::Error::last_os_error().kind() {
                    ErrorKind::Interrupted => continue,
                    ErrorKind::WouldBlock => {
                        pump = true;
                        break;
                    }
                    _ => return Err(Error::Disconnected),
                }
            }
            if pump && wl_display_roundtrip(self.display) < 0 {
                return Err(Error::Disconnected);
            }
            // Fold in events the compositor already queued behind
            // this commit (configure, focus enter, input, buffer
            // releases) before the caller acts on the frame. The
            // wait loop dispatches again before it blocks, so this
            // only brings focus and input state current now, while
            // the commit is fresh, instead of one redraw later.
            if wl_display_dispatch_pending(self.display) < 0 || self.state.failed.get() {
                return Err(Error::Disconnected);
            }
            pool.next = 1 - index;
            drop(slot);
            self.finish_retired_if_released();
            self.note_presented();
            Ok(())
        }
    }

    /// Begin a direct presentation frame in the rasterizer byte
    /// order. Returns `None` when the compositor does not
    /// advertise that format, so the caller falls back to the
    /// copied presents, and likewise when a size change skips
    /// the frame. The returned token names the released buffer
    /// half the caller may fill.
    pub(crate) fn cpu_begin(
        &self,
        width: u32,
        height: u32,
    ) -> DrawResult<Option<super::CpuBufferToken>> {
        if self.state.shm_format.get() != SHM_FORMAT_ABGR8888 {
            return Ok(None);
        }
        self.cpu_acquire(width, height, SHM_FORMAT_ABGR8888)
    }

    /// Begin a direct frame in the requested premultiplied
    /// layout, when the compositor advertised the matching
    /// shared-memory format. An existing pool in the other
    /// layout is replaced by the acquire, as on a resize.
    pub(crate) fn cpu_begin_with_format(
        &self,
        width: u32,
        height: u32,
        requested: crate::PixelFormat,
    ) -> DrawResult<Option<super::CpuBufferToken>> {
        let Some(format) = direct_shm_format(
            requested,
            self.state.shm_format.get() == SHM_FORMAT_ABGR8888,
            self.state.shm_argb_advertised.get(),
        ) else {
            return Ok(None);
        };
        self.cpu_acquire(width, height, format)
    }

    /// Abandon the active frame without presenting it. The
    /// buffer stays released and unflipped, so the next acquire
    /// reuses the same half. When the acquire replaced the
    /// pool, abandoning rolls the replacement back instead.
    /// The previous pool is still attached and its buffers
    /// release only after a replacement commit, which will
    /// never come for a dropped frame. Leaving it retired
    /// would make the next acquire wait for those releases
    /// before it can commit anything.
    pub(crate) fn cpu_abandon(&self) {
        self.state.cpu_frame_active.set(false);
        // An abandoned frame presents nothing, so an unlocked
        // request it carried can never complete on a present.
        // Consume the request and redraw instead, like a skip.
        if self.state.frame_requested.replace(false) {
            self.state.dirty.set(true);
        }
        if cpu_abandon_rolls_back(
            self.state.cpu_pool_switched.get(),
            self.cpu_retired.borrow().is_some(),
        ) {
            self.rollback_cpu_pool();
        }
    }

    /// Restore the pool a replacement retired and destroy the
    /// replacement. Runs only when no commit presented through
    /// the replacement, so its buffers were never attached and
    /// no frame is in flight on it. The restored pool keeps
    /// the surface's last committed frame attached, exactly
    /// as if the replacement acquire had not happened.
    fn rollback_cpu_pool(&self) {
        self.state.cpu_pool_switched.set(false);
        if let Some(new_pool) = self.restore_retired_cpu_pool() {
            // SAFETY: The replacement was installed by the
            // acquire that the caller just abandoned (or that
            // a size change skipped), and no commit attached
            // either of its buffers. Destroying it follows the
            // same protocol destructors and roundtrip as every
            // other pool release, and the mapping was never
            // read by the compositor.
            unsafe { self.destroy_cpu_pool(&new_pool) };
        }
    }

    /// Ownership half of the rollback: take the retired pool
    /// back as the current pool, move its dispatcher
    /// registrations back to the current slots, and hand the
    /// replacement pool to the caller. Returns `None` when no
    /// pool is retired. Splitting the restore from the destroy
    /// lets tests pin the ownership cycle without a display.
    fn restore_retired_cpu_pool(&self) -> Option<CpuPool> {
        let old = self.cpu_retired.borrow_mut().take()?;
        let new_pool = self.cpu_pool.borrow_mut().take();
        self.move_cpu_slots::<2, 0>();
        *self.cpu_pool.borrow_mut() = Some(old);
        new_pool
    }

    /// Present one validated frame through a shared-memory
    /// buffer. The pool holds two frames and the presenter
    /// alternates between them, waiting for the chosen buffer
    /// release event before rewriting it, so a compositor that
    /// retains a buffer until its replacement arrives cannot
    /// deadlock the window thread. On resize the replacement
    /// pool is created and presented first. The old pool retires
    /// into a holding slot and is destroyed only after both of
    /// its buffers release, because a compositor may still be
    /// reading them and unmapping underneath it would fault. A
    /// size or scale change that lands during a wait skips this
    /// frame without attaching it. The input format selects
    /// how the copy reads the source bytes; the copy into the
    /// buffer half differs, nothing else does. With damage
    /// named, the copy still covers the whole frame, because
    /// the buffer half holds the frame from two presents ago
    /// and only the damage against the previous frame is
    /// known; the rectangles narrow the commit damage instead.
    pub(super) fn present_frame<'a, D: super::DamageArg<'a>>(
        &self,
        pixels: &[u8],
        width: u32,
        height: u32,
        format: crate::PixelFormat,
        damage: D,
    ) -> DrawResult {
        let wl_format = self.state.shm_format.get();
        let Some(acquire) = self.cpu_acquire(width, height, wl_format)? else {
            return Ok(());
        };
        // SAFETY: Acquire handed out this pool region for the
        // caller validated `pixels` slice, which holds exactly
        // `acquire.len` bytes at this size.
        unsafe {
            let region = core::slice::from_raw_parts_mut(acquire.ptr, acquire.len);
            super::copy_present_pixels(
                region,
                pixels,
                format,
                acquire.format != SHM_FORMAT_ABGR8888,
            );
        }
        if D::DAMAGED {
            // A pool the acquire just created, first or
            // replacement, widens inside the commit, so the
            // rectangles pass through as named.
            let damage = match damage.rects() {
                Some(rects) => super::Damage::Rects(rects),
                None => super::Damage::Full,
            };
            self.cpu_commit(&acquire, damage)
        } else {
            self.cpu_commit(&acquire, super::FullDamage)
        }
    }

    /// Move the two dispatcher registrations of one pool between
    /// the current slots (0, 1) and the retired slots (2, 3), so a
    /// release event still finds its slot whichever pool owns the
    /// buffer. Moving back restores the same pair on failure.
    fn move_cpu_slots<const FROM: usize, const TO: usize>(&self) {
        for i in 0..2 {
            self.state.cpu_buffers[TO + i]
                .set(self.state.cpu_buffers[FROM + i].replace(null_mut()));
            self.state.cpu_released[TO + i].set(self.state.cpu_released[FROM + i].get());
        }
    }

    fn cpu_acquire_inner(
        &self,
        width: u32,
        height: u32,
        format: u32,
    ) -> DrawResult<Option<super::CpuBufferToken>> {
        // SAFETY: The window thread owns this connection. The
        // pools are only touched here and in Drop, which keeps
        // each memfd mapping, its wl_shm_pool and its wl_buffers
        // in step: a mapping lives exactly as long as its pool,
        // buffers are only rewritten after their release event,
        // and every proxy lives until its pool is retired and
        // destroyed. Pixel bytes come from the caller validated
        // by `Window::present_pixels` to match width and height
        // within the native representable range.
        unsafe {
            // A configure processed by an earlier wait may have
            // changed the surface size since the caller rendered
            // this frame. Decide before touching pool ownership:
            // skipping after a replacement pool is installed
            // would strand the still-attached pool in the retired
            // slot, where the next resize waits for its release
            // before any replacement commit can happen.
            if self.size() != [width as i32, height as i32] {
                self.retire_frame_callback();
                return Ok(None);
            }
            let mut slot = self.cpu_pool.borrow_mut();
            let stale = slot.as_ref().is_none_or(|pool| {
                pool.width != width || pool.height != height || pool.format != format
            });
            let mut switched = false;
            if stale {
                let mut old = slot.take();
                drop(slot);
                // Finish the previously retired pool first. Its
                // replacement committed frames ago, so its
                // releases are no longer gated on a future commit.
                let previous = self.cpu_retired.borrow_mut().take();
                if let Some(previous) = previous {
                    if let Err(error) = self.wait_retired_releases() {
                        // Restore both owners so their raw
                        // resources stay tracked for a later
                        // retry or teardown instead of leaking
                        // through this frame's locals.
                        *self.cpu_retired.borrow_mut() = Some(previous);
                        if let Some(old) = old {
                            *self.cpu_pool.borrow_mut() = Some(old);
                        }
                        return Err(error);
                    }
                    // SAFETY: Both retired buffers have released.
                    self.destroy_cpu_pool(&previous);
                }
                if self.size() != [width as i32, height as i32] {
                    if let Some(old) = old {
                        *self.cpu_pool.borrow_mut() = Some(old);
                    }
                    self.retire_frame_callback();
                    return Ok(None);
                }
                // Move the old pool registrations to the retired
                // slots before the replacement overwrites the
                // current ones, then create and install the
                // replacement. This frame commits through the
                // replacement below, which is what lets the
                // compositor release the old buffers. They retire
                // after that commit, never before it.
                let retired_old = old.is_some();
                if retired_old {
                    self.move_cpu_slots::<0, 2>();
                    *self.cpu_retired.borrow_mut() = old.take();
                }
                match self.make_cpu_pool(width, height, format) {
                    Ok(new_pool) => {
                        slot = self.cpu_pool.borrow_mut();
                        *slot = Some(new_pool);
                        // No commit has presented through this
                        // pool yet, whether it replaced a retired
                        // one or is the first pool at all, so the
                        // next commit widens its damage to the
                        // whole frame: no previous frame bounds
                        // what the compositor must repaint. The
                        // commit clears this. Only a replacement
                        // also sets the local flag, because only
                        // it must roll back when this frame is
                        // dropped or skipped, restoring the
                        // retired pool whose attached buffers
                        // release only after a replacement commit.
                        self.state.cpu_pool_switched.set(true);
                        switched = retired_old;
                    }
                    Err(e) => {
                        if retired_old {
                            // Move the registrations and the pool
                            // back so the restored pool stays tracked.
                            self.move_cpu_slots::<2, 0>();
                            *self.cpu_pool.borrow_mut() = self.cpu_retired.borrow_mut().take();
                        }
                        return Err(e);
                    }
                }
            }
            let pool = slot.as_mut().expect("pool just created");
            let index = pool.next;
            self.wait_cpu_released(&[index])?;
            // A resize or scale change processed during the wait
            // invalidates this frame size. Skip the attach and
            // let the redraw it raises present at the new size.
            // Retire the outstanding frame callback first: it was
            // requested before this present, and leaving it live
            // would suppress the queued redraw forever because
            // no commit remains to complete it.
            if self.size() != [width as i32, height as i32] {
                self.retire_frame_callback();
                if switched {
                    // This acquire installed the replacement but
                    // no commit will present through it. Roll
                    // back like an abandoned frame instead of
                    // stranding the still-attached old pool in
                    // the retired slot.
                    drop(slot);
                    self.rollback_cpu_pool();
                } else {
                    self.finish_retired_if_released();
                }
                return Ok(None);
            }
            let acquire = super::CpuBufferToken {
                index,
                ptr: pool.map.add(index * pool.len),
                len: pool.len,
                width,
                height,
                format,
            };
            drop(slot);
            Ok(Some(acquire))
        }
    }

    /// Wait until every named buffer half has released,
    /// dispatching events meanwhile. A sync roundtrip does not
    /// prove release, since the compositor may still be reading.
    /// A close racing the wait ends it with Disconnected instead
    /// of blocking the window thread forever.
    fn wait_cpu_released(&self, slots: &[usize]) -> DrawResult {
        while slots
            .iter()
            .any(|&slot| !self.state.cpu_released[slot].get())
        {
            self.dispatch()?;
            if self.state.close.get() {
                return Err(Error::Disconnected);
            }
        }
        Ok(())
    }

    /// Wait until both retired-pool buffers have released. A
    /// close racing the wait ends it with Disconnected and
    /// leaves the retired pool installed for Drop to release.
    fn wait_retired_releases(&self) -> DrawResult {
        self.wait_cpu_released(&[2, 3])
    }

    /// Destroy the retired pool when both of its buffers have
    /// already released. Non-blocking: an unreleased pool stays
    /// installed for the next resize or for Drop.
    fn finish_retired_if_released(&self) {
        if self.state.cpu_released[2].get()
            && self.state.cpu_released[3].get()
            && let Some(old) = self.cpu_retired.borrow_mut().take()
        {
            // SAFETY: Both buffers have released.
            unsafe { self.destroy_cpu_pool(&old) };
        }
    }

    /// Release one CPU presentation pool. Protocol destructors go
    /// out with the destroy flag first so the compositor drops its
    /// references. The flag already frees each proxy on the
    /// client side, so no `wl_proxy_destroy` follows. Pool
    /// opcodes follow the generated header order: create_buffer
    /// (0), destroy (1), resize (2).
    ///
    /// # Safety
    /// `pool` holds proxies of this connection and a mapping of
    /// exactly twice `pool.len` bytes. No frame may be in flight
    /// on it.
    unsafe fn destroy_cpu_pool(&self, pool: &CpuPool) {
        unsafe {
            for &buffer in &pool.buffers {
                for cell in &self.state.cpu_buffers {
                    if cell.get() == buffer {
                        cell.set(null_mut());
                    }
                }
                let buffer_version = wl_proxy_get_version(buffer);
                wl_proxy_marshal_flags(buffer, 0, null(), buffer_version, 1);
            }
            wl_proxy_marshal_flags(pool.pool, 1, null(), 1, 1);
            // Let the compositor process the destructors before
            // the mapping goes away. Best effort: a broken
            // connection is already gone at this point.
            let _ = wl_display_roundtrip(self.display);
            munmap(pool.map.cast(), pool.len * 2);
        }
    }

    /// Create the shared-memory pool for one frame size, with two
    /// buffers in one mapping, registered in the current
    /// dispatcher slots.
    ///
    /// # Safety
    /// `width` and `height` are nonzero, positive in i32, and
    /// their doubled byte count fits the i32 pool size argument.
    /// The caller checked both through `present_len`. Slots 0
    /// and 1 are free.
    unsafe fn make_cpu_pool(&self, width: u32, height: u32, format: u32) -> DrawResult<CpuPool> {
        unsafe {
            let len = (width as usize) * (height as usize) * 4;
            let total = len * 2;
            let shm = self.state.shm.get();
            if shm.is_null() {
                return Err(Error::MissingProtocol);
            }
            let fd = memfd_create(c"risco-soft".as_ptr(), 1);
            if fd < 0 {
                return Err(Error::SurfaceCreation);
            }
            let fail = |pool: Ptr| -> DrawResult<CpuPool> {
                if !pool.is_null() {
                    wl_proxy_destroy(pool);
                }
                Err(Error::SurfaceCreation)
            };
            if ftruncate(fd, total as i64) != 0 {
                close(fd);
                return fail(null_mut());
            }
            // PROT_READ | PROT_WRITE, MAP_SHARED.
            let map = mmap(null_mut(), total, 3, 1, fd, 0);
            if (map as usize) == usize::MAX {
                close(fd);
                return fail(null_mut());
            }
            let pool = wl_proxy_marshal_flags(
                shm,
                0,
                &wl_shm_pool_interface,
                1,
                0,
                null_mut::<c_void>(),
                fd,
                total as i32,
            );
            close(fd);
            if pool.is_null() {
                munmap(map, total);
                return fail(null_mut());
            }
            let mut buffers = [null_mut::<c_void>(); 2];
            for (index, buffer) in buffers.iter_mut().enumerate() {
                *buffer = wl_proxy_marshal_flags(
                    pool,
                    0,
                    &wl_buffer_interface,
                    1,
                    0,
                    null_mut::<c_void>(),
                    (index * len) as i32,
                    width as i32,
                    height as i32,
                    (width * 4) as i32,
                    format as i32,
                );
                let registered = !buffer.is_null() && {
                    self.state.watch(&self.state.cpu_buffers[index], *buffer);
                    !self.state.failed.get()
                };
                if !registered {
                    // A null buffer never reached its slot. A
                    // watch failure left the new buffer registered
                    // in it, and earlier buffers are live and
                    // registered either way.
                    if !buffer.is_null() {
                        self.state.cpu_buffers[index].set(null_mut());
                        wl_proxy_destroy(*buffer);
                    }
                    for (made_index, &made) in buffers[..index].iter().enumerate() {
                        self.state.cpu_buffers[made_index].set(null_mut());
                        wl_proxy_destroy(made);
                    }
                    munmap(map, total);
                    return fail(pool);
                }
                self.state.cpu_released[index].set(true);
            }
            Ok(CpuPool {
                pool,
                buffers,
                next: 0,
                map: map.cast(),
                len,
                width,
                height,
                format,
            })
        }
    }
}

impl Connection {
    pub fn poll(&self) -> DrawResult<Event> {
        // The prepare/flush/poll/read turn at zero timeout, not
        // wl_display_dispatch_timeout: that symbol only exists
        // in libwayland 1.24 and newer, and linking against an
        // older system library must keep working.
        self.dispatch_timed(Some(Duration::ZERO), None)?;
        #[cfg(feature = "wake")]
        if self.state.callback.get().is_null() && self.state.wake.poll()? {
            self.state.dirty.set(true);
        }
        Ok(self.pending())
    }

    pub(super) fn pacing(&self) -> Pacing {
        self.state.pacing.get()
    }

    pub fn request_frame(&self) -> DrawResult {
        // Unlocked pacing creates no callback object: the request
        // is a flag a presented frame completes in pending, so a
        // fast loop sends no callback traffic to the compositor.
        // A second call while one is outstanding coalesces, exactly
        // like the callback path below.
        if self.state.pacing.get() == Pacing::Unlocked {
            if !self.state.frame_requested.get() {
                self.state.frame_requested.set(true);
                self.state.presented.set(false);
            }
            return Ok(());
        }
        if !self.state.callback.get().is_null() {
            return Ok(());
        }
        // SAFETY: The surface is this connection's live proxy, and
        // the callback interface descriptor is immutable static data.
        unsafe {
            bind_new(
                &self.state,
                &self.state.callback,
                self.surface,
                3,
                &wl_callback_interface,
                1,
                None,
            );
        }
        if self.state.failed.get() {
            return Err(Error::FrameCallback);
        }
        self.state.presented.set(false);
        Ok(())
    }
}

#[cfg(feature = "embed")]
impl Connection {
    /// A non-owning shell over a host display and surface. Only the
    /// size and damage cells are live state. Nothing here dispatches,
    /// connects or destroys, and drop releases nothing.
    pub(super) fn borrowed(display: Ptr, surface: Ptr, size: [i32; 2]) -> Self {
        let state = State::default();
        state.set_logical(size);
        state.dirty.set(true);
        Self {
            display,
            surface,
            owned: false,
            state,
            #[cfg(feature = "soft-present")]
            cpu_pool: std::cell::RefCell::new(None),
            #[cfg(feature = "soft-present")]
            cpu_retired: std::cell::RefCell::new(None),
        }
    }

    pub(super) fn set_external_size(&self, size: [i32; 2]) {
        self.state.set_logical(size);
        self.state.dirty.set(true);
    }

    pub(super) fn mark_external_damage(&self) {
        self.state.dirty.set(true);
    }

    pub(super) fn external_damaged(&self) -> bool {
        self.state.dirty.get()
    }

    pub(super) fn clear_external_damage(&self) {
        self.state.dirty.set(false);
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        #[cfg(feature = "embed")]
        if !self.owned {
            return;
        }
        let s = &self.state;
        #[cfg(feature = "soft-present")]
        for slot in [&self.cpu_retired, &self.cpu_pool] {
            if let Some(pool) = slot.borrow_mut().take() {
                // SAFETY: No present is in flight while the connection
                // drops on the window thread. Teardown destroys
                // without waiting: the disconnect right below ends
                // the compositor side either way.
                unsafe { self.destroy_cpu_pool(&pool) };
            }
        }
        // A drag offer is the pending offer it claimed, so the
        // two slots can name one proxy. Clear the alias before
        // the destroy list below reads both.
        #[cfg(feature = "clipboard")]
        if s.drag_offer.get() == s.pending_offer.get() {
            s.drag_offer.set(null_mut());
        }
        unsafe {
            for slot in &s.outputs.borrow().slots {
                if !slot.proxy.is_null() {
                    wl_proxy_destroy(slot.proxy);
                }
            }
            for proxy in [
                #[cfg(feature = "gestures")]
                s.gestures.swipe.get(),
                #[cfg(feature = "gestures")]
                s.gestures.pinch.get(),
                #[cfg(feature = "gestures")]
                s.gestures.manager.get(),
                s.callback.get(),
                // The decoration object must die before its toplevel.
                s.decoration.get(),
                s.top.get(),
                s.xdg.get(),
                #[cfg(feature = "input")]
                s.text_input.get(),
                #[cfg(feature = "input")]
                s.cursor_device.get(),
                s.fractional_scale.get(),
                s.viewport.get(),
                self.surface,
                s.keyboard.get(),
                #[cfg(feature = "input")]
                s.pointer.get(),
                // Clipboard children die before the seat and
                // manager they were created from. Plain proxy
                // destruction is enough at disconnect.
                #[cfg(feature = "clipboard")]
                s.data_source.get(),
                #[cfg(feature = "clipboard")]
                s.retired_source.get(),
                #[cfg(feature = "clipboard")]
                s.data_offer.get(),
                #[cfg(feature = "clipboard")]
                s.pending_offer.get(),
                #[cfg(feature = "clipboard")]
                s.drag_offer.get(),
                #[cfg(feature = "clipboard")]
                s.data_device.get(),
                s.seat.get(),
                #[cfg(feature = "clipboard")]
                s.data_manager.get(),
                s.wm.get(),
                s.decoration_manager.get(),
                s.fractional_manager.get(),
                #[cfg(feature = "input")]
                s.text_input_manager.get(),
                #[cfg(feature = "input")]
                s.cursor_manager.get(),
                s.viewporter.get(),
                s.compositor.get(),
                #[cfg(feature = "soft-present")]
                s.shm.get(),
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

#[cfg(feature = "ime")]
fn logical_caret(s: &State, [x, y, w, h]: [i32; 4]) -> [i32; 4] {
    let [pw, ph] = s.pixels.get();
    let [lw, lh] = s.logical.get();
    let map = |v: i32, p: i32, l: i32| {
        (i64::from(v) * i64::from(l) / i64::from(p.max(1)))
            .clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
    };
    [
        map(x, pw, lw),
        map(y, ph, lh),
        map(w, pw, lw).max(1),
        map(h, ph, lh).max(1),
    ]
}

#[cfg(feature = "ime")]
mod composition;
#[cfg(feature = "gestures")]
mod gestures;

#[cfg(test)]
mod tests {
    #[cfg(feature = "input")]
    use super::super::input::{INPUT_QUEUE_CAPACITY, Key, PointerButton};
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

    fn uint(value: u32) -> Argument {
        Argument { uint: value }
    }

    #[cfg(feature = "soft-present")]
    #[test]
    fn direct_shm_format_matches_the_advertised_premultiplied_layout() {
        use crate::PixelFormat;
        // Each premultiplied layout qualifies only with its own
        // advertised format, and straight layouts never qualify
        // for a buffer the compositor reads as premultiplied.
        for (abgr, argb) in [(false, false), (true, false), (false, true), (true, true)] {
            assert_eq!(
                direct_shm_format(PixelFormat::Rgba8Premultiplied, abgr, argb),
                abgr.then_some(SHM_FORMAT_ABGR8888)
            );
            assert_eq!(
                direct_shm_format(PixelFormat::Bgra8Premultiplied, abgr, argb),
                argb.then_some(SHM_FORMAT_ARGB8888)
            );
            assert_eq!(
                direct_shm_format(PixelFormat::Rgba8Straight, abgr, argb),
                None
            );
            assert_eq!(
                direct_shm_format(PixelFormat::Bgra8Straight, abgr, argb),
                None
            );
        }
    }

    #[cfg(feature = "soft-present")]
    #[test]
    fn abandon_rolls_back_only_an_uncommitted_pool_replacement() {
        // No replacement installed: abandoning keeps the pool.
        assert!(!cpu_abandon_rolls_back(false, false));
        assert!(!cpu_abandon_rolls_back(false, true));
        // A replacement whose previous pool retired must roll
        // back, or the next acquire waits for releases that
        // only a replacement commit could produce.
        assert!(cpu_abandon_rolls_back(true, true));
        // A switched flag without a retired pool has nothing
        // attached to restore.
        assert!(!cpu_abandon_rolls_back(true, false));
    }

    #[cfg(feature = "soft-present")]
    #[test]
    fn first_pool_commit_widens_named_damage_to_the_whole_frame() {
        use super::super::{Damage, DamageRect, FullDamage};
        let rects = [DamageRect::new(1, 2, 3, 4)];
        // A pool created since the last commit, the first one
        // included, has no previous frame for the rectangles
        // to differ from, so the commit damages everything.
        assert_eq!(cpu_commit_rects(true, Damage::Rects(&rects)), None);
        assert_eq!(cpu_commit_rects(true, Damage::Full), None);
        // Once a commit presented through the pool, named
        // rectangles pass through and full stays full.
        assert_eq!(
            cpu_commit_rects(false, Damage::Rects(&rects)),
            Some(rects.as_slice())
        );
        assert_eq!(cpu_commit_rects(false, Damage::Full), None);
        // The plain presents' argument never narrows either.
        assert_eq!(cpu_commit_rects(false, FullDamage), None);
    }

    #[cfg(feature = "soft-present")]
    #[test]
    fn abandoned_pool_replacement_restores_the_retired_pool_repeatedly() {
        // The destroy half needs a live display, so this pins
        // the ownership half: after a format-switching acquire
        // installs a replacement pool and retires the attached
        // one, restoring puts the attached pool back current,
        // moves its registrations back to slots 0 and 1, and
        // hands the replacement pool out. Fifty cycles prove
        // the restore leaves no residue for the next acquire.
        let connection = fake_connection();
        let s = &connection.state;
        let old_buffers = [fake(s, 8), fake(s, 16)];
        let new_buffers = [fake(s, 24), fake(s, 32)];
        let make_pool = |buffers: [Ptr; 2], format: u32| CpuPool {
            pool: null_mut(),
            buffers,
            next: 0,
            map: null_mut(),
            len: 16,
            width: 2,
            height: 2,
            format,
        };
        for _cycle in 0..50 {
            *connection.cpu_pool.borrow_mut() = Some(make_pool(new_buffers, SHM_FORMAT_ARGB8888));
            *connection.cpu_retired.borrow_mut() =
                Some(make_pool(old_buffers, SHM_FORMAT_ABGR8888));
            for (i, &buffer) in new_buffers.iter().enumerate() {
                s.cpu_buffers[i].set(buffer);
            }
            for (i, &buffer) in old_buffers.iter().enumerate() {
                s.cpu_buffers[2 + i].set(buffer);
            }
            for (i, released) in [true, true, false, true].iter().enumerate() {
                s.cpu_released[i].set(*released);
            }
            s.cpu_pool_switched.set(true);
            s.cpu_frame_active.set(true);
            assert!(cpu_abandon_rolls_back(
                s.cpu_pool_switched.get(),
                connection.cpu_retired.borrow().is_some(),
            ));
            let new_pool = connection
                .restore_retired_cpu_pool()
                .expect("replacement pool");
            assert_eq!(new_pool.format, SHM_FORMAT_ARGB8888);
            assert_eq!(new_pool.buffers, new_buffers);
            let (restored_format, restored_buffers) = {
                let restored = connection.cpu_pool.borrow();
                let restored = restored.as_ref().expect("restored pool");
                (restored.format, restored.buffers)
            };
            assert_eq!(restored_format, SHM_FORMAT_ABGR8888);
            assert_eq!(restored_buffers, old_buffers);
            assert!(connection.cpu_retired.borrow().is_none());
            assert_eq!(
                [s.cpu_buffers[0].get(), s.cpu_buffers[1].get()],
                old_buffers
            );
            assert!(s.cpu_buffers[2].get().is_null());
            assert!(s.cpu_buffers[3].get().is_null());
            assert_eq!(
                [
                    s.cpu_released[0].get(),
                    s.cpu_released[1].get(),
                    s.cpu_released[2].get(),
                    s.cpu_released[3].get()
                ],
                [false, true, false, true]
            );
        }
        // Abandoning without a switch never touches the pools.
        *connection.cpu_retired.borrow_mut() = Some(make_pool(old_buffers, SHM_FORMAT_ABGR8888));
        s.cpu_pool_switched.set(false);
        s.cpu_frame_active.set(true);
        connection.cpu_abandon();
        assert!(!s.cpu_frame_active.get());
        assert!(connection.cpu_retired.borrow().is_some());
        // The null display was never connected, so Drop must not run.
        std::mem::forget(connection);
    }

    fn int(value: i32) -> Argument {
        Argument { int: value }
    }

    #[cfg(feature = "input")]
    fn fixed(value: f32) -> Argument {
        Argument {
            fixed: fixed_of(value),
        }
    }

    fn object(proxy: Ptr) -> Argument {
        Argument { object: proxy }
    }

    fn wl_array(array: &mut WlArray) -> Argument {
        Argument {
            array: std::ptr::from_mut(array),
        }
    }

    #[cfg(feature = "input")]
    fn focused_keyboard(s: &State) -> Ptr {
        let keyboard = fake(s, 8);
        s.keyboard.set(keyboard);
        s.input.borrow_mut().set_keyboard_focused(true);
        keyboard
    }

    #[cfg(feature = "input")]
    fn keyboard_and_surface(s: &State) -> (Ptr, Ptr) {
        let keyboard = fake(s, 8);
        let surface = fake(s, 16);
        s.keyboard.set(keyboard);
        s.surface.set(surface);
        (keyboard, surface)
    }

    #[cfg(any(feature = "ime", feature = "gestures"))]
    fn private_wire(interface: &'static Interface, run: impl FnOnce(&Connection, Ptr)) -> Vec<u8> {
        use std::{io::Read, os::fd::IntoRawFd, os::unix::net::UnixStream};
        unsafe extern "C" {
            fn wl_display_connect_to_fd(fd: i32) -> Ptr;
            fn wl_proxy_create(factory: Ptr, interface: *const Interface) -> Ptr;
        }
        let (client, mut peer) = UnixStream::pair().unwrap();
        let mut bytes = Vec::new();
        // SAFETY: The private socket transfers to libwayland. The connection
        // owns the display and its proxy until all requests have been flushed.
        unsafe {
            let display = wl_display_connect_to_fd(client.into_raw_fd());
            assert!(!display.is_null());
            let mut connection = fake_connection();
            connection.display = display;
            let proxy = wl_proxy_create(display, interface);
            assert!(!proxy.is_null());
            run(&connection, proxy);
            assert!(wl_display_flush(display) >= 0);
        }
        peer.read_to_end(&mut bytes).unwrap();
        bytes
    }

    #[cfg(feature = "gestures")]
    #[test]
    fn removing_gesture_manager_cancels_active_swipe_once() {
        use crate::{Gesture, GesturePhase};
        private_wire(&gestures::SWIPE, |connection, swipe| {
            let s = &connection.state;
            s.gestures.swipe.set(swipe);
            s.gestures.global.set(17);
            s.registry.set(fake(s, 8));
            s.surface.set(fake(s, 16));
            // SAFETY: The begin and registry removal payloads match their wire layouts.
            unsafe {
                send(
                    s,
                    swipe,
                    0,
                    &[uint(1), uint(2), object(s.surface.get()), uint(3)],
                );
                send(s, s.registry.get(), 1, &[uint(17)]);
                send(s, s.registry.get(), 1, &[uint(17)]);
            }
            s.registry.set(null_mut());
            assert_eq!(
                queued(s),
                [GesturePhase::Begin, GesturePhase::Cancel].map(|phase| InputEvent::Gesture {
                    phase,
                    gesture: Gesture::Swipe { delta: [0.; 2] }
                })
            );
        });
    }

    #[cfg(feature = "ime")]
    #[test]
    fn first_caret_joins_enable_and_motion_preserves_composition() {
        // SAFETY: Enter and leave each carry one opaque surface argument.
        let bytes = private_wire(&TEXT_INPUT, |connection, proxy| unsafe {
            let s = &connection.state;
            s.text_input.set(proxy);
            s.set_logical([100, 100]);
            send(s, proxy, 0, &[object(fake(s, 16))]);
            connection.set_ime_cursor(Some([3, 4, 1, 16])).unwrap();
            connection.set_ime_cursor(Some([5, 4, 1, 16])).unwrap();
            s.set_scale120(240);
            connection.set_ime_cursor(Some([5, 4, 1, 16])).unwrap();
            connection.set_ime_cursor(None).unwrap();
            send(s, proxy, 1, &[object(fake(s, 16))]);
            connection.set_ime_cursor(Some([7, 4, 1, 16])).unwrap();
            send(s, proxy, 0, &[object(fake(s, 16))]);
        });
        let mut wire = bytes.as_slice();
        let mut ops = Vec::new();
        while !wire.is_empty() {
            let header = u32::from_ne_bytes(wire[4..8].try_into().unwrap());
            if ops.len() == 7 {
                assert_eq!(header as u16, 6);
                let coords = wire[8..24]
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .copied()
                    .map(i32::from_ne_bytes);
                assert!(coords.eq([2, 2, 1, 8]));
            }
            ops.push(header as u16);
            let len = (header >> 16) as usize;
            assert!(len >= 8);
            wire = &wire[len..];
        }
        assert_eq!(ops, [1, 7, 1, 6, 7, 6, 7, 6, 7, 1, 7, 2, 7, 1, 6, 7]);
    }

    fn fake_connection() -> Connection {
        Connection {
            display: null_mut(),
            surface: null_mut(),
            #[cfg(feature = "embed")]
            owned: true,
            state: State::default(),
            #[cfg(feature = "soft-present")]
            cpu_pool: std::cell::RefCell::new(None),
            #[cfg(feature = "soft-present")]
            cpu_retired: std::cell::RefCell::new(None),
        }
    }

    #[cfg(feature = "input")]
    fn pointer_and_surface(s: &State) -> (Ptr, Ptr) {
        let pointer = fake(s, 8);
        let surface = fake(s, 16);
        s.pointer.set(pointer);
        s.surface.set(surface);
        (pointer, surface)
    }

    #[cfg(feature = "input")]
    fn key(s: &State, keyboard: Ptr, code: u32, action: u32) {
        let args = [uint(0), uint(0), uint(code), uint(action)];
        // SAFETY: This mirrors the four uint arguments of wl_keyboard.key.
        unsafe { send(s, keyboard, 3, &args) };
    }

    #[cfg(feature = "input")]
    fn keyboard_enter(s: &State, keyboard: Ptr, surface: Ptr, codes: &[u32]) {
        let mut array = WlArray {
            size: codes.len() * 4,
            alloc: codes.len() * 4,
            data: codes.as_ptr().cast(),
        };
        let enter = [uint(0), object(surface), wl_array(&mut array)];
        // SAFETY: This mirrors wl_keyboard.enter with the given held-key array.
        unsafe { send(s, keyboard, 1, &enter) };
    }

    #[cfg(feature = "input")]
    fn key_ev(code: Key, pressed: bool) -> InputEvent {
        InputEvent::Key { key: code, pressed }
    }

    #[cfg(feature = "input")]
    fn btn(button: PointerButton, pressed: bool) -> InputEvent {
        InputEvent::PointerButton { button, pressed }
    }

    #[cfg(feature = "input")]
    fn escape(pressed: bool) -> InputEvent {
        key_ev(Key::ESCAPE, pressed)
    }

    #[test]
    fn keyboard_actions_only_fire_on_press() {
        let s = State::default();
        let keyboard = fake(&s, 8);
        s.keyboard.set(keyboard);
        #[cfg(feature = "input")]
        s.input.borrow_mut().set_keyboard_focused(true);
        let key = |code, state| {
            let args = [uint(0), uint(0), uint(code), uint(state)];
            // SAFETY: This mirrors the four uint arguments of wl_keyboard.key.
            unsafe { send(&s, keyboard, 3, &args) };
        };
        key(57, 0);
        assert!(!s.space.get());
        #[cfg(feature = "input")]
        assert_eq!(queued(&s), [key_ev(Key::SPACE, false)]);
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
                key_ev(Key::SPACE, true),
                key_ev(Key::SPACE, true),
                key_ev(Key::ESCAPE, true),
            ]
        );
        key(57, 0);
        key(1, 0);
        #[cfg(feature = "input")]
        assert_eq!(
            queued(&s),
            [key_ev(Key::SPACE, false), key_ev(Key::ESCAPE, false),]
        );
    }

    #[cfg(feature = "input")]
    mod input_tests {
        use super::*;
        use std::io::Write;
        use std::os::unix::io::IntoRawFd;

        #[test]
        fn disabled_escape_is_an_ordinary_key_and_space_still_fires() {
            let s = State::default();
            let keyboard = focused_keyboard(&s);
            s.input.borrow_mut().set_close_on_escape(false);
            key(&s, keyboard, 1, 1);
            key(&s, keyboard, 1, 2);
            key(&s, keyboard, 1, 0);
            assert!(!s.close.get());
            assert_eq!(queued(&s), [escape(true), escape(true), escape(false)]);
            key(&s, keyboard, 57, 1);
            assert!(s.space.get());
            assert!(!s.close.get());
            assert_eq!(queued(&s), [key_ev(Key::SPACE, true)]);
        }

        #[test]
        fn toggling_escape_policy_while_held_never_closes_on_repeat() {
            let s = State::default();
            let keyboard = focused_keyboard(&s);
            // Press under the disabled policy, enable while held: the
            // repeat and the release are ordinary, only a fresh press
            // under the enabled policy closes.
            s.input.borrow_mut().set_close_on_escape(false);
            key(&s, keyboard, 1, 1);
            s.input.borrow_mut().set_close_on_escape(true);
            key(&s, keyboard, 1, 2);
            key(&s, keyboard, 1, 0);
            assert!(!s.close.get());
            assert_eq!(queued(&s), [escape(true), escape(true), escape(false)]);
            key(&s, keyboard, 1, 1);
            assert!(s.close.get());
            // Disabling after the close was received does not cancel it,
            // and the release still queues for draining after Close.
            s.input.borrow_mut().set_close_on_escape(false);
            assert!(s.close.get());
            key(&s, keyboard, 1, 0);
            assert_eq!(queued(&s), [escape(true), escape(false)]);
        }

        #[test]
        fn held_escape_at_focus_never_closes_under_either_policy() {
            for enabled in [true, false] {
                let s = State::default();
                let (keyboard, surface) = keyboard_and_surface(&s);
                s.input.borrow_mut().set_close_on_escape(enabled);
                let codes = [1_u32];
                keyboard_enter(&s, keyboard, surface, &codes);
                assert!(!s.close.get(), "enabled={enabled}");
                assert_eq!(
                    queued(&s),
                    [
                        InputEvent::HeldKey { key: Key::ESCAPE },
                        InputEvent::KeyboardEnter,
                    ],
                    "enabled={enabled}"
                );
                // A repeat of the held key is not a fresh press either.
                key(&s, keyboard, 1, 2);
                assert!(!s.close.get(), "enabled={enabled}");
                // Focus loss synthesizes the release before the leave.
                let leave = [uint(0), object(surface)];
                // SAFETY: This mirrors wl_keyboard.leave.
                unsafe { send(&s, keyboard, 2, &leave) };
                assert!(!s.close.get(), "enabled={enabled}");
                assert_eq!(
                    queued(&s),
                    [escape(true), escape(false), InputEvent::KeyboardLeave],
                    "enabled={enabled}"
                );
                // Without focus a fresh press is dropped whole, policy
                // or not: no close, no event.
                s.input.borrow_mut().set_close_on_escape(true);
                key(&s, keyboard, 1, 1);
                assert!(!s.close.get(), "enabled={enabled}");
                assert!(queued(&s).is_empty(), "enabled={enabled}");
            }
        }

        #[cfg(feature = "gestures")]
        #[test]
        fn pinch_is_relative_and_scoped_to_the_surface() {
            use crate::{Gesture, GesturePhase};
            let s = State::default();
            let (_, surface) = keyboard_and_surface(&s);
            let pinch = fake(&s, 32);
            s.gestures.pinch.set(pinch);
            let update = [uint(3), fixed(0.), fixed(0.), fixed(1.5), fixed(90.)];
            // SAFETY: Each argument array follows the v1 pinch descriptor.
            unsafe {
                send(&s, pinch, 1, &update);
                assert!(queued(&s).is_empty());
                send(&s, pinch, 0, &[uint(1), uint(2), object(surface), uint(2)]);
                send(&s, pinch, 1, &update);
                send(&s, pinch, 1, &update);
                send(&s, pinch, 2, &[uint(4), uint(5), int(1)]);
            }
            let events = queued(&s);
            assert_eq!(events.len(), 4);
            assert!(matches!(
                events[0],
                InputEvent::Gesture {
                    phase: GesturePhase::Begin,
                    ..
                }
            ));
            assert!(
                matches!(events[1],InputEvent::Gesture{gesture:Gesture::Pinch{scale:1.5,rotation,..},..} if rotation==std::f32::consts::FRAC_PI_2)
            );
            assert!(matches!(
                events[2],
                InputEvent::Gesture {
                    gesture: Gesture::Pinch { scale: 1., .. },
                    ..
                }
            ));
            assert!(matches!(
                events[3],
                InputEvent::Gesture {
                    phase: GesturePhase::Cancel,
                    ..
                }
            ));
        }

        #[cfg(feature = "ime")]
        #[test]
        fn portuguese_ime_commit_follows_preedit() {
            let s = State::default();
            focused_keyboard(&s);
            s.input.borrow_mut().ime = Some([0, 0, 1, 20]);
            let input = fake(&s, 24);
            s.text_input.set(input);
            // SAFETY: Text input v3 strings are live C strings for the dispatch.
            unsafe {
                send(
                    &s,
                    input,
                    2,
                    &[
                        Argument {
                            string: c"ã".as_ptr(),
                        },
                        int(0),
                        int(2),
                    ],
                );
                assert!(queued(&s).is_empty());
                send(&s, input, 5, &[uint(1)]);
                send(
                    &s,
                    input,
                    3,
                    &[Argument {
                        string: c"ação".as_ptr(),
                    }],
                );
                send(&s, input, 5, &[uint(2)]);
            }
            let events = queued(&s);
            assert!(
                matches!(events[0],InputEvent::TextPreedit{text,selection:Some([0,2])} if text.as_str()=="ã")
            );
            assert!(matches!(events[2],InputEvent::TextCommit{text} if text.as_str()=="ação"));
        }

        #[cfg(feature = "clipboard-image")]
        #[test]
        fn data_source_serves_bitmap_through_a_real_pipe() {
            use crate::platform::clipboard::{Payload, bitmap, make_pipe};
            use std::io::Read;
            use std::os::fd::IntoRawFd;
            let s = State::default();
            let source = fake(&s, 24);
            s.data_source.set(source);
            let image = crate::Image::new(1, 1, &[8, 32, 115, 42]).unwrap();
            s.clipboard_payload
                .replace(Payload::Bitmap(bitmap::encode(&image).unwrap()));
            let (rd, wr) = make_pipe().unwrap();
            // SAFETY: send consumes the write descriptor just as a compositor does.
            unsafe {
                send(
                    &s,
                    source,
                    1,
                    &[
                        Argument {
                            string: c"image/bmp".as_ptr(),
                        },
                        Argument {
                            fd: wr.into_raw_fd(),
                        },
                    ],
                );
            }
            let mut bytes = Vec::new();
            std::fs::File::from(rd).read_to_end(&mut bytes).unwrap();
            assert_eq!(bitmap::decode(&bytes).unwrap().pixels(), image.pixels());
        }

        #[test]
        fn commit_string_queues_one_event_per_scalar() {
            let s = State::default();
            let text_input = fake(&s, 24);
            s.text_input.set(text_input);
            let committed = [Argument {
                string: c"héllo".as_ptr(),
            }];
            // SAFETY: This mirrors commit_string with one string argument.
            unsafe { send(&s, text_input, 3, &committed) };
            assert!(queued(&s).is_empty(), "unfocused commits stay dropped");
            s.input.borrow_mut().set_keyboard_focused(true);
            // SAFETY: This mirrors commit_string with one string argument.
            unsafe { send(&s, text_input, 3, &committed) };
            assert_eq!(
                queued(&s),
                [
                    InputEvent::Text('h'),
                    InputEvent::Text('é'),
                    InputEvent::Text('l'),
                    InputEvent::Text('l'),
                    InputEvent::Text('o'),
                ]
            );
            // Preedit previews never reach the queue.
            let preedit = [
                Argument {
                    string: c"draft".as_ptr(),
                },
                int(0),
                int(5),
            ];
            // SAFETY: This mirrors preedit_string with string and two ints.
            unsafe { send(&s, text_input, 2, &preedit) };
            assert!(queued(&s).is_empty());
        }

        // Minimal dump-format keymap in the shape a compositor sends:
        // evdev keycodes, ALPHABETIC and FOUR_LEVEL types, a dead
        // acute key and ISO Level3 on Mod3 through the compat mapping
        // that binds it to the LevelThree virtual modifier.
        const TEST_KEYMAP: &[u8] = br##"xkb_keymap {
xkb_keycodes "evdev" {
		minimum = 8;
		maximum = 255;
		<AE01> = 10;
		<AD11> = 34;
		<AC01> = 38;
		<AC02> = 39;
		<AB08> = 59;
		<LFSH> = 50;
		<CAPS> = 66;
		<LVL3> = 92;
};
xkb_types "complete" {
virtual_modifiers NumLock,Alt,LevelThree,Super,LevelFive,Meta,Hyper=0x4000,ScrollLock=0x8000;
	type "ONE_LEVEL" { modifiers= none; level_name[1]= "Any"; };
	type "TWO_LEVEL" { modifiers= Shift; map[Shift]= 2; level_name[1]= "Base"; level_name[2]= "Shift"; };
	type "ALPHABETIC" { modifiers= Shift+Lock; map[Shift]= 2; map[Lock]= 2; level_name[1]= "Base"; level_name[2]= "Caps"; };
	type "FOUR_LEVEL" { modifiers= Shift+LevelThree; map[Shift]= 2; map[LevelThree]= 3; map[Shift+LevelThree]= 4; level_name[1]= "Base"; level_name[2]= "Shift"; level_name[3]= "AltGr"; level_name[4]= "ShiftAltGr"; };
};
xkb_symbols "test" {
	key <AE01> { [ 1, exclam ] };
	key <AD11> { [ dead_acute, dead_grave ] };
	key <AC01> { [ a, A ], symbols[Group2] = [ b, B ], symbols[Group3] = [ c, C ] };
	key <AC02> { [ s, S ] };
	key <AB08> { [ comma, less, degree, paragraph ] };
	key <LFSH> { [ Shift_L ] };
	key <CAPS> { [ Caps_Lock ] };
	key <LVL3> { [ ISO_Level3_Shift ] };
modifier_map Shift { <LFSH> };
modifier_map Lock { <CAPS> };
modifier_map Mod3 { <LVL3> };
};
xkb_compat "complete" {
	interpret ISO_Level3_Shift+Mod3 { virtualModifier = LevelThree; action = SetMods(modifiers = LevelThree); };
};
};
"##;

        /// Press and release one key, expecting the press to queue
        /// its key event plus `text` when it types, and the release
        /// to queue its key event alone.
        fn tap_expect(s: &State, keyboard: Ptr, code: Key, text: Option<char>) {
            key(s, keyboard, code.0, 1);
            let mut expected = vec![key_ev(code, true)];
            expected.extend(text.map(InputEvent::Text));
            assert_eq!(queued(s), expected);
            key(s, keyboard, code.0, 0);
            assert_eq!(queued(s), [key_ev(code, false)]);
        }

        fn send_keymap_fd(s: &State, keyboard: Ptr, fd: i32, size: u32) {
            let args = [uint(1), int(fd), uint(size)];
            // SAFETY: This mirrors wl_keyboard.keymap with format 1.
            unsafe { send(s, keyboard, 0, &args) };
        }

        fn send_keymap(s: &State, keyboard: Ptr, keymap: &[u8]) {
            let (mut write, read) = std::os::unix::net::UnixStream::pair().expect("socket pair");
            write.write_all(keymap).expect("keymap write");
            drop(write);
            send_keymap_fd(s, keyboard, read.into_raw_fd(), keymap.len() as u32);
        }

        /// Send a keymap held in a regular file whose offset sits at
        /// the end, the way a compositor leaves a memfd it wrote the
        /// keymap into, with NUL padding inside the announced size.
        fn send_keymap_at_eof(s: &State, keyboard: Ptr, contents: &[u8]) {
            let path =
                std::env::temp_dir().join(format!("risco-keymap-test-{}", std::process::id()));
            let mut file = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(true)
                .open(&path)
                .expect("keymap test file");
            file.write_all(contents).expect("keymap write");
            file.write_all(&[0, 0, 0]).expect("keymap padding");
            send_keymap_fd(s, keyboard, file.into_raw_fd(), (contents.len() + 3) as u32);
            let _ = std::fs::remove_file(&path);
        }

        fn send_modifiers(
            s: &State,
            keyboard: Ptr,
            depressed: u32,
            latched: u32,
            locked: u32,
            group: u32,
        ) {
            let args = [
                uint(0),
                uint(depressed),
                uint(latched),
                uint(locked),
                uint(group),
            ];
            // SAFETY: This mirrors wl_keyboard.modifiers.
            unsafe { send(s, keyboard, 4, &args) };
        }

        fn send_commit(s: &State, text_input: Ptr, text: &CStr) {
            let args = [Argument {
                string: text.as_ptr(),
            }];
            // SAFETY: This mirrors commit_string with one string argument.
            unsafe { send(s, text_input, 3, &args) };
        }

        #[test]
        fn key_press_types_through_keymap_without_text_input() {
            let s = State::default();
            let keyboard = focused_keyboard(&s);
            send_keymap(&s, keyboard, TEST_KEYMAP);
            // Plain press: the evdev code alone queues Key and Text.
            tap_expect(&s, keyboard, Key::A, Some('a'));
            // Shift comes through the modifiers event that follows the
            // shift key event, as the protocol orders them.
            key(&s, keyboard, Key::LEFT_SHIFT.0, 1);
            assert_eq!(queued(&s), [key_ev(Key::LEFT_SHIFT, true)]);
            send_modifiers(&s, keyboard, 1, 0, 0, 0);
            tap_expect(&s, keyboard, Key::A, Some('A'));
            send_modifiers(&s, keyboard, 0, 0, 0, 0);
            key(&s, keyboard, Key::LEFT_SHIFT.0, 0);
            assert_eq!(queued(&s), [key_ev(Key::LEFT_SHIFT, false)]);
            // Caps Lock arrives as a locked mask and capitalizes letters
            // without turning digits into their shifted symbols.
            send_modifiers(&s, keyboard, 0, 0, 2, 0);
            tap_expect(&s, keyboard, Key::A, Some('A'));
            send_modifiers(&s, keyboard, 0, 0, 0, 0);
            // AltGr is Mod3 in this keymap and reaches level three.
            send_modifiers(&s, keyboard, 32, 0, 0, 0);
            tap_expect(&s, keyboard, Key::COMMA, Some('°'));
            send_modifiers(&s, keyboard, 0, 0, 0, 0);
            // A dead key queues nothing alone. The next letter comes
            // out composed.
            tap_expect(&s, keyboard, Key::LEFT_BRACE, None);
            tap_expect(&s, keyboard, Key::A, Some('á'));
            // Control held turns the same press into a shortcut chord
            // with no text. The clipboard chords are the load
            // bearing case: the physical key must arrive for the
            // handler to act on, and no control scalar or letter
            // may also type into the field.
            send_modifiers(&s, keyboard, 4, 0, 0, 0);
            for chord in [Key::C, Key::V, Key::X, Key::A] {
                tap_expect(&s, keyboard, chord, None);
            }
            send_modifiers(&s, keyboard, 0, 0, 0, 0);
        }

        #[test]
        fn real_abnt2_keymap_at_eof_types_c_cedilla_dead_and_altgr() {
            // Excerpt of the evdev/br/abnt2 dump a compositor sends
            // in format 1, trimmed to the keys this test presses.
            let dump = include_str!("test_keymap_abnt2.txt");
            let s = State::default();
            let keyboard = focused_keyboard(&s);
            send_keymap_at_eof(&s, keyboard, dump.as_bytes());
            // ABNT2 home-row c-cedilla key at its physical position.
            tap_expect(&s, keyboard, Key::SEMICOLON, Some('ç'));
            // Dead acute composes with the next letter.
            tap_expect(&s, keyboard, Key::LEFT_BRACE, None);
            tap_expect(&s, keyboard, Key::A, Some('á'));
            // LevelThree is virtual modifier bit 10 in this keymap,
            // the mask the compositor reports while AltGr is held.
            send_modifiers(&s, keyboard, 1 << 10, 0, 0, 0);
            tap_expect(&s, keyboard, Key::A, Some('æ'));
            send_modifiers(&s, keyboard, 0, 0, 0, 0);
        }

        #[test]
        fn malformed_keymap_keeps_key_events_without_text() {
            let s = State::default();
            let keyboard = focused_keyboard(&s);
            send_keymap(&s, keyboard, b"not a keymap");
            tap_expect(&s, keyboard, Key::A, None);
        }

        #[test]
        fn dead_key_survives_a_modifier_press_before_its_letter() {
            let s = State::default();
            let keyboard = focused_keyboard(&s);
            send_keymap(&s, keyboard, TEST_KEYMAP);
            tap_expect(&s, keyboard, Key::LEFT_BRACE, None);
            // Shift tapped after the dead key, then held for the
            // letter: composing must still see the pending accent.
            key(&s, keyboard, Key::LEFT_SHIFT.0, 1);
            assert_eq!(queued(&s), [key_ev(Key::LEFT_SHIFT, true)]);
            send_modifiers(&s, keyboard, 1, 0, 0, 0);
            tap_expect(&s, keyboard, Key::A, Some('Á'));
            send_modifiers(&s, keyboard, 0, 0, 0, 0);
            key(&s, keyboard, Key::LEFT_SHIFT.0, 0);
            assert_eq!(queued(&s), [key_ev(Key::LEFT_SHIFT, false)]);
        }

        #[test]
        fn repeated_dead_key_differs_from_second_press() {
            let s = State::default();
            let keyboard = focused_keyboard(&s);
            send_keymap(&s, keyboard, TEST_KEYMAP);
            // First press arms the accent. An autorepeat of the
            // held key must not flush it.
            key(&s, keyboard, Key::LEFT_BRACE.0, 1);
            assert_eq!(queued(&s), [key_ev(Key::LEFT_BRACE, true)]);
            key(&s, keyboard, Key::LEFT_BRACE.0, 2);
            assert_eq!(queued(&s), [key_ev(Key::LEFT_BRACE, true)]);
            key(&s, keyboard, Key::LEFT_BRACE.0, 0);
            assert_eq!(queued(&s), [key_ev(Key::LEFT_BRACE, false)]);
            // A fresh press after release resolves the pending
            // accent to its spacing form, then arms the new one.
            key(&s, keyboard, Key::LEFT_BRACE.0, 1);
            assert_eq!(
                queued(&s),
                [key_ev(Key::LEFT_BRACE, true), InputEvent::Text('´')]
            );
            key(&s, keyboard, Key::LEFT_BRACE.0, 0);
            assert_eq!(queued(&s), [key_ev(Key::LEFT_BRACE, false)]);
            tap_expect(&s, keyboard, Key::A, Some('á'));
        }

        #[test]
        fn effective_group_selects_one_layout_only() {
            let s = State::default();
            let keyboard = focused_keyboard(&s);
            send_keymap(&s, keyboard, TEST_KEYMAP);
            // The protocol group is the effective layout. Group 1
            // must land on the second layout alone, not on the sum
            // of the depressed, latched and locked components.
            for (group, expected) in [(1_u32, 'b'), (2, 'c'), (0, 'a')] {
                send_modifiers(&s, keyboard, 0, 0, 0, group);
                key(&s, keyboard, Key::A.0, 1);
                assert_eq!(
                    queued(&s),
                    [key_ev(Key::A, true), InputEvent::Text(expected)],
                    "group {group}"
                );
                key(&s, keyboard, Key::A.0, 0);
                assert_eq!(queued(&s), [key_ev(Key::A, false)], "group {group}");
            }
        }

        #[test]
        fn commit_string_matching_synthesized_text_is_not_duplicated() {
            let s = State::default();
            let keyboard = focused_keyboard(&s);
            let text_input = fake(&s, 24);
            s.text_input.set(text_input);
            send_keymap(&s, keyboard, TEST_KEYMAP);
            key(&s, keyboard, Key::A.0, 1);
            assert_eq!(queued(&s), [key_ev(Key::A, true), InputEvent::Text('a')]);
            // The input method commits the same character the key press
            // already produced. It must not be queued a second time.
            send_commit(&s, text_input, c"a");
            assert!(queued(&s).is_empty());
            key(&s, keyboard, Key::A.0, 0);
            assert_eq!(queued(&s), [key_ev(Key::A, false)]);
            // Once a commit has been seen the input method owns text:
            // later presses synthesize nothing and their commits queue.
            key(&s, keyboard, Key::S.0, 1);
            assert_eq!(queued(&s), [key_ev(Key::S, true)]);
            send_commit(&s, text_input, c"s");
            assert_eq!(queued(&s), [InputEvent::Text('s')]);
            key(&s, keyboard, Key::S.0, 0);
            assert_eq!(queued(&s), [key_ev(Key::S, false)]);
        }

        #[test]
        fn cursor_shape_wire_values_match_the_protocol() {
            use super::CursorShape;
            assert_eq!(wayland_cursor_shape(CursorShape::Default), Some(1));
            assert_eq!(wayland_cursor_shape(CursorShape::Pointer), Some(4));
            assert_eq!(wayland_cursor_shape(CursorShape::Text), Some(9));
            assert_eq!(wayland_cursor_shape(CursorShape::Move), Some(13));
            assert_eq!(wayland_cursor_shape(CursorShape::ResizeEw), Some(26));
            assert_eq!(wayland_cursor_shape(CursorShape::ResizeNs), Some(27));
            assert_eq!(wayland_cursor_shape(CursorShape::ResizeNesw), Some(28));
            assert_eq!(wayland_cursor_shape(CursorShape::ResizeNwse), Some(29));
            assert_eq!(wayland_cursor_shape(CursorShape::Hidden), None);
        }

        #[test]
        fn full_queue_escape_resets_and_only_closes_when_enabled() {
            for enabled in [false, true] {
                let s = State::default();
                let keyboard = focused_keyboard(&s);
                s.input.borrow_mut().set_close_on_escape(enabled);
                for _ in 0..INPUT_QUEUE_CAPACITY {
                    s.input.borrow_mut().queue(key_ev(Key::A, true));
                }
                key(&s, keyboard, 1, 1);
                assert_eq!(s.close.get(), enabled, "enabled={enabled}");
                assert_eq!(queued(&s), [InputEvent::Reset], "enabled={enabled}");
                assert_eq!(s.input.borrow().dropped(), 1, "enabled={enabled}");
            }
        }

        #[test]
        fn escape_policy_is_per_window_and_compositor_close_ignores_it() {
            let disabled = State::default();
            let disabled_keyboard = focused_keyboard(&disabled);
            disabled.input.borrow_mut().set_close_on_escape(false);
            let plain = State::default();
            let plain_keyboard = focused_keyboard(&plain);
            key(&disabled, disabled_keyboard, 1, 1);
            key(&plain, plain_keyboard, 1, 1);
            assert!(!disabled.close.get());
            assert!(plain.close.get());
            assert_eq!(queued(&disabled), [escape(true)]);
            assert_eq!(queued(&plain), [escape(true)]);
            // The compositor close request closes even the window that
            // disabled Escape, exactly like the close button does.
            let top = fake(&disabled, 24);
            disabled.top.set(top);
            let args = [uint(0)];
            // SAFETY: This mirrors xdg_toplevel.close with no arguments
            // the handler reads.
            unsafe { send(&disabled, top, 1, &args) };
            assert!(disabled.close.get());
        }

        #[test]
        fn escape_and_redraw_together_deliver_by_policy() {
            // Disabled: the pending redraw is delivered and Escape is
            // in its events, so the caller can cancel an action and
            // present the result in the same frame.
            let connection = fake_connection();
            let s = &connection.state;
            s.set_logical([320, 240]);
            connection.set_close_on_escape(false);
            let keyboard = focused_keyboard(s);
            s.dirty.set(true);
            key(s, keyboard, 1, 1);
            assert!(matches!(connection.pending(), Event::Redraw { .. }));
            let mut events = [InputEvent::PointerLeave; 4];
            let drained = connection.drain_input(&mut events);
            assert_eq!(drained, [escape(true)]);
            // Enabled: close precedes the same pending redraw, and the
            // Escape event remains drainable after Close.
            connection.set_close_on_escape(true);
            key(s, keyboard, 1, 0);
            s.dirty.set(true);
            key(s, keyboard, 1, 1);
            assert_eq!(connection.pending(), Event::Close);
            let drained = connection.drain_input(&mut events);
            assert_eq!(drained, [escape(false), escape(true)]);
            // The null display was never connected, so Drop must not run.
            std::mem::forget(connection);
        }

        #[test]
        fn keys_without_keyboard_focus_are_dropped() {
            let s = State::default();
            let keyboard = fake(&s, 8);
            s.keyboard.set(keyboard);
            let args = [uint(0), uint(0), uint(57), uint(1)];
            // SAFETY: This mirrors wl_keyboard.key.
            unsafe { send(&s, keyboard, 3, &args) };
            assert!(!s.space.get());
            assert!(queued(&s).is_empty());
        }

        #[test]
        fn keyboard_enter_seeds_held_keys_and_leave_releases_them_first() {
            let s = State::default();
            let (keyboard, surface) = keyboard_and_surface(&s);
            let codes = [57_u32, 30];
            keyboard_enter(&s, keyboard, surface, &codes);
            assert!(s.input.borrow().keyboard_focused());
            assert!(s.input.borrow().held_keys().contains(57));
            assert!(s.input.borrow().held_keys().contains(30));
            keyboard_enter(&s, keyboard, fake(&s, 24), &codes);
            assert_eq!(
                queued(&s),
                [
                    InputEvent::HeldKey { key: Key::SPACE },
                    InputEvent::HeldKey { key: Key::A },
                    InputEvent::KeyboardEnter,
                ]
            );
            let leave = [uint(0), object(surface)];
            // SAFETY: This mirrors wl_keyboard.leave.
            unsafe { send(&s, keyboard, 2, &leave) };
            assert!(!s.input.borrow().keyboard_focused());
            assert_eq!(
                queued(&s),
                [
                    key_ev(Key::SPACE, false),
                    key_ev(Key::A, false),
                    InputEvent::KeyboardLeave,
                ]
            );
        }

        #[test]
        fn keyboard_reenter_resyncs_the_consumer_visible_held_set() {
            let s = State::default();
            let (keyboard, surface) = keyboard_and_surface(&s);
            s.input.borrow_mut().held_keys_mut().seed(&[42, 30]);
            let codes = [30_u32, 57];
            keyboard_enter(&s, keyboard, surface, &codes);
            assert_eq!(
                queued(&s),
                [
                    key_ev(Key::LEFT_SHIFT, false),
                    InputEvent::HeldKey { key: Key::SPACE },
                    InputEvent::KeyboardEnter,
                ]
            );
            assert!(!s.input.borrow().held_keys().contains(42));
            assert!(s.input.borrow().held_keys().contains(30));
            assert!(s.input.borrow().held_keys().contains(57));
        }

        #[test]
        fn pointer_sequence_coalesces_motion_and_leave_releases_buttons_first() {
            let s = State::default();
            let (pointer, surface) = pointer_and_surface(&s);
            let enter = [uint(0), object(surface), fixed(10.5), fixed(20.25)];
            // SAFETY: This mirrors wl_pointer.enter.
            unsafe { send(&s, pointer, 0, &enter) };
            for x in [11., 12.] {
                let motion = [uint(0), fixed(x), fixed(21.)];
                // SAFETY: This mirrors wl_pointer.motion.
                unsafe { send(&s, pointer, 2, &motion) };
            }
            let press = [uint(0), uint(0), uint(0x110), uint(1)];
            // SAFETY: This mirrors wl_pointer.button.
            unsafe { send(&s, pointer, 3, &press) };
            let axis = [uint(0), uint(0), fixed(15.)];
            // SAFETY: This mirrors wl_pointer.axis.
            unsafe { send(&s, pointer, 4, &axis) };
            let leave = [uint(0), object(surface)];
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
                    btn(PointerButton::LEFT, true),
                    InputEvent::PointerAxis {
                        axis: PointerAxis::VERTICAL,
                        value: 15.
                    },
                    btn(PointerButton::LEFT, false),
                    InputEvent::PointerLeave,
                ]
            );
        }

        #[test]
        fn pointer_events_outside_focus_or_on_other_surfaces_are_dropped() {
            let s = State::default();
            let (pointer, _surface) = pointer_and_surface(&s);
            let motion = [uint(0), fixed(1.), fixed(2.)];
            // SAFETY: This mirrors a wl_pointer.motion before any enter.
            unsafe { send(&s, pointer, 2, &motion) };
            let foreign_enter = [uint(0), object(fake(&s, 24)), fixed(1.), fixed(2.)];
            // SAFETY: This mirrors a wl_pointer.enter for another surface.
            unsafe { send(&s, pointer, 0, &foreign_enter) };
            assert!(!s.input.borrow().pointer_focused());
            assert!(queued(&s).is_empty());
        }

        #[test]
        fn unknown_button_and_key_states_are_dropped() {
            let s = State::default();
            let pointer = fake(&s, 8);
            let keyboard = fake(&s, 16);
            s.pointer.set(pointer);
            s.keyboard.set(keyboard);
            s.input.borrow_mut().set_pointer_focused(true);
            s.input.borrow_mut().set_keyboard_focused(true);
            let button = [uint(0), uint(0), uint(0x110), uint(7)];
            // SAFETY: This mirrors wl_pointer.button with an unknown state.
            unsafe { send(&s, pointer, 3, &button) };
            let key = [uint(0), uint(0), uint(30), uint(9)];
            // SAFETY: This mirrors wl_keyboard.key with an unknown state.
            unsafe { send(&s, keyboard, 3, &key) };
            assert!(queued(&s).is_empty());
            assert!(!s.input.borrow().held_buttons().contains(0x110));
            assert!(!s.input.borrow().held_keys().contains(30));
        }

        #[test]
        fn losing_seat_releases_held_inputs_before_leave_events() {
            let s = State::default();
            s.input.borrow_mut().set_pointer_focused(true);
            s.input.borrow_mut().set_keyboard_focused(true);
            s.input
                .borrow_mut()
                .held_buttons_mut()
                .seed(&[0x110, 0x112]);
            s.input.borrow_mut().held_keys_mut().seed(&[42, 30]);
            s.input.borrow_mut().lose_pointer();
            s.input.borrow_mut().lose_keyboard();
            assert_eq!(
                queued(&s),
                [
                    btn(PointerButton::LEFT, false),
                    btn(PointerButton::MIDDLE, false),
                    InputEvent::PointerLeave,
                    key_ev(Key::LEFT_SHIFT, false),
                    key_ev(Key::A, false),
                    InputEvent::KeyboardLeave,
                ]
            );
            s.input.borrow_mut().lose_pointer();
            s.input.borrow_mut().lose_keyboard();
            assert!(queued(&s).is_empty());
        }

        #[test]
        fn held_key_overflow_queues_reset_and_clears_the_set() {
            let s = State::default();
            let keyboard = fake(&s, 8);
            s.keyboard.set(keyboard);
            s.input.borrow_mut().set_keyboard_focused(true);
            s.input
                .borrow_mut()
                .held_keys_mut()
                .seed(&(0..(INPUT_QUEUE_CAPACITY / 2) as u32).collect::<Vec<_>>());
            let args = [uint(0), uint(0), uint(999), uint(1)];
            // SAFETY: This mirrors wl_keyboard.key for a 33rd distinct key.
            unsafe { send(&s, keyboard, 3, &args) };
            assert_eq!(queued(&s), [InputEvent::Reset]);
            assert_eq!(s.input.borrow().dropped(), 1);
            assert!(!s.input.borrow().held_keys().contains(0));
            assert!(!s.input.borrow().held_keys().contains(999));
            let release = [uint(0), uint(0), uint(999), uint(0)];
            // SAFETY: This mirrors the release arriving after the reset.
            unsafe { send(&s, keyboard, 3, &release) };
            assert_eq!(queued(&s), [key_ev(Key(999), false)]);
        }

        #[test]
        fn keyboard_enter_with_more_held_keys_than_the_set_holds_queues_a_counted_reset() {
            let s = State::default();
            let (keyboard, surface) = keyboard_and_surface(&s);
            let codes: Vec<u32> = (0..(INPUT_QUEUE_CAPACITY / 2 + 1) as u32).collect();
            keyboard_enter(&s, keyboard, surface, &codes);
            assert_eq!(queued(&s), [InputEvent::Reset, InputEvent::KeyboardEnter]);
            assert_eq!(s.input.borrow().dropped(), 1);
            assert!(s.input.borrow().keyboard_focused());
            assert!(!s.input.borrow().held_keys().contains(0));
            assert!(!s.input.borrow().held_keys().contains(32));
        }
    }

    #[test]
    fn compositor_request_completes_only_on_its_done() {
        // Compositor pacing submits one frame per callback period.
        // A present recorded after the request does not complete it
        // (that was the burst path: several presents per callback,
        // most of them mailbox discards), and a done the compositor
        // drops (gamescope drops the first frame callback in about
        // half of headless runs) fails open through the grace
        // synthesis instead of wedging wait().
        let connection = fake_connection();
        let s = &connection.state;
        s.set_logical([320, 240]);
        assert_eq!(s.pacing.get(), Pacing::Compositor);
        assert_eq!(connection.pending(), Event::Idle);
        s.presented.set(true);
        assert_eq!(
            connection.pending(),
            Event::Idle,
            "a present with no request outstanding manufactures no redraw"
        );
        s.presented.set(false);
        s.callback.set(fake(s, 8));
        assert_eq!(connection.pending(), Event::Idle);
        s.dirty.set(true);
        assert_eq!(
            connection.pending(),
            Event::Idle,
            "a queued redraw waits behind the callback"
        );
        // Presents after the request never complete it ahead of
        // the done, however many land.
        connection.note_presented();
        assert_eq!(connection.pending(), Event::Idle);
        connection.note_presented();
        connection.note_presented();
        assert_eq!(
            connection.pending(),
            Event::Idle,
            "no burst completion ahead of the callback"
        );
        assert!(
            s.withheld_since.borrow().is_some(),
            "the grace arms on a presented frame awaiting its done"
        );
        // The dispatcher done transition for the live callback:
        // clear it, dirty, destroy (the destroy itself is the
        // dispatcher's). Only now does pending deliver exactly
        // one redraw.
        s.callback.set(null_mut());
        s.presented.set(false);
        s.dirty.set(true);
        assert!(matches!(connection.pending(), Event::Redraw { .. }));
        assert!(!s.presented.get(), "completion delivered once");
        assert!(!s.dirty.get());
        assert_eq!(connection.pending(), Event::Idle);
        // Lost done: synthesis takes the live callback and queues
        // the redraw the done would have carried, so a dropped
        // callback cannot wedge wait().
        s.callback.set(fake(s, 24));
        s.presented.set(false);
        *s.withheld_since.borrow_mut() = Some(
            Instant::now()
                .checked_sub(WITHHOLD_GRACE + Duration::from_millis(1))
                .unwrap_or_else(Instant::now),
        );
        assert_eq!(connection.withheld_left(), Some(Duration::ZERO));
        assert_eq!(connection.synthesize_done(), fake(s, 24));
        assert!(s.callback.get().is_null(), "request consumed by synthesis");
        assert!(s.dirty.get(), "synthesis queues the lost redraw");
        assert!(s.withheld_since.borrow().is_none());
        assert!(matches!(connection.pending(), Event::Redraw { .. }));
        // The synthesis pending runs on grace expiry (the destroy
        // of the returned proxy is pending's FFI step, outside
        // this state-level pin) leaves the same consumed request
        // behind for the poll and wait_until consultations.
        s.callback.set(fake(s, 32));
        s.presented.set(true);
        *s.withheld_since.borrow_mut() = Some(
            Instant::now()
                .checked_sub(WITHHOLD_GRACE + Duration::from_millis(1))
                .unwrap_or_else(Instant::now),
        );
        assert_eq!(connection.synthesize_done(), fake(s, 32));
        assert!(s.callback.get().is_null(), "request consumed by synthesis");
        assert!(matches!(connection.pending(), Event::Redraw { .. }));
        assert!(s.withheld_since.borrow().is_none());
        std::mem::forget(connection);
    }

    #[test]
    fn unlocked_request_needs_no_callback_done() {
        // Unlocked pacing creates no callback object: the
        // presented frame alone completes the
        // request, so a loop presenting at full rate never waits
        // for a done the compositor only sends at refresh.
        let connection = fake_connection();
        let s = &connection.state;
        s.set_logical([320, 240]);
        assert_eq!(s.pacing.get(), Pacing::Compositor);
        s.pacing.set(Pacing::Unlocked);
        connection.request_frame().unwrap();
        assert!(s.callback.get().is_null(), "no callback object created");
        assert!(s.frame_requested.get());
        // The outstanding flag excludes the wake descriptor from
        // blocking waits exactly like a live callback does, so a
        // signaled RedrawHandle cannot spin the buffer-release
        // wait behind an unlocked CPU frame.
        assert!(connection.frame_outstanding());
        assert_eq!(connection.wake_fd(), None);
        assert_eq!(connection.pending(), Event::Idle, "no present yet");
        s.dirty.set(true);
        assert_eq!(
            connection.pending(),
            Event::Idle,
            "a queued redraw waits for the present like a callback"
        );
        // A second request coalesces into the outstanding one.
        connection.request_frame().unwrap();
        assert!(s.frame_requested.get());
        // With no done ever arriving (unlocked keeps no callback
        // to answer), the present still completes the request once.
        connection.note_presented();
        assert!(matches!(connection.pending(), Event::Redraw { .. }));
        assert!(!s.frame_requested.get());
        assert!(!connection.frame_outstanding());
        assert_eq!(
            connection.pending(),
            Event::Idle,
            "completion delivered once, nothing manufactured"
        );
        connection.note_presented();
        assert_eq!(
            connection.pending(),
            Event::Idle,
            "a present with no request outstanding manufactures no redraw"
        );
        #[cfg(feature = "soft-present")]
        {
            // An abandoned frame presents nothing for the request
            // to complete on, so abandoning consumes it and the
            // queued redraw proceeds at the same size.
            connection.request_frame().unwrap();
            connection.cpu_abandon();
            assert!(!s.frame_requested.get());
            assert!(matches!(connection.pending(), Event::Redraw { .. }));
        }
        // The same state under compositor pacing completes only
        // on the done: a present ahead of it still withholds.
        s.pacing.set(Pacing::Compositor);
        s.callback.set(fake(s, 8));
        assert!(connection.frame_outstanding());
        assert_eq!(connection.wake_fd(), None);
        s.presented.set(true);
        assert_eq!(connection.pending(), Event::Idle);
        // The null display was never connected, so Drop must not run.
        std::mem::forget(connection);
    }

    #[cfg(feature = "input")]
    #[test]
    fn queued_input_waits_for_the_outstanding_frame_callback() {
        let connection = fake_connection();
        let s = &connection.state;
        s.callback.set(fake(s, 8));
        s.input.borrow_mut().queue(key_ev(Key::A, true));
        assert_eq!(connection.pending(), Event::Idle);
        s.callback.set(null_mut());
        assert!(matches!(connection.pending(), Event::Redraw { .. }));
        assert!(!s.dirty.get());
        // The null display was never connected, so Drop must not run.
        std::mem::forget(connection);
    }

    #[test]
    fn close_precedes_redraw_and_callback_holds_it() {
        // The pending state wait_until consults before and after
        // every timed dispatch: close wins over a redraw that is
        // pending at the same time, and an outstanding frame
        // callback holds the redraw, so expiry reports Idle and
        // leaves the dirty flag for the callback delivery.
        let connection = fake_connection();
        let s = &connection.state;
        s.set_logical([320, 240]);
        s.dirty.set(true);
        s.callback.set(fake(s, 8));
        assert_eq!(connection.pending(), Event::Idle);
        assert!(s.dirty.get(), "held redraw survives expiry");
        s.close.set(true);
        assert_eq!(connection.pending(), Event::Close);
        s.callback.set(null_mut());
        assert_eq!(connection.pending(), Event::Close);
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
        assert!(std::ptr::eq(FRACTIONAL_TYPES[1], SURFACE_IFACE));
        assert_eq!(VIEWPORT_TYPES.len(), 2);
        assert!(std::ptr::eq(VIEWPORT_TYPES[0], &VIEWPORT));
        assert!(std::ptr::eq(VIEWPORT_TYPES[1], SURFACE_IFACE));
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
        let connection = fake_connection();
        let s = &connection.state;
        s.set_logical([200, 100]);
        assert_eq!(s.preferred_buffer_scale(2), Some(2));
        assert_eq!(connection.size(), [400, 200]);
        assert_eq!(connection.logical_size(), [200, 100]);
        assert_eq!(connection.buffer_scale(), 2.);
        // The null display was never connected, so Drop must not run.
        std::mem::forget(connection);
    }

    #[cfg(feature = "input")]
    #[test]
    fn pointer_positions_and_scroll_follow_the_buffer_scale() {
        let s = scaled_state();
        let (pointer, surface) = pointer_and_surface(&s);
        assert_eq!(s.preferred_buffer_scale(2), Some(2));
        let enter = [uint(0), object(surface), fixed(10.5), fixed(20.25)];
        // SAFETY: This mirrors wl_pointer.enter.
        unsafe { send(&s, pointer, 0, &enter) };
        let axis = [uint(0), uint(0), fixed(15.)];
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
    fn duplicate_button_releases_drop_and_precision_scroll_stays_fractional() {
        let s = scaled_state();
        let (pointer, surface) = pointer_and_surface(&s);
        assert_eq!(s.preferred_buffer_scale(2), Some(2));
        let enter = [uint(0), object(surface), fixed(10.), fixed(10.)];
        // SAFETY: This mirrors wl_pointer.enter.
        unsafe { send(&s, pointer, 0, &enter) };
        let button = |state| [uint(0), uint(0), uint(0x110), uint(state)];
        // SAFETY: This mirrors wl_pointer.button press, release, release.
        unsafe { send(&s, pointer, 3, &button(1)) };
        unsafe { send(&s, pointer, 3, &button(0)) };
        unsafe { send(&s, pointer, 3, &button(0)) };
        let axis = |value: f32| [uint(0), uint(0), fixed(value)];
        // SAFETY: This mirrors wl_pointer.axis from a precision touchpad.
        unsafe { send(&s, pointer, 4, &axis(0.5)) };
        unsafe { send(&s, pointer, 4, &axis(0.25)) };
        // The duplicate release is gone. Each scroll delta remains its
        // own event scaled to buffer pixels, because consumers see
        // values per event.
        assert_eq!(
            queued(&s),
            [
                InputEvent::PointerEnter {
                    position: [20., 20.]
                },
                btn(PointerButton::LEFT, true),
                btn(PointerButton::LEFT, false),
                InputEvent::PointerAxis {
                    axis: PointerAxis::VERTICAL,
                    value: 1.
                },
                InputEvent::PointerAxis {
                    axis: PointerAxis::VERTICAL,
                    value: 0.5
                },
            ]
        );
    }

    #[cfg(feature = "input")]
    #[test]
    fn pointer_mapping_uses_the_viewport_ratio_at_fractional_scale() {
        let s = State::default();
        let (pointer, surface) = pointer_and_surface(&s);
        s.set_logical([201, 101]);
        s.fractional_active.set(true);
        assert!(s.preferred_fractional_scale(180));
        let enter = [uint(0), object(surface), fixed(201.), fixed(101.)];
        // SAFETY: This mirrors wl_pointer.enter at the right edge.
        unsafe { send(&s, pointer, 0, &enter) };
        assert_eq!(
            queued(&s),
            [InputEvent::PointerEnter {
                position: [302., 152.]
            }]
        );
    }

    #[test]
    fn legacy_fallback_decision_covers_only_v3_to_v5_without_fractional() {
        assert!(!output_fallback_needed(1, false));
        assert!(!output_fallback_needed(2, false));
        assert!(output_fallback_needed(3, false));
        assert!(output_fallback_needed(4, false));
        assert!(output_fallback_needed(5, false));
        assert!(!output_fallback_needed(6, false));
        assert!(!output_fallback_needed(5, true));
        assert!(!output_fallback_needed(6, true));
    }

    fn bound_output(s: &State, name: u32, scale: i32, offset: usize) -> (usize, Ptr) {
        s.output_mode.set(OutputMode::Fallback);
        let idx = s.note_output(name, 4).expect("output slot recorded");
        let proxy = fake(s, offset);
        let mut outputs = s.outputs.borrow_mut();
        outputs.slots[idx].proxy = proxy;
        outputs.slots[idx].scale = scale;
        (idx, proxy)
    }

    #[test]
    fn outputs_record_pending_until_the_fallback_decision() {
        let s = State::default();
        // Before the decision the global is only recorded. The caller
        // binds it later if the fallback turns out to be needed.
        assert_eq!(s.note_output(7, 4), None);
        assert_eq!(s.pending_output(0), Some((7, 4)));
        assert_eq!(s.note_output(7, 4), None);
        // After a negative decision later outputs are never recorded.
        s.output_mode.set(OutputMode::NoFallback);
        assert_eq!(s.note_output(8, 4), None);
        assert_eq!(
            s.outputs
                .borrow()
                .slots
                .iter()
                .filter(|slot| slot.present)
                .count(),
            1
        );
        // With the fallback active a late output binds at once, and a
        // duplicate announcement of the same name does not rebind.
        let active = State::default();
        active.output_mode.set(OutputMode::Fallback);
        assert_eq!(active.note_output(9, 4), Some(0));
        assert_eq!(active.note_output(9, 4), None);
        // The table is bounded. A ninth output has nowhere to go.
        for name in 10..10 + MAX_OUTPUTS as u32 {
            active.note_output(name, 4);
        }
        assert_eq!(active.note_output(99, 4), None);
    }

    #[test]
    fn output_enter_leave_and_scale_follow_the_last_entered_output() {
        let s = scaled_state();
        let (ia, pa) = bound_output(&s, 11, 2, 8);
        let (ib, pb) = bound_output(&s, 12, 3, 16);
        assert_eq!(s.output_crossing(pa, true), Some(2));
        assert_eq!(s.pixels.get(), [400, 200]);
        assert!(s.dirty.get());
        s.dirty.set(false);
        assert_eq!(s.output_crossing(pb, true), Some(3));
        assert_eq!(s.pixels.get(), [600, 300]);
        // A scale change on the output under the surface applies. One
        // on another output is only stored.
        assert_eq!(s.output_scale_changed(ib, 2), Some(2));
        assert_eq!(s.pixels.get(), [400, 200]);
        assert_eq!(s.output_scale_changed(ia, 4), None);
        assert_eq!(s.pixels.get(), [400, 200]);
        // Leaving falls back to the previous entered output. Leaving
        // the last one keeps the current scale instead of resetting.
        assert_eq!(s.output_crossing(pb, false), Some(4));
        assert_eq!(s.pixels.get(), [800, 400]);
        s.dirty.set(false);
        assert_eq!(s.output_crossing(pa, false), None);
        assert_eq!(s.pixels.get(), [800, 400]);
        assert!(!s.dirty.get());
        assert_eq!(s.output_crossing(pa, true), None);
    }

    #[test]
    fn output_removal_returns_the_proxy_and_restores_the_previous_output() {
        let s = scaled_state();
        let (_ia, pa) = bound_output(&s, 21, 2, 8);
        let (_ib, pb) = bound_output(&s, 22, 5, 16);
        assert_eq!(s.output_crossing(pa, true), Some(2));
        assert_eq!(s.output_crossing(pb, true), Some(5));
        assert_eq!(s.remove_output(22), (Some(pb), Some(2)));
        assert_eq!(s.pixels.get(), [400, 200]);
        assert_eq!(s.remove_output(99), (None, None));
        assert_eq!(s.remove_output(21), (Some(pa), None));
        assert_eq!(s.pixels.get(), [400, 200]);
        assert_eq!(s.output_index(pa), None);
    }

    #[test]
    fn output_fallback_stays_off_without_the_decision_or_with_fractional() {
        let s = scaled_state();
        let (_ia, pa) = bound_output(&s, 31, 2, 8);
        s.output_mode.set(OutputMode::Pending);
        assert_eq!(s.output_crossing(pa, true), None);
        assert_eq!(s.scale120.get().0, 120);
        s.output_mode.set(OutputMode::Fallback);
        s.fractional_active.set(true);
        assert_eq!(s.output_crossing(pa, true), None);
        assert_eq!(s.scale120.get().0, 120);
    }

    #[test]
    fn output_scale_event_routes_through_the_dispatcher() {
        let s = scaled_state();
        s.compositor_version.set(5);
        let (idx, pa) = bound_output(&s, 41, 2, 8);
        assert_eq!(s.output_crossing(pa, true), Some(2));
        s.dirty.set(false);
        let args = [int(3)];
        // SAFETY: This mirrors wl_output.scale with factor 3. The
        // surface slot is null, so no buffer scale request is sent to
        // a fake proxy. Enter already applied the change path.
        unsafe { send(&s, pa, 3, &args) };
        assert_eq!(idx, s.output_index(pa).expect("bound output"));
        assert_eq!(s.pixels.get(), [600, 300]);
        assert!(s.dirty.get());
    }

    #[test]
    fn toplevel_wire_order_matches_the_protocol() {
        // Request opcodes the backend marshals by number.
        let signature = |index: usize| {
            // SAFETY: The signature pointers are static strings
            // in the descriptor tables.
            unsafe {
                CStr::from_ptr(TOP_METHODS[index].signature)
                    .to_bytes()
                    .to_vec()
            }
        };
        assert_eq!(signature(0), b"");
        assert_eq!(signature(2), b"s");
        assert_eq!(signature(3), b"s");
        assert_eq!(signature(4), b"ouii");
        assert_eq!(signature(5), b"ou");
        assert_eq!(signature(6), b"ouu");
        assert_eq!(signature(7), b"ii");
        assert_eq!(signature(8), b"ii");
        assert_eq!(signature(9), b"");
        assert_eq!(signature(11), b"?o");
        assert_eq!(signature(13), b"");
        // The decoration manager creates objects from a toplevel.
        let create = unsafe { &*DECORATION_MANAGER.methods.add(1) };
        assert_eq!(
            unsafe { CStr::from_ptr(create.signature) }.to_bytes(),
            b"no"
        );
        assert_eq!(decoration_wire(Decorations::ClientSide), 1);
        assert_eq!(decoration_wire(Decorations::ServerSide), 2);
        assert_eq!(decoration_from_wire(1), Some(Decorations::ClientSide));
        assert_eq!(decoration_from_wire(2), Some(Decorations::ServerSide));
        assert_eq!(decoration_from_wire(0), None);
        #[cfg(feature = "input")]
        {
            use super::super::ResizeEdge;
            assert_eq!(resize_edge_wire(ResizeEdge::Top), 1);
            assert_eq!(resize_edge_wire(ResizeEdge::Left), 4);
            assert_eq!(resize_edge_wire(ResizeEdge::BottomRight), 10);
        }
    }

    #[test]
    fn toplevel_configure_parses_state_bounds_and_capabilities() {
        let s = State::default();
        s.wm_version.set(6);
        let top = fake(&s, 8);
        s.top.set(top);

        let states = [1_u32, 4, 99];
        let mut state_array = WlArray {
            size: states.len() * 4,
            alloc: states.len() * 4,
            data: states.as_ptr().cast(),
        };
        let configure = [int(800), int(600), wl_array(&mut state_array)];
        // SAFETY: This mirrors xdg_toplevel.configure. Only the
        // pending size and state are stored, so no request goes
        // to the fake proxy.
        unsafe { send(&s, top, 0, &configure) };
        assert_eq!(s.pending_size.get(), [800, 600]);
        assert!(s.pending_window_state.get().is_maximized());
        assert!(s.pending_window_state.get().is_activated());
        assert!(s.window_state.get().is_empty(), "not applied yet");
        s.apply_configure_state();
        assert!(s.window_state.get().is_maximized());
        assert!(s.window_state.get().is_activated());

        let bounds = [int(1024), int(640)];
        // SAFETY: This mirrors xdg_toplevel.configure_bounds.
        unsafe { send(&s, top, 2, &bounds) };
        assert_eq!(s.configure_bounds.get(), [1024, 640]);

        let values = [2_u32, 4, 99];
        let mut caps = WlArray {
            size: values.len() * 4,
            alloc: values.len() * 4,
            data: values.as_ptr().cast(),
        };
        let capabilities = [wl_array(&mut caps)];
        // SAFETY: This mirrors xdg_toplevel.wm_capabilities.
        unsafe { send(&s, top, 3, &capabilities) };
        let reported = s.capabilities.get().expect("capabilities parsed");
        assert!(reported.can_maximize());
        assert!(reported.can_minimize());
        assert!(!reported.can_fullscreen());
    }

    #[test]
    fn decoration_configure_records_the_enforced_mode() {
        let s = State::default();
        let decoration = fake(&s, 8);
        s.decoration.set(decoration);
        assert_eq!(s.decoration_effective.get(), None);
        let server = [uint(2)];
        // SAFETY: This mirrors zxdg_toplevel_decoration_v1.configure.
        unsafe { send(&s, decoration, 0, &server) };
        assert_eq!(s.decoration_effective.get(), Some(Decorations::ServerSide));
        let unknown = [uint(9)];
        // SAFETY: Same event with a value outside the enum.
        unsafe { send(&s, decoration, 0, &unknown) };
        assert_eq!(
            s.decoration_effective.get(),
            Some(Decorations::ServerSide),
            "unknown modes are ignored"
        );
    }

    #[cfg(feature = "input")]
    #[test]
    fn enter_and_press_store_their_serials() {
        // wl_pointer.enter stores the cursor serial.
        let s = State::default();
        let (pointer, surface) = pointer_and_surface(&s);
        assert_eq!(s.pointer_serial.get(), 0);
        let enter = [uint(77), object(surface), fixed(1.), fixed(2.)];
        // SAFETY: This mirrors wl_pointer.enter at version 1.
        unsafe { send(&s, pointer, 0, &enter) };
        assert_eq!(s.pointer_serial.get(), 77);
        s.cursor_shape.set(super::CursorShape::Text);
        assert_eq!(s.cursor_shape.get(), super::CursorShape::Text);

        // wl_keyboard.key press stores the drag serial; a release
        // does not replace it.
        let s = State::default();
        let keyboard = focused_keyboard(&s);
        assert_eq!(s.drag_serial.get(), 0);
        let press = [uint(55), uint(0), uint(30), uint(1)];
        // SAFETY: This mirrors wl_keyboard.key press. The event
        // carries no surface argument, so focus is set up first.
        unsafe { send(&s, keyboard, 3, &press) };
        assert_eq!(s.drag_serial.get(), 55);
        let release = [uint(66), uint(0), uint(30), uint(0)];
        // SAFETY: This mirrors wl_keyboard.key release.
        unsafe { send(&s, keyboard, 3, &release) };
        assert_eq!(s.drag_serial.get(), 55, "releases do not replace it");

        // wl_pointer.button press stores the drag serial the same way.
        let s = State::default();
        let (pointer, _surface) = pointer_and_surface(&s);
        s.input.borrow_mut().set_pointer_focused(true);
        assert_eq!(s.drag_serial.get(), 0);
        let press = [uint(77), uint(0), uint(0x110), uint(1)];
        // SAFETY: This mirrors wl_pointer.button press.
        unsafe { send(&s, pointer, 3, &press) };
        assert_eq!(s.drag_serial.get(), 77);
        let release = [uint(88), uint(0), uint(0x110), uint(0)];
        // SAFETY: This mirrors wl_pointer.button release.
        unsafe { send(&s, pointer, 3, &release) };
        assert_eq!(s.drag_serial.get(), 77, "releases do not replace it");
    }

    #[test]
    fn surface_enter_applies_the_output_scale() {
        let s = scaled_state();
        let surface = fake(&s, 32);
        s.surface.set(surface);
        let (_idx, pa) = bound_output(&s, 51, 2, 40);
        // wl_surface.enter carries the output as its only argument.
        let args = [object(pa)];
        // SAFETY: This mirrors wl_surface.enter. The compositor
        // version is still 0, so no request goes to the fake surface.
        unsafe { send(&s, surface, 0, &args) };
        assert_eq!(s.pixels.get(), [400, 200]);
        let args = [object(pa)];
        // SAFETY: This mirrors wl_surface.leave for the same output.
        unsafe { send(&s, surface, 1, &args) };
        assert_eq!(s.pixels.get(), [400, 200]);
    }

    /// Presentation commits without a sync roundtrip, so the
    /// buffer release event is the only gate that makes a buffer
    /// safe to rewrite. It must release exactly the matching
    /// slot and nothing else.
    #[cfg(feature = "soft-present")]
    #[test]
    fn buffer_release_marks_only_the_matching_slot() {
        let s = State::default();
        let buffers: Vec<Ptr> = (0..4).map(|i| fake(&s, 64 + i * 8)).collect();
        for (slot, buffer) in buffers.iter().enumerate() {
            s.cpu_buffers[slot].set(*buffer);
            s.cpu_released[slot].set(false);
        }
        let release: [Argument; 0] = [];
        // SAFETY: wl_buffer.release carries no argument. The
        // second send targets an unknown proxy, which must
        // release nothing, so both sends share one block.
        unsafe {
            send(&s, buffers[2], 0, &release);
            send(&s, fake(&s, 200), 0, &release);
        }
        assert_eq!(
            s.cpu_released
                .iter()
                .map(|slot| slot.get())
                .collect::<Vec<_>>(),
            [false, false, true, false]
        );
    }

    /// Nested compositors create fresh display sockets whose
    /// names the inherited environment does not know. The
    /// fallback scan must prefer the newest display socket,
    /// skip gamescope's external-input socket and regular
    /// files, and connect to the winner.
    #[cfg(all(feature = "std", target_os = "linux"))]
    #[test]
    fn display_candidates_prefer_the_newest_display_socket() {
        use std::os::unix::net::UnixListener;
        let dir = std::env::temp_dir().join(format!("risco-display-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _wayland = UnixListener::bind(dir.join("wayland-1")).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(30));
        let _gamescope = UnixListener::bind(dir.join("gamescope-0")).unwrap();
        let _ei = UnixListener::bind(dir.join("gamescope-0-ei")).unwrap();
        std::fs::write(dir.join("wayland-bogus"), []).unwrap();
        let candidates = super::display_candidates(&dir);
        assert_eq!(
            candidates,
            vec!["gamescope-0".to_owned(), "wayland-1".to_owned()]
        );
        // Connecting to the winner is libwayland's own lookup
        // by path, exercised by every windowed run. The
        // selection above is the new logic under test here.
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Seat and device binding follow the advertised version,
    /// capped by the descriptor this build marshals with. An
    /// unrecorded seat version (0) falls back to version 1, and
    /// a bogus descriptor version never binds version 0.
    #[test]
    fn seat_bind_version_caps_at_the_descriptor() {
        assert_eq!(capped_bind_version(9, 9), 9);
        assert_eq!(capped_bind_version(9, 5), 5);
        assert_eq!(capped_bind_version(3, 9), 3);
        assert_eq!(capped_bind_version(0, 9), 1);
        assert_eq!(capped_bind_version(9, 0), 1);
        assert_eq!(capped_bind_version(9, -1), 1);
        assert_eq!(capped_bind_version(1, 9), 1);
    }
}
