//! A minimal external host. It owns its window and its loop,
//! lends the window to Risco with `ExternalWindow`, and asks for
//! frames only when its own loop decides. Risco dispatches no
//! events and presents nothing on a schedule. The scripted host
//! below presents once after the first configure, rests through
//! idle turns without presenting, presents once on host damage,
//! and presents once after a host resize, then exits.

#![cfg_attr(windows, windows_subsystem = "windows")]

use risco::DrawResult;
#[cfg(not(target_os = "macos"))]
use risco::ExternalRenderer;
#[cfg(not(target_os = "macos"))]
use risco::Scene;

#[cfg(not(target_os = "macos"))]
const CLEAR: [u8; 4] = [16, 24, 40, 255];
#[cfg(not(target_os = "macos"))]
const PANEL: [u8; 4] = [87, 248, 206, 255];
#[cfg(not(target_os = "macos"))]
const SMALLER: [i32; 2] = [320, 240];

/// What the host loop did on one turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg(any(not(target_os = "macos"), test))]
enum Action {
    Present,
    Wait,
    DamagePresent,
    ResizePresent,
    Done,
}

/// Frame-on-demand decisions, kept pure so tests pin them without
/// a display. Idle turns never present. Three quiet turns are
/// the host damage schedule firing, and one resize follows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg(any(not(target_os = "macos"), test))]
enum Phase {
    First,
    Idle,
    Resize,
    Done,
}

#[derive(Clone, Copy)]
#[cfg(any(not(target_os = "macos"), test))]
struct HostScript {
    phase: Phase,
    idle_turns: u32,
    presents: u32,
}

#[cfg(any(not(target_os = "macos"), test))]
impl HostScript {
    fn new() -> Self {
        Self {
            phase: Phase::First,
            idle_turns: 0,
            presents: 0,
        }
    }

    fn is_done(self) -> bool {
        self.phase == Phase::Done
    }

    fn on_turn(&mut self, had_event: bool) -> Action {
        match self.phase {
            Phase::First => {
                self.phase = Phase::Idle;
                self.presents += 1;
                Action::Present
            }
            Phase::Idle => {
                if had_event {
                    self.idle_turns = 0;
                    return Action::Wait;
                }
                self.idle_turns += 1;
                if self.idle_turns >= 3 {
                    self.phase = Phase::Resize;
                    self.presents += 1;
                    Action::DamagePresent
                } else {
                    Action::Wait
                }
            }
            Phase::Resize => {
                self.phase = Phase::Done;
                self.presents += 1;
                Action::ResizePresent
            }
            Phase::Done => Action::Done,
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn draw(scene: &mut Scene, size: [i32; 2]) -> DrawResult {
    scene.clear = CLEAR;
    let [w, h] = size.map(|n| n.max(0) as f32);
    if scene.overlay.vertices().is_empty() {
        let margin = 24.;
        scene.overlay.rect(
            margin,
            margin,
            (w - 2. * margin).max(0.),
            (h - 2. * margin).max(0.),
            PANEL,
        )?;
        scene.overlay.retain();
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn present_frame(renderer: &mut ExternalRenderer<'_, 3>, scene: &mut Scene) -> DrawResult {
    draw(scene, renderer.size())?;
    renderer.present(&scene.composition())
}

#[cfg(target_os = "linux")]
fn main() -> DrawResult {
    host::run()
}

#[cfg(target_os = "windows")]
fn main() -> DrawResult {
    host::run()
}

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
fn main() -> DrawResult {
    Ok(())
}

#[cfg(target_os = "linux")]
mod host {
    use super::{Action, HostScript, SMALLER, present_frame};
    use risco::{DrawResult, Error, ExternalRenderer, ExternalWindow, Scene};
    use std::{
        ffi::{CStr, c_char, c_void},
        ptr::{null, null_mut},
    };

    type Ptr = *mut c_void;
    type Dispatch =
        unsafe extern "C" fn(*const c_void, Ptr, u32, *const Message, *const Argument) -> i32;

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

    // SAFETY: Protocol descriptors reference only immutable static data.
    unsafe impl Sync for Interface {}
    unsafe impl Sync for Message {}

    #[repr(C)]
    union Argument {
        int: i32,
        uint: u32,
        fixed: i32,
        string: *const c_char,
        object: Ptr,
        array: *mut c_void,
    }

    #[repr(C)]
    struct PollFd {
        fd: i32,
        events: i16,
        revents: i16,
    }

    const POLLIN: i16 = 1;

    #[link(name = "wayland-client")]
    unsafe extern "C" {
        static wl_registry_interface: Interface;
        static wl_compositor_interface: Interface;
        static wl_surface_interface: Interface;
        fn wl_display_connect(name: *const c_char) -> Ptr;
        fn wl_display_disconnect(display: Ptr);
        fn wl_display_roundtrip(display: Ptr) -> i32;
        fn wl_display_get_fd(display: Ptr) -> i32;
        fn wl_display_prepare_read(display: Ptr) -> i32;
        fn wl_display_read_events(display: Ptr) -> i32;
        fn wl_display_cancel_read(display: Ptr);
        fn wl_display_dispatch_pending(display: Ptr) -> i32;
        fn wl_display_flush(display: Ptr) -> i32;
        fn wl_proxy_destroy(proxy: Ptr);
        fn wl_proxy_add_dispatcher(
            proxy: Ptr,
            cb: Dispatch,
            data: *const c_void,
            destroy: Ptr,
        ) -> i32;
        fn wl_proxy_marshal_flags(
            proxy: Ptr,
            opcode: u32,
            iface: *const Interface,
            version: u32,
            flags: u32,
            ...
        ) -> Ptr;
        fn poll(fds: *mut PollFd, count: usize, timeout_ms: i32) -> i32;
    }

    const fn msg_signature(name: &'static CStr, signature: &'static CStr) -> Message {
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

    const DESTROY: Message = msg_signature(c"destroy", c"");

    static SURFACE_TYPES: [&Interface; 2] = [&XDG, unsafe { &wl_surface_interface }];
    static WM_METHODS: [Message; 4] = [
        DESTROY,
        msg_signature(c"create_positioner", c"n"),
        Message {
            types: SURFACE_TYPES.as_ptr().cast(),
            ..msg_signature(c"get_xdg_surface", c"no")
        },
        msg_signature(c"pong", c"u"),
    ];
    static WM: Interface = interface(c"xdg_wm_base", &WM_METHODS, &[msg_signature(c"ping", c"u")]);
    static XDG: Interface = interface(
        c"xdg_surface",
        &[
            DESTROY,
            Message {
                types: [&TOP as *const _].as_ptr(),
                ..msg_signature(c"get_toplevel", c"n")
            },
            msg_signature(c"get_popup", c"n?oo"),
            msg_signature(c"set_window_geometry", c"iiii"),
            msg_signature(c"ack_configure", c"u"),
        ],
        &[msg_signature(c"configure", c"u")],
    );
    static TOP_METHODS: [Message; 14] = [
        DESTROY,
        msg_signature(c"set_parent", c"?o"),
        msg_signature(c"set_title", c"s"),
        msg_signature(c"set_app_id", c"s"),
        msg_signature(c"show_window_menu", c"ouii"),
        msg_signature(c"move", c"ou"),
        msg_signature(c"resize", c"ouu"),
        msg_signature(c"set_max_size", c"ii"),
        msg_signature(c"set_min_size", c"ii"),
        msg_signature(c"set_maximized", c""),
        msg_signature(c"unset_maximized", c""),
        msg_signature(c"set_fullscreen", c"?o"),
        msg_signature(c"unset_fullscreen", c""),
        msg_signature(c"set_minimized", c""),
    ];
    static TOP: Interface = Interface {
        version: 6,
        ..interface(
            c"xdg_toplevel",
            &TOP_METHODS,
            &[
                msg_signature(c"configure", c"iia"),
                msg_signature(c"close", c""),
                msg_signature(c"configure_bounds", c"ii"),
                msg_signature(c"wm_capabilities", c"a"),
            ],
        )
    };

    struct Host {
        registry: Ptr,
        compositor: Ptr,
        compositor_version: u32,
        wm: Ptr,
        wm_version: u32,
        surface: Ptr,
        xdg: Ptr,
        top: Ptr,
        size: [i32; 2],
        configured: bool,
        size_changed: bool,
        closed: bool,
    }

    impl Host {
        fn new() -> Self {
            Self {
                registry: null_mut(),
                compositor: null_mut(),
                compositor_version: 0,
                wm: null_mut(),
                wm_version: 0,
                surface: null_mut(),
                xdg: null_mut(),
                top: null_mut(),
                size: [640, 360],
                configured: false,
                size_changed: false,
                closed: false,
            }
        }
    }

    // SAFETY: The dispatcher runs only while the boxed host lives
    // on this thread. The data pointer keeps the mutable
    // provenance of the box it came from, no reference to the host
    // is live across a dispatch, and the argument layouts match
    // the events handled below, exactly as in the core backend.
    unsafe extern "C" fn dispatch(
        data: *const c_void,
        object: Ptr,
        opcode: u32,
        _message: *const Message,
        args: *const Argument,
    ) -> i32 {
        // SAFETY: The caller contract above covers the data pointer.
        let host = unsafe { &mut *data.cast_mut().cast::<Host>() };
        unsafe {
            if object == host.registry {
                if opcode != 0 {
                    return 0;
                }
                let name = CStr::from_ptr((*args.add(1)).string).to_bytes();
                let global = (*args).uint;
                let advertised = (*args.add(2)).uint;
                let version = advertised.clamp(1, 6);
                let (slot, iface, is_wm) = match name {
                    b"wl_compositor" => (&mut host.compositor, &wl_compositor_interface, false),
                    b"xdg_wm_base" => (&mut host.wm, &WM, true),
                    _ => return 0,
                };
                if slot.is_null() {
                    let proxy = wl_proxy_marshal_flags(
                        object,
                        0,
                        iface,
                        version,
                        0,
                        global,
                        iface.name,
                        version,
                        null_mut::<c_void>(),
                    );
                    *slot = proxy;
                    if is_wm {
                        host.wm_version = version;
                    } else {
                        host.compositor_version = version;
                    }
                }
            } else if object == host.wm && opcode == 0 {
                // xdg_wm_base.ping. Answer pong with the same
                // serial, opcode 3, as the core backend does.
                wl_proxy_marshal_flags(host.wm, 3, null(), host.wm_version, 0, (*args).uint);
            } else if object == host.xdg && opcode == 0 {
                host.configured = true;
                wl_proxy_marshal_flags(host.xdg, 4, null(), host.wm_version, 0, (*args).uint);
            } else if object == host.top {
                match opcode {
                    0 => {
                        let size = [(*args).int, (*args.add(1)).int];
                        if size[0] > 0 && size[1] > 0 && size != host.size {
                            host.size = size;
                            host.size_changed = true;
                        }
                    }
                    1 => host.closed = true,
                    _ => {}
                }
            }
        }
        0
    }

    // SAFETY: The proxy belongs to this host connection on this
    // thread, and `host` keeps mutable provenance from the box.
    unsafe fn watch(host: *mut Host, proxy: Ptr) {
        let data = host.cast::<c_void>();
        // SAFETY: The caller contract covers the proxy and data.
        unsafe {
            wl_proxy_add_dispatcher(proxy, dispatch, data, null_mut());
        }
    }

    /// One host loop turn. Blocks in poll for up to 50 ms, then
    /// dispatches what arrived. Returns true when any event ran.
    fn turn(display: Ptr) -> bool {
        // SAFETY: The display stays live for the whole turn, and
        // poll writes only the revents field of the owned entry.
        unsafe {
            let _ = wl_display_flush(display);
            let mut had_event = false;
            if wl_display_prepare_read(display) == 0 {
                let mut pfd = PollFd {
                    fd: wl_display_get_fd(display),
                    events: POLLIN,
                    revents: 0,
                };
                if poll(&mut pfd, 1, 50) > 0 && pfd.revents & POLLIN != 0 {
                    had_event = wl_display_read_events(display) >= 0;
                } else {
                    wl_display_cancel_read(display);
                }
            }
            had_event |= wl_display_dispatch_pending(display) > 0;
            had_event
        }
    }

    pub fn run() -> DrawResult {
        // SAFETY: Owned storage and this thread's own connection.
        // The boxed host stays alive until after disconnect below.
        unsafe {
            let display = wl_display_connect(null());
            if display.is_null() {
                return Err(Error::WaylandUnavailable);
            }
            let mut host = Box::new(Host::new());
            let registry = wl_proxy_marshal_flags(
                display,
                1,
                &wl_registry_interface,
                1,
                0,
                null_mut::<c_void>(),
            );
            host.registry = registry;
            watch(&mut *host, registry);
            if wl_display_roundtrip(display) < 0 || host.compositor.is_null() || host.wm.is_null() {
                wl_display_disconnect(display);
                return Err(Error::MissingProtocol);
            }
            // Ping arrives on the wm base itself, so it needs a
            // dispatcher of its own from here on.
            watch(&mut *host, host.wm);
            let surface = wl_proxy_marshal_flags(
                host.compositor,
                0,
                &wl_surface_interface,
                host.compositor_version,
                0,
                null_mut::<c_void>(),
            );
            host.surface = surface;
            watch(&mut *host, surface);
            let xdg = wl_proxy_marshal_flags(
                host.wm,
                2,
                &XDG,
                host.wm_version,
                0,
                null_mut::<c_void>(),
                surface,
            );
            host.xdg = xdg;
            watch(&mut *host, xdg);
            let top =
                wl_proxy_marshal_flags(xdg, 1, &TOP, host.wm_version, 0, null_mut::<c_void>());
            host.top = top;
            watch(&mut *host, top);
            wl_proxy_marshal_flags(
                top,
                2,
                null(),
                host.wm_version,
                0,
                c"Risco embedded host".as_ptr(),
            );
            wl_proxy_marshal_flags(top, 3, null(), host.wm_version, 0, c"risco-embed".as_ptr());
            wl_proxy_marshal_flags(surface, 6, null(), host.compositor_version, 0);

            let mut waits = 0;
            loop {
                if host.configured || host.closed {
                    break;
                }
                turn(display);
                waits += 1;
                if waits > 200 {
                    wl_display_disconnect(display);
                    return Err(Error::SurfaceCreation);
                }
            }
            if host.closed {
                wl_display_disconnect(display);
                return Ok(());
            }

            // The host lends its surface. Risco never dispatches
            // on this display and never destroys the pointers.
            let window = ExternalWindow::wayland(display, surface, host.size)?;
            let mut renderer = ExternalRenderer::open(&window)?;
            let mut scene = Scene::default();
            let mut script = HostScript::new();
            let mut turns = 0u32;
            while !script.is_done() {
                let had_event = turn(display);
                turns += 1;
                if turns > 5000 || host.closed {
                    break;
                }
                if host.size_changed {
                    renderer.resize(host.size);
                    host.size_changed = false;
                }
                match script.on_turn(had_event) {
                    Action::Present => present_frame(&mut renderer, &mut scene)?,
                    Action::DamagePresent => {
                        renderer.damage();
                        present_frame(&mut renderer, &mut scene)?;
                    }
                    Action::ResizePresent => {
                        renderer.resize(SMALLER);
                        present_frame(&mut renderer, &mut scene)?;
                    }
                    Action::Wait | Action::Done => {}
                }
            }
            let presents = script.presents;
            let idle = script.idle_turns;
            drop(renderer);
            drop(window);
            for proxy in [
                host.top,
                host.xdg,
                host.surface,
                host.wm,
                host.compositor,
                host.registry,
            ] {
                if !proxy.is_null() {
                    wl_proxy_destroy(proxy);
                }
            }
            wl_display_disconnect(display);
            println!(
                "embedded host: {presents} presents, {idle} idle turns rested, final size {:?}",
                SMALLER
            );
            Ok(())
        }
    }
}

#[cfg(target_os = "windows")]
mod host {
    use super::{Action, HostScript, SMALLER, present_frame};
    use risco::{DrawResult, Error, ExternalRenderer, ExternalWindow, Scene};
    use std::ptr::null_mut;

    type Hw = *mut std::ffi::c_void;

    #[repr(C)]
    struct Point {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[repr(C)]
    struct Msg {
        hwnd: Hw,
        message: u32,
        w_param: usize,
        l_param: isize,
        time: u32,
        pt: Point,
        l_private: u32,
    }
    const _: () = assert!(std::mem::size_of::<Msg>() == 48);

    type Proc = unsafe extern "system" fn(Hw, u32, usize, isize) -> isize;

    #[repr(C)]
    struct WndClass {
        size: u32,
        style: u32,
        proc: Proc,
        cls_extra: i32,
        extra: i32,
        instance: Hw,
        icon: Hw,
        cursor: Hw,
        background: Hw,
        menu: *const u16,
        class_name: *const u16,
        icon_sm: Hw,
    }
    const _: () = assert!(std::mem::size_of::<WndClass>() == 80);

    const WM_DESTROY: u32 = 0x0002;
    const WM_QUIT: u32 = 0x0012;
    const PM_REMOVE: u32 = 0x0001;
    const QS_ALLINPUT: u32 = 0x04ff;
    const MWMO_INPUTAVAILABLE: u32 = 0x0004;
    const CW_USEDEFAULT: i32 = i32::MIN;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn RegisterClassExW(class: *const WndClass) -> u16;
        fn CreateWindowExW(
            ex_style: u32,
            class_name: *const u16,
            name: *const u16,
            style: u32,
            x: i32,
            y: i32,
            width: i32,
            height: i32,
            parent: Hw,
            menu: Hw,
            instance: Hw,
            params: *const std::ffi::c_void,
        ) -> Hw;
        fn DestroyWindow(hwnd: Hw) -> i32;
        fn DefWindowProcW(hwnd: Hw, msg: u32, w: usize, l: isize) -> isize;
        fn GetClientRect(hwnd: Hw, rect: *mut Rect) -> i32;
        fn GetModuleHandleW(name: *const u16) -> Hw;
        fn LoadCursorW(instance: Hw, name: *const u16) -> Hw;
        fn PeekMessageW(msg: *mut Msg, hwnd: Hw, min: u32, max: u32, remove: u32) -> i32;
        fn PostQuitMessage(code: i32);
        fn MsgWaitForMultipleObjectsEx(
            count: u32,
            handles: *const Hw,
            timeout: u32,
            mask: u32,
            flags: u32,
        ) -> u32;
        fn DispatchMessageW(msg: *const Msg) -> isize;
        fn TranslateMessage(msg: *const Msg) -> i32;
    }

    unsafe extern "system" fn window_proc(hwnd: Hw, msg: u32, w: usize, l: isize) -> isize {
        if msg == WM_DESTROY {
            // SAFETY: This is the host window on its own thread.
            unsafe { PostQuitMessage(0) };
            return 0;
        }
        // SAFETY: Documented values for the default procedure.
        unsafe { DefWindowProcW(hwnd, msg, w, l) }
    }

    static CLASS: [u16; 16] = [
        b'R' as u16,
        b'i' as u16,
        b's' as u16,
        b'c' as u16,
        b'o' as u16,
        b'E' as u16,
        b'm' as u16,
        b'b' as u16,
        b'e' as u16,
        b'd' as u16,
        b'H' as u16,
        b'o' as u16,
        b's' as u16,
        b't' as u16,
        0,
        0,
    ];

    pub fn run() -> DrawResult {
        // SAFETY: Every call below takes documented values on the
        // thread that creates and pumps this window.
        unsafe {
            let instance = GetModuleHandleW(std::ptr::null());
            if instance.is_null() {
                return Err(Error::SurfaceCreation);
            }
            let class = WndClass {
                size: std::mem::size_of::<WndClass>() as u32,
                style: 0x0003,
                proc: window_proc,
                cls_extra: 0,
                extra: 0,
                instance,
                icon: null_mut(),
                cursor: LoadCursorW(null_mut(), 32512usize as *const u16),
                background: null_mut(),
                menu: std::ptr::null(),
                class_name: CLASS.as_ptr(),
                icon_sm: null_mut(),
            };
            let registered = RegisterClassExW(&class) != 0 || get_last_error_embed() == 1410;
            if !registered {
                return Err(Error::SurfaceCreation);
            }
            // WS_OVERLAPPEDWINDOW | WS_VISIBLE.
            let hwnd = CreateWindowExW(
                0,
                CLASS.as_ptr(),
                wide_title().as_ptr(),
                0x10cf_0000,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                640,
                360,
                null_mut(),
                null_mut(),
                instance,
                std::ptr::null(),
            );
            if hwnd.is_null() {
                return Err(Error::SurfaceCreation);
            }
            let mut rect = Rect {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            if GetClientRect(hwnd, &mut rect) == 0 || rect.right <= 0 || rect.bottom <= 0 {
                DestroyWindow(hwnd);
                return Err(Error::SurfaceCreation);
            }
            let size = [rect.right - rect.left, rect.bottom - rect.top];
            let window = ExternalWindow::win32(instance, hwnd, size)?;
            let mut renderer = ExternalRenderer::open(&window)?;
            let mut scene = Scene::default();
            let mut script = HostScript::new();
            let mut turns = 0u32;
            while !script.is_done() {
                let waited = MsgWaitForMultipleObjectsEx(
                    0,
                    std::ptr::null(),
                    50,
                    QS_ALLINPUT,
                    MWMO_INPUTAVAILABLE,
                );
                let _ = waited;
                let mut had_event = false;
                loop {
                    let mut msg: Msg = std::mem::zeroed();
                    if PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) == 0 {
                        break;
                    }
                    had_event = true;
                    if msg.message == WM_QUIT {
                        script.phase = super::Phase::Done;
                        break;
                    }
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                turns += 1;
                if turns > 5000 {
                    break;
                }
                let mut now_rect = Rect {
                    left: 0,
                    top: 0,
                    right: 0,
                    bottom: 0,
                };
                if GetClientRect(hwnd, &mut now_rect) != 0 {
                    let now = [
                        now_rect.right - now_rect.left,
                        now_rect.bottom - now_rect.top,
                    ];
                    if now != renderer.size() && now[0] > 0 && now[1] > 0 {
                        renderer.resize(now);
                    }
                }
                match script.on_turn(had_event) {
                    Action::Present => present_frame(&mut renderer, &mut scene)?,
                    Action::DamagePresent => {
                        renderer.damage();
                        present_frame(&mut renderer, &mut scene)?;
                    }
                    Action::ResizePresent => {
                        renderer.resize(SMALLER);
                        present_frame(&mut renderer, &mut scene)?;
                    }
                    Action::Wait | Action::Done => {}
                }
            }
            let presents = script.presents;
            let idle = script.idle_turns;
            drop(renderer);
            drop(window);
            DestroyWindow(hwnd);
            println!("embedded host: {presents} presents, {idle} idle turns rested");
            Ok(())
        }
    }

    fn wide_title() -> Vec<u16> {
        "Risco embedded host"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect()
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetLastError() -> u32;
    }

    fn get_last_error_embed() -> u32 {
        // SAFETY: No arguments, documented thread-local read.
        unsafe { GetLastError() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_turns_rest_until_damage_then_resize_fires_once() {
        let mut script = HostScript::new();
        // First frame, then events keep the host resting.
        assert_eq!(script.on_turn(false), Action::Present);
        for _ in 0..10 {
            assert_eq!(script.on_turn(true), Action::Wait);
            assert_eq!(script.presents, 1);
        }
        // Quiet turns accumulate to the damage schedule.
        assert_eq!(script.on_turn(false), Action::Wait);
        assert_eq!(script.on_turn(false), Action::Wait);
        assert_eq!(script.on_turn(false), Action::DamagePresent);
        assert_eq!(script.presents, 2);
        // The resize follows exactly once, then the host stops.
        assert_eq!(script.on_turn(true), Action::ResizePresent);
        assert_eq!(script.presents, 3);
        for _ in 0..5 {
            assert_eq!(script.on_turn(false), Action::Done);
        }
        assert_eq!(script.presents, 3);
        assert!(script.is_done());
    }

    #[test]
    fn repeated_idle_cycles_never_present_without_damage() {
        let mut script = HostScript::new();
        assert_eq!(script.on_turn(true), Action::Present);
        for cycle in 0..3 {
            // One event resets the quiet count in each cycle.
            assert_eq!(script.on_turn(true), Action::Wait, "cycle {cycle}");
            assert_eq!(script.on_turn(false), Action::Wait, "cycle {cycle}");
            assert_eq!(script.on_turn(false), Action::Wait, "cycle {cycle}");
            assert_eq!(script.presents, 1, "cycle {cycle}");
        }
        assert_eq!(script.on_turn(false), Action::DamagePresent);
        assert_eq!(script.presents, 2);
    }
}
