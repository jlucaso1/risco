//! Win32 window, message pump and input translation.
//!
//! The window is created on the calling thread and every message is
//! pumped by that same thread, which HWND affinity requires. Nested
//! windows share the thread message queue. Their dispatchers only
//! touch their own state, so nesting is safe.

#[cfg(feature = "input")]
use super::CursorShape;
#[cfg(feature = "input")]
use super::ResizeEdge;
#[cfg(feature = "input")]
use super::input::{InputEvent, InputTracker, PointerAxis, PointerButton};
use super::{
    Decorations, Event, FramePacing, NOMINAL_FRAME_MS, NativeHandle, Pacing, WindowCapabilities,
    WindowOptions, WindowState, check_bound, check_bound_pair, check_title, frame_pacing,
    frame_request_due, options_bounds, pixel_dimension, remaining, wait_timeout_ms,
};
use crate::{DrawResult, Error};
#[cfg(feature = "input")]
use std::cell::RefCell;
#[cfg(feature = "wake")]
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::{
    cell::Cell,
    ffi::CStr,
    marker::PhantomData,
    ptr::{null, null_mut},
    sync::OnceLock,
    time::Instant,
};

type Hwnd = *mut std::ffi::c_void;
type Hinstance = *mut std::ffi::c_void;

const WM_CREATE: u32 = 0x0001;
const WM_DESTROY: u32 = 0x0002;
const WM_SIZE: u32 = 0x0005;
const WM_PAINT: u32 = 0x000f;
const WM_CLOSE: u32 = 0x0010;
const WM_QUIT: u32 = 0x0012;
const WM_ERASEBKGND: u32 = 0x0014;
const WM_KEYDOWN: u32 = 0x0100;
const WM_KEYUP: u32 = 0x0101;
#[cfg(feature = "input")]
const WM_CHAR: u32 = 0x0102;
#[cfg(feature = "input")]
const WM_SETCURSOR: u32 = 0x0020;
#[cfg(feature = "input")]
const HTCLIENT: u16 = 1;
#[cfg(feature = "input")]
const WM_SYSKEYDOWN: u32 = 0x0104;
#[cfg(feature = "input")]
const WM_SYSKEYUP: u32 = 0x0105;
#[cfg(feature = "input")]
const WM_CANCELMODE: u32 = 0x001f;
#[cfg(feature = "input")]
const WM_CAPTURECHANGED: u32 = 0x0215;
#[cfg(feature = "input")]
const WM_SETFOCUS: u32 = 0x0007;
#[cfg(feature = "input")]
const WM_KILLFOCUS: u32 = 0x0008;
#[cfg(feature = "input")]
const WM_MOUSEMOVE: u32 = 0x0200;
#[cfg(feature = "input")]
const WM_LBUTTONDOWN: u32 = 0x0201;
#[cfg(feature = "input")]
const WM_LBUTTONUP: u32 = 0x0202;
#[cfg(feature = "input")]
const WM_RBUTTONDOWN: u32 = 0x0204;
#[cfg(feature = "input")]
const WM_RBUTTONUP: u32 = 0x0205;
#[cfg(feature = "input")]
const WM_MBUTTONDOWN: u32 = 0x0207;
#[cfg(feature = "input")]
const WM_MBUTTONUP: u32 = 0x0208;
#[cfg(feature = "input")]
const WM_MOUSEWHEEL: u32 = 0x020a;
#[cfg(feature = "input")]
const WM_MOUSEHWHEEL: u32 = 0x020e;
#[cfg(feature = "input")]
const WM_MOUSELEAVE: u32 = 0x02a3;
const WM_DPICHANGED: u32 = 0x02e0;
const WM_GETMINMAXINFO: u32 = 0x0024;
const WM_ACTIVATE: u32 = 0x0006;
const WM_ENTERSIZEMOVE: u32 = 0x0231;
const WM_EXITSIZEMOVE: u32 = 0x0232;
#[cfg(feature = "input")]
const WM_SYSCOMMAND: u32 = 0x0112;
#[cfg(feature = "input")]
const WM_NCLBUTTONDOWN: u32 = 0x00a1;
#[cfg(feature = "input")]
const HTCAPTION: usize = 2;
const SIZE_MINIMIZED: usize = 1;
const WS_OVERLAPPEDWINDOW: u32 = 0x00cf_0000;
const WS_CAPTION: u32 = 0x00c0_0000;
const WS_THICKFRAME: u32 = 0x0004_0000;
const WS_MAXIMIZEBOX: u32 = 0x0001_0000;
const WS_MINIMIZEBOX: u32 = 0x0002_0000;
const WS_VISIBLE: u32 = 0x1000_0000;
const WS_POPUP: u32 = 0x8000_0000;
const GWL_STYLE: i32 = -16;
const GWLP_USERDATA: i32 = -21;
const CW_USEDEFAULT: i32 = i32::MIN;
const SWP_NOSIZE: u32 = 0x0001;
const SWP_NOMOVE: u32 = 0x0002;
const SWP_NOZORDER: u32 = 0x0004;
const SWP_NOACTIVATE: u32 = 0x0010;
const SWP_FRAMECHANGED: u32 = 0x0020;
const SWP_SHOWWINDOW: u32 = 0x0040;
const SW_SHOWNORMAL: i32 = 1;
const SW_SHOWMINIMIZED: u32 = 2;
const SW_SHOWMAXIMIZED: i32 = 3;
const SW_MINIMIZE: i32 = 6;
const SW_RESTORE: i32 = 9;
const MONITOR_DEFAULTTOPRIMARY: u32 = 1;
#[cfg(feature = "input")]
const TPM_RETURNCMD: u32 = 0x0100;
const PM_REMOVE: u32 = 0x0001;
const PM_NOYIELD: u32 = 0x0002;
const QS_ALLINPUT: u32 = 0x04ff;
const MWMO_INPUTAVAILABLE: u32 = 0x0004;
const WAIT_OBJECT_0: u32 = 0;
const WAIT_FAILED: u32 = u32::MAX;
const WAIT_TIMEOUT: u32 = 258;
const INFINITE: u32 = u32::MAX;
#[cfg(feature = "input")]
const TME_LEAVE: u32 = 0x0000_0002;
const WM_NCDESTROY: u32 = 0x0082;
const CS_HREDRAW: u32 = 0x0002;
const CS_VREDRAW: u32 = 0x0001;
// DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2.
const DPI_PER_MONITOR_V2: isize = -4;
const ERROR_CLASS_ALREADY_EXISTS: u32 = 1410;

#[repr(C)]
#[derive(Default)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}
const _: () = assert!(size_of::<Rect>() == 16);

#[repr(C)]
#[derive(Default)]
struct Point {
    x: i32,
    y: i32,
}
const _: () = assert!(size_of::<Point>() == 8);

#[repr(C)]
struct Msg {
    hwnd: Hwnd,
    message: u32,
    w_param: usize,
    l_param: isize,
    time: u32,
    pt: Point,
    l_private: u32,
}
const _: () = {
    assert!(size_of::<Msg>() == 48);
    assert!(core::mem::offset_of!(Msg, w_param) == 16);
    assert!(core::mem::offset_of!(Msg, l_param) == 24);
};

type WndProc = unsafe extern "system" fn(Hwnd, u32, usize, isize) -> isize;

#[repr(C)]
struct WndClassEx {
    cb_size: u32,
    style: u32,
    wnd_proc: WndProc,
    cb_cls_extra: i32,
    cb_wnd_extra: i32,
    h_instance: Hinstance,
    h_icon: *mut std::ffi::c_void,
    h_cursor: *mut std::ffi::c_void,
    hbr_background: *mut std::ffi::c_void,
    menu_name: *const u16,
    class_name: *const u16,
    h_icon_sm: *mut std::ffi::c_void,
}
const _: () = {
    assert!(size_of::<WndClassEx>() == 80);
    assert!(core::mem::offset_of!(WndClassEx, wnd_proc) == 8);
    assert!(core::mem::offset_of!(WndClassEx, class_name) == 64);
};

#[repr(C)]
struct CreateStruct {
    create_params: *const std::ffi::c_void,
    h_instance: Hinstance,
    h_menu: *mut std::ffi::c_void,
    hwnd_parent: Hwnd,
    cy: i32,
    cx: i32,
    y: i32,
    x: i32,
    style: u32,
    name: *const u16,
    class_name: *const u16,
    win32_style: u32,
}
const _: () = {
    assert!(size_of::<CreateStruct>() == 80);
    assert!(core::mem::offset_of!(CreateStruct, create_params) == 0);
};

#[cfg(feature = "input")]
#[repr(C)]
struct TrackMouseEvent {
    cb_size: u32,
    flags: u32,
    hwnd_track: Hwnd,
}
#[cfg(feature = "input")]
const _: () = assert!(size_of::<TrackMouseEvent>() == 16);

#[repr(C)]
struct MinMaxInfo {
    pt_reserved: Point,
    pt_max_size: Point,
    pt_max_position: Point,
    pt_min_track_size: Point,
    pt_max_track_size: Point,
}
const _: () = assert!(size_of::<MinMaxInfo>() == 40);

#[repr(C)]
struct MonitorInfo {
    cb_size: u32,
    rc_monitor: Rect,
    rc_work: Rect,
    dw_flags: u32,
}
const _: () = assert!(size_of::<MonitorInfo>() == 40);

#[repr(C)]
struct WindowPlacement {
    length: u32,
    flags: u32,
    show_cmd: u32,
    min_position: Point,
    max_position: Point,
    normal_rect: Rect,
}
const _: () = assert!(size_of::<WindowPlacement>() == 44);

#[repr(C)]
struct PaintStruct {
    hdc: *mut std::ffi::c_void,
    erase: i32,
    rc_paint: Rect,
    restore: i32,
    update: i32,
    reserved: [u8; 32],
}

#[link(name = "user32")]
unsafe extern "system" {
    fn RegisterClassExW(class: *const WndClassEx) -> u16;
    fn CreateWindowExW(
        ex_style: u32,
        class_name: *const u16,
        window_name: *const u16,
        style: u32,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        parent: Hwnd,
        menu: *mut std::ffi::c_void,
        instance: Hinstance,
        params: *const std::ffi::c_void,
    ) -> Hwnd;
    fn DestroyWindow(hwnd: Hwnd) -> i32;
    fn DefWindowProcW(hwnd: Hwnd, msg: u32, w_param: usize, l_param: isize) -> isize;
    fn GetClientRect(hwnd: Hwnd, rect: *mut Rect) -> i32;
    fn SetWindowPos(hwnd: Hwnd, after: Hwnd, x: i32, y: i32, cx: i32, cy: i32, flags: u32) -> i32;
    fn AdjustWindowRectExForDpi(
        rect: *mut Rect,
        style: u32,
        has_menu: i32,
        ex_style: u32,
        dpi: u32,
    ) -> i32;
    fn AdjustWindowRectEx(rect: *mut Rect, style: u32, has_menu: i32, ex_style: u32) -> i32;
    fn GetDpiForWindow(hwnd: Hwnd) -> u32;
    fn SetThreadDpiAwarenessContext(context: isize) -> isize;
    #[cfg(test)]
    fn GetThreadDpiAwarenessContext() -> isize;
    fn LoadCursorW(instance: Hinstance, name: *const u16) -> *mut std::ffi::c_void;
    #[cfg(feature = "input")]
    fn SetCursor(cursor: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
    #[cfg(test)]
    fn PostMessageW(hwnd: Hwnd, msg: u32, w_param: usize, l_param: isize) -> i32;
    #[cfg(all(test, feature = "input"))]
    fn PostQuitMessage(exit_code: i32);
    fn PeekMessageW(
        msg: *mut Msg,
        hwnd: Hwnd,
        min_filter: u32,
        max_filter: u32,
        remove: u32,
    ) -> i32;
    fn MsgWaitForMultipleObjectsEx(
        count: u32,
        handles: *const *mut std::ffi::c_void,
        timeout: u32,
        mask: u32,
        flags: u32,
    ) -> u32;
    fn DispatchMessageW(msg: *const Msg) -> isize;
    fn TranslateMessage(msg: *const Msg) -> i32;
    fn ShowWindow(hwnd: Hwnd, cmd: i32) -> i32;
    fn UpdateWindow(hwnd: Hwnd) -> i32;
    fn GetWindowLongPtrW(hwnd: Hwnd, index: i32) -> isize;
    fn SetWindowLongPtrW(hwnd: Hwnd, index: i32, value: isize) -> isize;
    fn SetWindowTextW(hwnd: Hwnd, text: *const u16) -> i32;
    fn GetWindowRect(hwnd: Hwnd, rect: *mut Rect) -> i32;
    fn IsZoomed(hwnd: Hwnd) -> i32;
    fn MonitorFromWindow(hwnd: Hwnd, flags: u32) -> *mut std::ffi::c_void;
    fn GetWindowPlacement(hwnd: Hwnd, placement: *mut WindowPlacement) -> i32;
    fn SetWindowPlacement(hwnd: Hwnd, placement: *const WindowPlacement) -> i32;
    fn GetMonitorInfoW(monitor: *mut std::ffi::c_void, info: *mut MonitorInfo) -> i32;
    #[cfg(feature = "input")]
    fn SendMessageW(hwnd: Hwnd, msg: u32, w_param: usize, l_param: isize) -> isize;
    #[cfg(feature = "input")]
    fn GetSystemMenu(hwnd: Hwnd, revert: i32) -> *mut std::ffi::c_void;
    #[cfg(feature = "input")]
    fn TrackPopupMenuEx(
        menu: *mut std::ffi::c_void,
        flags: u32,
        x: i32,
        y: i32,
        hwnd: Hwnd,
        rect: *const Rect,
    ) -> u32;
    #[cfg(feature = "input")]
    fn ClientToScreen(hwnd: Hwnd, point: *mut Point) -> i32;
    #[cfg(feature = "input")]
    #[link_name = "TrackMouseEvent"]
    fn track_mouse_event(event: *mut TrackMouseEvent) -> i32;
    fn BeginPaint(hwnd: Hwnd, paint: *mut PaintStruct) -> *mut std::ffi::c_void;
    fn EndPaint(hwnd: Hwnd, paint: *const PaintStruct) -> i32;
    #[cfg(feature = "input")]
    fn GetKeyboardState(state: *mut u8) -> i32;
    #[cfg(feature = "input")]
    fn MapVirtualKeyW(code: u32, mode: u32) -> u32;
    #[cfg(feature = "input")]
    fn SetCapture(hwnd: Hwnd) -> Hwnd;
    #[cfg(feature = "input")]
    fn GetCapture() -> Hwnd;
    #[cfg(feature = "input")]
    fn ReleaseCapture() -> i32;
    #[cfg(feature = "clipboard")]
    fn OpenClipboard(owner: Hwnd) -> i32;
    #[cfg(feature = "clipboard")]
    fn CloseClipboard() -> i32;
    #[cfg(feature = "clipboard")]
    fn EmptyClipboard() -> i32;
    #[cfg(feature = "clipboard")]
    fn SetClipboardData(format: u32, data: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
    #[cfg(feature = "clipboard")]
    fn GetClipboardData(format: u32) -> *mut std::ffi::c_void;
    #[cfg(feature = "clipboard")]
    fn IsClipboardFormatAvailable(format: u32) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> Hinstance;
    fn GetLastError() -> u32;
    fn GetTickCount64() -> u64;
    #[cfg(feature = "wake")]
    fn CreateEventW(
        attrs: *const std::ffi::c_void,
        manual: i32,
        initial: i32,
        name: *const u16,
    ) -> RawHandle;
    #[cfg(feature = "wake")]
    fn SetEvent(event: RawHandle) -> i32;
    #[cfg(feature = "wake")]
    fn ResetEvent(event: RawHandle) -> i32;
    #[cfg(feature = "clipboard")]
    fn GlobalAlloc(flags: u32, bytes: usize) -> *mut std::ffi::c_void;
    #[cfg(feature = "clipboard")]
    fn GlobalLock(data: *mut std::ffi::c_void) -> *mut u8;
    #[cfg(feature = "clipboard")]
    fn GlobalUnlock(data: *mut std::ffi::c_void) -> i32;
    #[cfg(feature = "clipboard")]
    fn GlobalFree(data: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
    #[cfg(feature = "clipboard")]
    fn GlobalSize(data: *mut std::ffi::c_void) -> usize;
}

#[cfg(feature = "wake")]
pub(super) struct Signal(OwnedHandle);

#[cfg(feature = "wake")]
impl Signal {
    pub fn new() -> DrawResult<Self> {
        // SAFETY: The unnamed event starts clear. Reset it at delivery so
        // poll and simultaneous native redraws consume the same request.
        // A non-null result is a new handle owned by this signal.
        unsafe {
            let raw = CreateEventW(null(), 1, 0, null());
            if raw.is_null() {
                return Err(Error::Wake);
            }
            Ok(Self(OwnedHandle::from_raw_handle(raw)))
        }
    }

    pub fn set(&self) -> DrawResult {
        // SAFETY: The shared owner keeps the event live through SetEvent.
        if unsafe { SetEvent(self.0.as_raw_handle()) } == 0 {
            return Err(Error::Wake);
        }
        Ok(())
    }

    pub fn reset(&self) -> DrawResult {
        // SAFETY: Only the window thread resets this live event.
        if unsafe { ResetEvent(self.0.as_raw_handle()) } == 0 {
            return Err(Error::Disconnected);
        }
        Ok(())
    }
}

#[cfg(feature = "soft-present")]
#[link(name = "gdi32")]
unsafe extern "system" {
    fn GetDC(hwnd: Hwnd) -> *mut std::ffi::c_void;
    fn ReleaseDC(hwnd: Hwnd, dc: *mut std::ffi::c_void) -> i32;
    fn CreateCompatibleDC(dc: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
    fn DeleteDC(dc: *mut std::ffi::c_void) -> i32;
    fn CreateDIBSection(
        dc: *mut std::ffi::c_void,
        info: *const BitmapInfo,
        usage: u32,
        bits: *mut *mut std::ffi::c_void,
        section: *mut std::ffi::c_void,
        offset: u32,
    ) -> *mut std::ffi::c_void;
    fn SelectObject(dc: *mut std::ffi::c_void, obj: *mut std::ffi::c_void)
    -> *mut std::ffi::c_void;
    fn DeleteObject(obj: *mut std::ffi::c_void) -> i32;
    fn BitBlt(
        dst: *mut std::ffi::c_void,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        src: *mut std::ffi::c_void,
        src_x: i32,
        src_y: i32,
        rop: u32,
    ) -> i32;
    fn GdiFlush() -> i32;
}

/// BITMAPINFOHEADER plus the one color entry a 32-bit BI_RGB
/// section needs in its header block.
#[cfg(feature = "soft-present")]
#[repr(C)]
struct BitmapInfo {
    size: u32,
    width: i32,
    height: i32,
    planes: u16,
    bit_count: u16,
    compression: u32,
    size_image: u32,
    x_pels_per_meter: i32,
    y_pels_per_meter: i32,
    colors_used: u32,
    colors_important: u32,
    colors: [u32; 1],
}

#[link(name = "dwmapi")]
unsafe extern "system" {
    fn DwmFlush() -> i32;
}

fn process_instance() -> Hinstance {
    // SAFETY: A null module name returns this process image handle.
    unsafe { GetModuleHandleW(null()) }
}

fn tick_ms() -> u64 {
    // SAFETY: GetTickCount64 takes no arguments and only reads the tick count.
    unsafe { GetTickCount64() }
}

fn wait_for_message(timeout_ms: u32) -> u32 {
    // SAFETY: A zero handle count with a null array waits only for
    // queued messages. The timeout is a documented wait argument.
    unsafe { MsgWaitForMultipleObjectsEx(0, null(), timeout_ms, QS_ALLINPUT, MWMO_INPUTAVAILABLE) }
}

static CLASS_NAME: [u16; 12] = [
    b'R' as u16,
    b'i' as u16,
    b's' as u16,
    b'c' as u16,
    b'o' as u16,
    b'W' as u16,
    b'i' as u16,
    b'n' as u16,
    b'd' as u16,
    b'o' as u16,
    b'w' as u16,
    0,
];

static CLASS_OK: OnceLock<bool> = OnceLock::new();

fn ensure_class(instance: Hinstance) -> bool {
    *CLASS_OK.get_or_init(|| unsafe {
        // SAFETY: The class struct outlives the call. RegisterClassExW copies it.
        // The cursor argument is the IDC_ARROW resource identifier, not a pointer.
        let class = WndClassEx {
            cb_size: size_of::<WndClassEx>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            wnd_proc: window_proc,
            cb_cls_extra: 0,
            cb_wnd_extra: 0,
            h_instance: instance,
            h_icon: null_mut(),
            h_cursor: LoadCursorW(null_mut(), 32512usize as *const u16),
            hbr_background: null_mut(),
            menu_name: null(),
            class_name: CLASS_NAME.as_ptr(),
            h_icon_sm: null_mut(),
        };
        RegisterClassExW(&class) != 0 || GetLastError() == ERROR_CLASS_ALREADY_EXISTS
    })
}

/// Scoped per-thread DPI awareness. The window is created and pumped
/// under per-monitor-aware-v2 on this thread only. The previous thread
/// context returns when the guard drops, after the connection and its
/// window are gone. The process-wide context never changes.
struct DpiGuard {
    previous: isize,
}

impl DpiGuard {
    fn new() -> Self {
        // SAFETY: The value is a documented DPI_AWARENESS_CONTEXT. The
        // call returns the previous context, or null on failure, and
        // null means there is nothing to restore.
        let previous = unsafe { SetThreadDpiAwarenessContext(DPI_PER_MONITOR_V2) };
        Self { previous }
    }
}

impl Drop for DpiGuard {
    fn drop(&mut self) {
        if self.previous != 0 {
            // SAFETY: previous came from the matching setter on this
            // thread and is restored exactly once here.
            unsafe {
                SetThreadDpiAwarenessContext(self.previous);
            }
        }
    }
}

/// Physical key translation to the evdev codes `Key` constants carry.
/// Letter, digit and punctuation keys map by scan code, which names a
/// physical position and does not depend on the active layout. The
/// generic shift, control and menu virtual keys resolve their left
/// and right sides from the scan code and the extended flag in
/// `lParam`. Extended keys cover the navigation cluster, keypad
/// enter and divide, the Windows keys and right control and alt.
/// Unmapped keys return None.
const fn key_code(vk: u32, scan: u32, extended: bool) -> Option<u32> {
    match vk {
        0x13 => return Some(119),
        0x2c => return Some(99),
        _ => {}
    }
    if extended {
        match scan {
            0x1c => return Some(96),
            0x35 => return Some(98),
            0x37 => return Some(99),
            0x47 => return Some(102),
            0x48 => return Some(103),
            0x49 => return Some(104),
            0x4b => return Some(105),
            0x4d => return Some(106),
            0x4f => return Some(107),
            0x50 => return Some(108),
            0x51 => return Some(109),
            0x52 => return Some(110),
            0x53 => return Some(111),
            0x1d => return Some(97),
            0x38 => return Some(100),
            0x5b => return Some(125),
            0x5c => return Some(126),
            0x5d => return Some(127),
            _ => {}
        }
    }
    match vk {
        0x10 => match scan {
            0x2a => return Some(42),
            0x36 => return Some(54),
            _ => return None,
        },
        0x11 => match scan {
            0x1d => return Some(29),
            _ => return None,
        },
        0x12 => match scan {
            0x38 => return Some(56),
            _ => return None,
        },
        _ => {}
    }
    // These non-extended set 1 scan codes already equal their evdev values.
    if matches!(scan,1..=0x53 | 0x57..=0x58) {
        return Some(scan);
    }
    Some(match vk {
        0x1b => 1,
        0x31..=0x39 => vk - 0x31 + 2,
        0x30 => 11,
        0xbd => 12,
        0xbb => 13,
        0x08 => 14,
        0x09 => 15,
        0x51 => 16,
        0x57 => 17,
        0x45 => 18,
        0x52 => 19,
        0x54 => 20,
        0x59 => 21,
        0x55 => 22,
        0x49 => 23,
        0x4f => 24,
        0x50 => 25,
        0xdb => 26,
        0xdd => 27,
        0x0d => 28,
        0xa2 => 29,
        0x41 => 30,
        0x53 => 31,
        0x44 => 32,
        0x46 => 33,
        0x47 => 34,
        0x48 => 35,
        0x4a => 36,
        0x4b => 37,
        0x4c => 38,
        0xba => 39,
        0xde => 40,
        0xc0 => 41,
        0xa0 => 42,
        0xdc => 43,
        0x5a => 44,
        0x58 => 45,
        0x43 => 46,
        0x56 => 47,
        0x42 => 48,
        0x4e => 49,
        0x4d => 50,
        0xbc => 51,
        0xbe => 52,
        0xbf => 53,
        0xa1 => 54,
        0x6a => 55,
        0xa4 => 56,
        0x20 => 57,
        0x14 => 58,
        0x70..=0x79 => vk - 0x70 + 59,
        0x90 => 69,
        0x91 => 70,
        0x7a => 87,
        0x7b => 88,
        0xa5 => 100,
        0xa3 => 97,
        0x24 => 102,
        0x26 => 103,
        0x21 => 104,
        0x25 => 105,
        0x27 => 106,
        0x23 => 107,
        0x28 => 108,
        0x22 => 109,
        0x2d => 110,
        0x2e => 111,
        0x60 => 82,
        0x61 => 79,
        0x62 => 80,
        0x63 => 81,
        0x64 => 75,
        0x65 => 76,
        0x66 => 77,
        0x67 => 71,
        0x68 => 72,
        0x69 => 73,
        0x6b => 78,
        0x6d => 74,
        0x6e => 83,
        0x6f => 98,
        0x5b => 125,
        0x5c => 126,
        _ => return None,
    })
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum FramePhase {
    #[default]
    Idle,
    Pending,
    Presented,
}

#[derive(Default)]
struct State {
    #[cfg(feature = "gestures")]
    gestures: gestures::Tracker,
    #[cfg(feature = "wake")]
    wake: super::wake::Wake,
    logical: Cell<[i32; 2]>,
    pixels: Cell<[i32; 2]>,
    #[cfg(test)]
    size_serial: Cell<u64>,
    dpi: Cell<u32>,
    dirty: Cell<bool>,
    // Windows invalidated part of the client area. The next CPU
    // present must blit the whole frame whatever damage the
    // caller names, because the invalidated region may lie
    // outside every damage rectangle.
    #[cfg(feature = "soft-present")]
    repaint: Cell<bool>,
    close: Cell<bool>,
    space: Cell<bool>,
    frame: Cell<FramePhase>,
    pacing: Cell<Pacing>,
    frame_deadline: Cell<u64>,
    style: Cell<u32>,
    decorations: Cell<Decorations>,
    resizable: Cell<bool>,
    min_size: Cell<[i32; 2]>,
    max_size: Cell<[i32; 2]>,
    fullscreen: Cell<bool>,
    saved_bounds: Cell<[i32; 4]>,
    saved_logical: Cell<[i32; 2]>,
    saved_show_cmd: Cell<u32>,
    resizing: Cell<bool>,
    activated: Cell<bool>,
    #[cfg(feature = "input")]
    pointer_tracked: Cell<bool>,
    #[cfg(feature = "input")]
    input: RefCell<InputTracker>,
    #[cfg(feature = "input")]
    cursor: Cell<CursorShape>,
    #[cfg(feature = "input")]
    pending_surrogate: Cell<u16>,
}

impl State {
    escape_pressed_method!();

    /// One ordinary key press, fresh or repeated. Only a fresh
    /// press fires the legacy Escape and Space actions, so holding
    /// Escape across a policy change cannot close on a repeat.
    /// System keys never reach this path: they keep forwarding to
    /// the default procedure, which is what makes Alt+F4 close.
    fn ordinary_key_down(&self, code: u32, repeat: bool) {
        if !repeat {
            match code {
                1 => self.escape_pressed(),
                57 => self.space.set(true),
                _ => {}
            }
        }
        #[cfg(feature = "input")]
        self.key_down(code, repeat);
    }
}

#[cfg(feature = "input")]
impl State {
    sync_input_dirty_method!();

    // Ordinary and system key messages share this tracking. The
    // system-key arms forward to the default procedure afterwards, so
    // native accelerators keep working.
    fn key_down(&self, code: u32, repeat: bool) {
        if self.input.borrow().keyboard_focused() && !repeat {
            self.input.borrow_mut().press_key_event(code);
        }
    }

    fn key_up(&self, code: u32) {
        self.input.borrow_mut().release_key(code);
    }

    /// Apply the stored cursor shape. Runs on the window thread,
    /// from the message procedure or from `Connection::set_cursor`
    /// between waits. A null cursor removes the pointer from the
    /// screen, and handling `WM_SETCURSOR` stops the system from
    /// restoring the class cursor over it.
    fn apply_cursor(&self) {
        let shape = self.cursor.get();
        // SAFETY: LoadCursorW and SetCursor take documented values
        // on this thread. A null return keeps the current cursor.
        unsafe {
            if shape == CursorShape::Hidden {
                SetCursor(null_mut());
            } else {
                let cursor = LoadCursorW(
                    null_mut(),
                    usize::from(win32_cursor_id(shape)) as *const u16,
                );
                if !cursor.is_null() {
                    SetCursor(cursor);
                }
            }
        }
    }

    /// Queue one `WM_CHAR` code unit as committed text. Astral
    /// scalars arrive as a surrogate pair across two messages, so
    /// a high surrogate waits for the next unit. A lone surrogate
    /// of either kind is dropped, never queued.
    fn queue_wm_char(&self, unit: u16) {
        if (0xD800..0xDC00).contains(&unit) {
            self.pending_surrogate.set(unit);
            return;
        }
        let high = self.pending_surrogate.replace(0);
        let scalar = if high != 0 && (0xDC00..0xE000).contains(&unit) {
            char::from_u32(
                0x1_0000 + (((u32::from(high) - 0xD800) << 10) + u32::from(unit - 0xDC00)),
            )
        } else {
            char::from_u32(u32::from(unit))
        };
        if let Some(text) = scalar
            && self.input.borrow().keyboard_focused()
        {
            self.input.borrow_mut().queue_text(text);
        }
    }

    fn seed_focus(&self) {
        // A single queue snapshot avoids counting and then copying a set
        // that can change between calls. Skip aggregate modifiers and buttons.
        let mut keys = [0u8; 256];
        // SAFETY: GetKeyboardState fills exactly 256 bytes on this thread.
        if unsafe { GetKeyboardState(keys.as_mut_ptr()) } == 0 {
            self.input.borrow_mut().queue_reset();
        }
        self.input
            .borrow_mut()
            .seed_keyboard((8..256u32).filter_map(|vk| {
                if keys[vk as usize] & 0x80 == 0 || matches!(vk, 0x10..=0x12) {
                    return None;
                }
                // SAFETY: MAPVK_VK_TO_VSC_EX returns a scan code and optional prefix.
                let scan = unsafe { MapVirtualKeyW(vk, 4) };
                key_code(vk, scan & 0xff, scan >> 8 == 0xe0)
            }));
    }
}

/// `MAKEINTRESOURCE` identifier of one shape's system cursor.
/// `Hidden` never loads one and maps to zero.
#[cfg(feature = "input")]
fn win32_cursor_id(shape: CursorShape) -> u16 {
    match shape {
        CursorShape::Default => 32512,
        CursorShape::Pointer => 32649,
        CursorShape::Text => 32513,
        CursorShape::Move => 32646,
        CursorShape::ResizeEw => 32644,
        CursorShape::ResizeNs => 32645,
        CursorShape::ResizeNesw => 32643,
        CursorShape::ResizeNwse => 32642,
        CursorShape::Hidden => 0,
    }
}

fn logical_dimension(pixels: i32, dpi: u32) -> i32 {
    if pixels <= 0 || dpi == 0 {
        return pixels;
    }
    ((pixels as i64 * 96 + dpi as i64 / 2) / dpi as i64) as i32
}

/// Window style for one decoration and resize choice. Client
/// side drops the caption and its system buttons but keeps the
/// border, so resize edges still work under a custom title bar.
/// A fixed window also drops the thick frame and maximize box.
fn style_for(decorations: Decorations, resizable: bool) -> u32 {
    let mut style = WS_OVERLAPPEDWINDOW | WS_VISIBLE;
    if decorations == Decorations::ClientSide {
        style &= !WS_CAPTION;
    }
    if !resizable {
        style &= !(WS_THICKFRAME | WS_MAXIMIZEBOX);
    }
    style
}

/// `HT*` hit test value for one resize edge, for the system
/// resize loop. `HTCAPTION` covers a whole-window drag.
#[cfg(feature = "input")]
fn ht_for(edge: ResizeEdge) -> usize {
    match edge {
        ResizeEdge::Top => 12,
        ResizeEdge::Bottom => 15,
        ResizeEdge::Left => 10,
        ResizeEdge::Right => 11,
        ResizeEdge::TopLeft => 13,
        ResizeEdge::TopRight => 14,
        ResizeEdge::BottomLeft => 16,
        ResizeEdge::BottomRight => 17,
    }
}

/// Move or resize the window to a rectangle's size.
///
/// # Safety
/// `hwnd` must be this connection's live window on this thread.
unsafe fn set_window_rect(hwnd: Hwnd, after: Hwnd, x: i32, y: i32, rect: &Rect, flags: u32) {
    // SAFETY: The caller contract covers the window. The size comes
    // from the owned rect.
    unsafe {
        SetWindowPos(
            hwnd,
            after,
            x,
            y,
            rect.right - rect.left,
            rect.bottom - rect.top,
            flags,
        );
    }
}

/// Outer window size for one logical client size under the
/// window's current style. `WM_GETMINMAXINFO` track sizes are
/// outer sizes, while stored bounds are logical client sizes.
///
/// # Safety
/// `hwnd` must be this connection's live window on this thread.
unsafe fn track_outer(state: &State, hwnd: Hwnd, logical: [i32; 2]) -> [i32; 2] {
    let dpi = state.dpi.get().max(1);
    let mut rect = Rect {
        left: 0,
        top: 0,
        right: pixel_dimension(logical[0], u64::from(dpi), 96),
        bottom: pixel_dimension(logical[1], u64::from(dpi), 96),
    };
    // SAFETY: The caller contract covers the window. The style
    // read names the frame the adjustment must account for.
    unsafe {
        let mut style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
        if style == 0 {
            style = state.style.get();
        }
        if AdjustWindowRectExForDpi(&mut rect, style, 0, 0, dpi) == 0 {
            AdjustWindowRectEx(&mut rect, style, 0, 0);
        }
    }
    [rect.right - rect.left, rect.bottom - rect.top]
}

#[cfg(any(feature = "input", test))]
fn point_from_lparam(l_param: isize) -> [f32; 2] {
    [(l_param as i16) as f32, ((l_param >> 16) as i16) as f32]
}

/// Convert one raw wheel delta into buffer pixels at the window DPI.
/// Windows reports wheel up as positive, so vertical is negated to
/// the shared positive-down convention. Horizontal stays positive
/// to the right.
#[cfg(feature = "input")]
fn wheel_from_raw(delta: i16, dpi: u32, vertical: bool) -> f32 {
    let signed = if vertical {
        -(delta as i32)
    } else {
        delta as i32
    };
    // 15 logical pixels per detent, scaled by the window DPI.
    (signed as f32 / 120.) * 15. * (dpi as f32 / 96.)
}

pub(super) struct Connection {
    #[allow(dead_code)]
    pub hinstance: Hinstance,
    pub hwnd: Hwnd,
    #[cfg(feature = "embed")]
    owned: bool,
    state: Box<State>,
    /// Cached presentation DIB for the soft route. Handles are
    /// null until the first present at a size. The mem DC keeps
    /// the DIB selected between frames, with the original object
    /// stored for restore at teardown.
    #[cfg(feature = "soft-present")]
    dib_dc: std::cell::Cell<*mut std::ffi::c_void>,
    #[cfg(feature = "soft-present")]
    dib_bmp: std::cell::Cell<*mut std::ffi::c_void>,
    #[cfg(feature = "soft-present")]
    dib_old: std::cell::Cell<*mut std::ffi::c_void>,
    #[cfg(feature = "soft-present")]
    dib_bits: std::cell::Cell<*mut std::ffi::c_void>,
    #[cfg(feature = "soft-present")]
    dib_width: std::cell::Cell<u32>,
    #[cfg(feature = "soft-present")]
    dib_height: std::cell::Cell<u32>,
}

impl Connection {
    pub fn with_window_options<T>(
        options: &WindowOptions<'_>,
        use_window: impl FnOnce(&Self) -> DrawResult<T>,
    ) -> DrawResult<T> {
        options.validate()?;
        let (title, [w, h]) = (options.title, options.size);
        // Declared first so it drops last, after the connection below
        // has destroyed its window.
        let _dpi_guard = DpiGuard::new();
        let instance = process_instance();
        if instance.is_null() || !ensure_class(instance) {
            return Err(Error::SurfaceCreation);
        }
        let mut wide: Vec<u16> = title.to_str().unwrap().encode_utf16().collect();
        wide.push(0);
        let state = Box::new(State::default());
        state.logical.set([i32::from(w), i32::from(h)]);
        state.pixels.set([i32::from(w), i32::from(h)]);
        // The derived Default leaves these at zero. The real DPI
        // from the window replaces 96 further below.
        state.dpi.set(96);
        state.dirty.set(true);
        state
            .style
            .set(style_for(options.decorations, options.resizable));
        state.decorations.set(options.decorations);
        state.pacing.set(options.pacing);
        state.resizable.set(options.resizable);
        let (min_size, max_size) = options_bounds(options);
        state.min_size.set(min_size);
        state.max_size.set(max_size);
        // SAFETY: All pointers are valid for the call. The state pointer
        // passed as create params is heap stable in its Box, and the
        // window proc only dereferences it after WM_NCCREATE stores it.
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                CLASS_NAME.as_ptr(),
                wide.as_ptr(),
                state.style.get(),
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                null_mut(),
                null_mut(),
                instance,
                std::ptr::from_ref(state.as_ref()).cast(),
            )
        };
        if hwnd.is_null() {
            return Err(Error::SurfaceCreation);
        }
        let this = Self {
            hinstance: instance,
            #[cfg(feature = "embed")]
            owned: true,
            #[cfg(feature = "soft-present")]
            dib_dc: std::cell::Cell::new(null_mut()),
            #[cfg(feature = "soft-present")]
            dib_bmp: std::cell::Cell::new(null_mut()),
            #[cfg(feature = "soft-present")]
            dib_old: std::cell::Cell::new(null_mut()),
            #[cfg(feature = "soft-present")]
            dib_bits: std::cell::Cell::new(null_mut()),
            #[cfg(feature = "soft-present")]
            dib_width: std::cell::Cell::new(0),
            #[cfg(feature = "soft-present")]
            dib_height: std::cell::Cell::new(0),
            hwnd,
            state,
        };
        // SAFETY: The window exists and its proc read the same pointer.
        // These are plain visibility calls on our own live window.
        // SAFETY: The window exists and its proc read the same pointer.
        unsafe {
            #[cfg(feature = "gestures")]
            gestures::enable(hwnd);
            this.state.dpi.set(GetDpiForWindow(hwnd).max(1));
            this.fit_client([i32::from(w), i32::from(h)]);
            if options.fullscreen {
                this.apply_fullscreen(true);
            }
            ShowWindow(
                hwnd,
                if options.maximized && !options.fullscreen {
                    SW_SHOWMAXIMIZED
                } else {
                    SW_SHOWNORMAL
                },
            );
            UpdateWindow(hwnd);
        }
        use_window(&this)
    }

    fn fit_client(&self, logical: [i32; 2]) {
        let dpi = self.state.dpi.get();
        let client = [
            pixel_dimension(logical[0], u64::from(dpi), 96),
            pixel_dimension(logical[1], u64::from(dpi), 96),
        ];
        let mut rect = Rect {
            left: 0,
            top: 0,
            right: client[0],
            bottom: client[1],
        };
        // SAFETY: rect is a valid client-size rect we fully own, and
        // self.hwnd is this connection's live window with no parent
        // or z-order change wanted.
        unsafe {
            let style = self.state.style.get();
            let ok = AdjustWindowRectExForDpi(&mut rect, style, 0, 0, dpi) != 0
                || AdjustWindowRectEx(&mut rect, style, 0, 0) != 0;
            if ok {
                set_window_rect(
                    self.hwnd,
                    null_mut(),
                    0,
                    0,
                    &rect,
                    SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                );
            }
        }
        self.sync_client();
        self.state.logical.set(logical);
    }

    fn sync_client(&self) {
        let mut rect = Rect::default();
        // SAFETY: rect is valid owned storage for GetClientRect.
        if unsafe { GetClientRect(self.hwnd, &mut rect) } != 0 {
            let pixels = [rect.right - rect.left, rect.bottom - rect.top];
            self.state.pixels.set(pixels);
            let dpi = self.state.dpi.get();
            self.state.logical.set([
                logical_dimension(pixels[0], dpi),
                logical_dimension(pixels[1], dpi),
            ]);
        }
    }

    connection_methods!(store_bounds);

    pub fn native_handle(&self) -> NativeHandle<'_> {
        NativeHandle::Win32 {
            hwnd: self.hwnd,
            _borrow: PhantomData,
        }
    }

    #[cfg(feature = "input")]
    pub fn set_cursor(&self, shape: CursorShape) {
        self.state.cursor.set(shape);
        self.state.apply_cursor();
    }

    /// Open the clipboard with this window as owner. Another
    /// application holding it open is the common transient
    /// failure, so a bounded retry absorbs that contention
    /// instead of failing the copy or paste that raced it.
    ///
    /// # Safety
    /// `hwnd` must be this connection's live window on this
    /// thread. A successful open must pair with one close.
    #[cfg(feature = "clipboard")]
    unsafe fn open_clipboard(hwnd: Hwnd) -> bool {
        for attempt in 0..10 {
            // SAFETY: The caller contract covers the window.
            if unsafe { OpenClipboard(hwnd) } != 0 {
                return true;
            }
            if attempt + 1 < 10 {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
        false
    }

    /// Publish `text` as `CF_UNICODETEXT`. The global block is
    /// allocated and filled before the clipboard opens, so
    /// every failure before `EmptyClipboard` leaves the
    /// previous contents in place. Ownership of the block
    /// transfers only when `SetClipboardData` succeeds; every
    /// other path frees it exactly once.
    #[cfg(feature = "clipboard")]
    pub fn set_clipboard_text(&self, text: &str) -> DrawResult {
        let units = super::clipboard::encode_utf16(text)?;
        self.write_clipboard(13, &units)
    }

    #[cfg(feature = "clipboard-image")]
    pub fn set_clipboard_image(&self, image: &crate::Image) -> DrawResult {
        let mut bytes = super::clipboard::bitmap::encode(image)?;
        // CF_DIBV5 starts at the DIB header, with explicit channel masks.
        bytes[30..34].copy_from_slice(&3u32.to_le_bytes());
        self.write_clipboard(17, &bytes[14..])
    }

    #[cfg(feature = "clipboard")]
    fn write_clipboard<T: Copy>(&self, format: u32, units: &[T]) -> DrawResult {
        const GMEM_MOVEABLE: u32 = 2;
        if self.hwnd.is_null() {
            return Err(Error::Clipboard);
        }
        // SAFETY: Every call takes documented values on the
        // window thread. The block is locked only while filled
        // and unlocked before it can transfer, as the clipboard
        // requires. GlobalUnlock also returns zero when the
        // lock count reaches zero, so its result decides
        // nothing here.
        unsafe {
            let data = GlobalAlloc(GMEM_MOVEABLE, std::mem::size_of_val(units));
            if data.is_null() {
                return Err(Error::Clipboard);
            }
            let locked = GlobalLock(data);
            if locked.is_null() {
                GlobalFree(data);
                return Err(Error::Clipboard);
            }
            std::ptr::copy_nonoverlapping(units.as_ptr(), locked.cast::<T>(), units.len());
            GlobalUnlock(data);
            if !Self::open_clipboard(self.hwnd) {
                GlobalFree(data);
                return Err(Error::Clipboard);
            }
            if EmptyClipboard() == 0 {
                GlobalFree(data);
                CloseClipboard();
                return Err(Error::Clipboard);
            }
            if SetClipboardData(format, data).is_null() {
                GlobalFree(data);
                CloseClipboard();
                return Err(Error::Clipboard);
            }
            // The system owns the block from here. Freeing it
            // would corrupt the clipboard, and a close failure
            // cannot unpublish what already transferred.
            CloseClipboard();
        }
        Ok(())
    }

    /// Read `CF_UNICODETEXT` into `out`. Windows synthesizes
    /// that format from `CF_TEXT`, so one format check covers
    /// both. No text format is `Ok(false)`; a format that
    /// vanishes, text over the cap, a block with no terminator
    /// inside the bounded scan or a lone surrogate is
    /// `Error::Clipboard` with `out` unchanged. `GlobalSize`
    /// is the block's capacity, which may exceed the text, so
    /// it bounds the scan and never rejects by itself. The
    /// block stays system-owned throughout: it is locked,
    /// copied out and unlocked, never freed.
    #[cfg(feature = "clipboard")]
    pub fn clipboard_text(&self, out: &mut String) -> DrawResult<bool> {
        self.read_clipboard(13, |bytes| {
            let (units, _) = bytes.as_chunks::<2>();
            let words = units.as_ptr().cast::<u16>();
            // SAFETY: GlobalLock returns an aligned block, and trailing
            // odd padding is excluded by as_chunks.
            let units = unsafe { std::slice::from_raw_parts(words, units.len()) };
            super::clipboard::decode_utf16_block_into(out, units)
        })
        .map(|v| v.is_some())
    }

    #[cfg(feature = "clipboard-image")]
    pub fn clipboard_image(&self) -> DrawResult<Option<crate::Image>> {
        self.read_clipboard(17, super::clipboard::bitmap::from_dib)
    }

    #[cfg(feature = "clipboard")]
    fn read_clipboard<T>(
        &self,
        format: u32,
        decode: impl FnOnce(&[u8]) -> DrawResult<T>,
    ) -> DrawResult<Option<T>> {
        if self.hwnd.is_null() {
            return Err(Error::Clipboard);
        }
        // SAFETY: Every call takes documented values on the
        // window thread, the lock is released before the
        // clipboard closes on every path, and the slice never
        // outlives the lock.
        unsafe {
            if !Self::open_clipboard(self.hwnd) {
                return Err(Error::Clipboard);
            }
            if IsClipboardFormatAvailable(format) == 0 {
                CloseClipboard();
                return Ok(None);
            }
            let data = GetClipboardData(format);
            if data.is_null() {
                CloseClipboard();
                return Err(Error::Clipboard);
            }
            let size = GlobalSize(data);
            let locked = GlobalLock(data);
            if locked.is_null() {
                CloseClipboard();
                return Err(Error::Clipboard);
            }
            let limit = if format == 13 {
                2 * (super::clipboard::MAX_PAYLOAD + 1)
            } else {
                super::clipboard::MAX_PAYLOAD + 1
            };
            let result = decode(std::slice::from_raw_parts(
                locked.cast::<u8>(),
                size.min(limit),
            ));
            GlobalUnlock(data);
            CloseClipboard();
            result.map(Some)
        }
    }

    fn apply_style(&self) {
        if self.state.fullscreen.get() {
            return;
        }
        let style = style_for(self.state.decorations.get(), self.state.resizable.get());
        self.state.style.set(style);
        // Save the client size before the frame change. Without
        // SWP_NOSIZE the zero size below would shrink the window
        // to its minimum tracking size and the synchronous size
        // message would overwrite the logical size being kept.
        let logical = self.state.logical.get();
        // SAFETY: This connection owns the window on this thread.
        unsafe {
            SetWindowLongPtrW(self.hwnd, GWL_STYLE, style as isize);
            set_window_rect(
                self.hwnd,
                null_mut(),
                0,
                0,
                &Rect::default(),
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
        }
        self.fit_client(logical);
    }

    /// Swap between the stored normal placement and a frameless
    /// window covering the whole monitor. The client size after
    /// the swap comes from the size message the move generates.
    fn apply_fullscreen(&self, enabled: bool) {
        let s = &self.state;
        if s.fullscreen.get() == enabled {
            return;
        }
        // SAFETY: This connection owns the window on this thread.
        unsafe {
            if enabled {
                let mut rect = Rect::default();
                // Save the restore rectangle and the show state.
                // A maximized window reports the monitor rectangle
                // from GetWindowRect, which cannot restore its
                // maximized state on the way out, so it comes from
                // placement.normal_rect. A snapped normal window
                // reports its pre-snap rectangle there instead, so
                // other states save the visible rectangle. Note
                // the two coordinate systems. Placement rectangles
                // are work-area relative. GetWindowRect and
                // SetWindowPos use screen coordinates. The exit
                // path keeps each pair in its own system.
                let mut placement: WindowPlacement = std::mem::zeroed();
                placement.length = size_of::<WindowPlacement>() as u32;
                let placed = GetWindowPlacement(self.hwnd, &mut placement) != 0;
                if placed
                    && (placement.show_cmd == SW_SHOWMINIMIZED
                        || placement.show_cmd == SW_SHOWMAXIMIZED as u32)
                {
                    let normal = placement.normal_rect;
                    s.saved_bounds
                        .set([normal.left, normal.top, normal.right, normal.bottom]);
                    s.saved_show_cmd.set(placement.show_cmd);
                } else {
                    GetWindowRect(self.hwnd, &mut rect);
                    s.saved_bounds
                        .set([rect.left, rect.top, rect.right, rect.bottom]);
                    s.saved_show_cmd.set(SW_SHOWNORMAL as u32);
                }
                s.saved_logical.set(s.logical.get());
                let monitor = MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTOPRIMARY);
                let mut info: MonitorInfo = std::mem::zeroed();
                info.cb_size = size_of::<MonitorInfo>() as u32;
                if !monitor.is_null() && GetMonitorInfoW(monitor, &mut info) != 0 {
                    let area = info.rc_monitor;
                    SetWindowLongPtrW(self.hwnd, GWL_STYLE, (WS_POPUP | WS_VISIBLE) as isize);
                    set_window_rect(
                        self.hwnd,
                        (-1isize) as Hwnd,
                        area.left,
                        area.top,
                        &area,
                        SWP_FRAMECHANGED | SWP_SHOWWINDOW,
                    );
                }
            } else {
                // Choices made while fullscreen apply now. The
                // cached normal style would be the stale one.
                let style = style_for(s.decorations.get(), s.resizable.get());
                s.style.set(style);
                SetWindowLongPtrW(self.hwnd, GWL_STYLE, style as isize);
                let bounds = s.saved_bounds.get();
                let mut placement: WindowPlacement = std::mem::zeroed();
                placement.length = size_of::<WindowPlacement>() as u32;
                placement.show_cmd = s.saved_show_cmd.get();
                placement.normal_rect = Rect {
                    left: bounds[0],
                    top: bounds[1],
                    right: bounds[2],
                    bottom: bounds[3],
                };
                // Placement rectangles are work-area relative and
                // only round-trip through SetWindowPlacement.
                // Normal windows saved screen coordinates, so they
                // restore through SetWindowPos directly and never
                // enter placement at all. Passing screen bounds
                // as a placement would drift by the taskbar size
                // on every round trip.
                let from_placement = s.saved_show_cmd.get() == SW_SHOWMINIMIZED
                    || s.saved_show_cmd.get() == SW_SHOWMAXIMIZED as u32;
                // No SWP_NOZORDER on either call. That flag would
                // make Windows ignore the HWND_NOTOPMOST
                // insert-after and keep the fullscreen topmost
                // state alive.
                if from_placement && SetWindowPlacement(self.hwnd, &placement) != 0 {
                    set_window_rect(
                        self.hwnd,
                        (-2isize) as Hwnd,
                        0,
                        0,
                        &Rect::default(),
                        SWP_NOMOVE | SWP_NOSIZE | SWP_FRAMECHANGED | SWP_SHOWWINDOW,
                    );
                } else {
                    // Screen-coordinate restore. Placement bounds
                    // shift by the work area origin first. This
                    // is also the fallback when placement was
                    // rejected, so the window never stays at the
                    // fullscreen rectangle with the normal style
                    // already restored.
                    let (ox, oy) = if from_placement {
                        let monitor = MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTOPRIMARY);
                        let mut info: MonitorInfo = std::mem::zeroed();
                        info.cb_size = size_of::<MonitorInfo>() as u32;
                        if !monitor.is_null() && GetMonitorInfoW(monitor, &mut info) != 0 {
                            (info.rc_work.left, info.rc_work.top)
                        } else {
                            (0, 0)
                        }
                    } else {
                        (0, 0)
                    };
                    SetWindowPos(
                        self.hwnd,
                        (-2isize) as Hwnd,
                        bounds[0] + ox,
                        bounds[1] + oy,
                        bounds[2] - bounds[0],
                        bounds[3] - bounds[1],
                        SWP_FRAMECHANGED | SWP_SHOWWINDOW,
                    );
                }
            }
        }
        s.fullscreen.set(enabled);
        if enabled {
            self.sync_client();
        } else if s.saved_show_cmd.get() == SW_SHOWMAXIMIZED as u32 {
            // The placement restore already maximized the
            // window under the current frame. Resizing it here
            // would undo that state.
            self.sync_client();
        } else {
            // Restore the client size from before fullscreen
            // under the frame that is in effect now.
            let logical = s.saved_logical.get();
            if logical[0] > 0 && logical[1] > 0 {
                self.fit_client(logical);
            } else {
                self.sync_client();
            }
        }
        s.dirty.set(true);
    }

    pub fn decorations(&self) -> Option<Decorations> {
        if self.state.fullscreen.get() {
            return Some(Decorations::ClientSide);
        }
        // SAFETY: This connection owns the window on this thread.
        let style = unsafe { GetWindowLongPtrW(self.hwnd, GWL_STYLE) as u32 };
        Some(if style & WS_CAPTION != 0 {
            Decorations::ServerSide
        } else {
            Decorations::ClientSide
        })
    }

    pub fn set_decorations(&self, decorations: Decorations) -> DrawResult {
        self.state.decorations.set(decorations);
        self.apply_style();
        Ok(())
    }

    pub fn set_title(&self, title: &CStr) -> DrawResult {
        check_title(title)?;
        let mut wide: Vec<u16> = title.to_str().unwrap().encode_utf16().collect();
        wide.push(0);
        // SAFETY: The window is ours and the text is terminated.
        if unsafe { SetWindowTextW(self.hwnd, wide.as_ptr()) } == 0 {
            return Err(Error::InvalidWindow);
        }
        Ok(())
    }

    fn store_bounds(&self, minimum: [i32; 2], maximum: [i32; 2]) -> DrawResult {
        check_bound_pair(minimum, maximum)?;
        if minimum != self.state.min_size.get() || maximum != self.state.max_size.get() {
            self.state.min_size.set(minimum);
            self.state.max_size.set(maximum);
            // Match the Wayland contract. A changed pair
            // schedules a redraw so it reaches a presented
            // frame. An unchanged pair schedules nothing.
            self.state.dirty.set(true);
        }
        Ok(())
    }

    pub fn set_resizable(&self, resizable: bool) -> DrawResult {
        self.state.resizable.set(resizable);
        if resizable {
            self.store_bounds([0, 0], [0, 0])?;
        } else {
            let size = self.state.logical.get();
            if size[0] <= 0 || size[1] <= 0 {
                return Err(Error::InvalidWindow);
            }
            self.store_bounds(size, size)?;
        }
        self.apply_style();
        Ok(())
    }

    pub fn set_maximized(&self, maximized: bool) -> DrawResult {
        if self.state.fullscreen.get() {
            self.apply_fullscreen(false);
        }
        // SAFETY: This connection owns the window on this thread.
        unsafe {
            ShowWindow(
                self.hwnd,
                if maximized {
                    SW_SHOWMAXIMIZED
                } else {
                    SW_RESTORE
                },
            );
        }
        Ok(())
    }

    pub fn set_fullscreen(&self, fullscreen: bool) -> DrawResult {
        self.apply_fullscreen(fullscreen);
        Ok(())
    }

    pub fn minimize(&self) -> DrawResult {
        // SAFETY: This connection owns the window on this thread.
        unsafe {
            ShowWindow(self.hwnd, SW_MINIMIZE);
        }
        Ok(())
    }

    pub fn window_state(&self) -> WindowState {
        // SAFETY: This connection owns the window on this thread.
        let maximized = unsafe { IsZoomed(self.hwnd) } != 0;
        WindowState::default()
            .with_bit(WindowState::MAXIMIZED, maximized)
            .with_bit(WindowState::FULLSCREEN, self.state.fullscreen.get())
            .with_bit(WindowState::RESIZING, self.state.resizing.get())
            .with_bit(WindowState::ACTIVATED, self.state.activated.get())
    }

    pub fn capabilities(&self) -> Option<WindowCapabilities> {
        let style = if self.state.fullscreen.get() {
            self.state.style.get()
        } else {
            // SAFETY: This connection owns the window on this thread.
            unsafe { GetWindowLongPtrW(self.hwnd, GWL_STYLE) as u32 }
        };
        let mut bits = WindowCapabilities::WINDOW_MENU.0 | WindowCapabilities::FULLSCREEN.0;
        if style & WS_MAXIMIZEBOX != 0 {
            bits |= WindowCapabilities::MAXIMIZE.0;
        }
        if style & WS_MINIMIZEBOX != 0 {
            bits |= WindowCapabilities::MINIMIZE.0;
        }
        Some(WindowCapabilities(bits))
    }

    pub fn configure_bounds(&self) -> [i32; 2] {
        // SAFETY: This connection owns the window on this thread.
        unsafe {
            let monitor = MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTOPRIMARY);
            let mut info: MonitorInfo = std::mem::zeroed();
            info.cb_size = size_of::<MonitorInfo>() as u32;
            if monitor.is_null() || GetMonitorInfoW(monitor, &mut info) == 0 {
                return [0, 0];
            }
            let dpi = self.state.dpi.get();
            [
                logical_dimension(info.rc_work.right - info.rc_work.left, dpi),
                logical_dimension(info.rc_work.bottom - info.rc_work.top, dpi),
            ]
        }
    }

    #[cfg(feature = "input")]
    pub fn start_drag(&self) -> DrawResult {
        // SAFETY: This connection owns the window and the call
        // runs on its thread between waits. Releasing capture
        // hands the press to the system menu-free move loop.
        unsafe {
            ReleaseCapture();
            SendMessageW(self.hwnd, WM_NCLBUTTONDOWN, HTCAPTION, 0);
        }
        Ok(())
    }

    #[cfg(feature = "input")]
    pub fn start_resize(&self, edge: ResizeEdge) -> DrawResult {
        // SAFETY: As in start_drag, with the closed edge enum
        // mapped to its hit test value.
        unsafe {
            ReleaseCapture();
            SendMessageW(self.hwnd, WM_NCLBUTTONDOWN, ht_for(edge), 0);
        }
        Ok(())
    }

    #[cfg(feature = "input")]
    pub fn show_window_menu(&self, position: [f32; 2]) -> DrawResult {
        if !position[0].is_finite() || !position[1].is_finite() {
            return Err(Error::InvalidWindow);
        }
        // Buffer pixels are physical client pixels on Windows.
        let mut point = Point {
            x: position[0] as i32,
            y: position[1] as i32,
        };
        // SAFETY: This connection owns the window on this thread.
        // The menu belongs to it and dies with the call.
        unsafe {
            if ClientToScreen(self.hwnd, &mut point) == 0 {
                return Err(Error::InvalidWindow);
            }
            let menu = GetSystemMenu(self.hwnd, 0);
            if menu.is_null() {
                return Ok(());
            }
            let command =
                TrackPopupMenuEx(menu, TPM_RETURNCMD, point.x, point.y, self.hwnd, null());
            if command != 0 {
                SendMessageW(self.hwnd, WM_SYSCOMMAND, command as usize, 0);
            }
        }
        Ok(())
    }

    pub fn buffer_scale(&self) -> f32 {
        self.state.dpi.get() as f32 / 96.
    }

    #[cfg(test)]
    pub(super) fn resize_for_test(&self, size: [i32; 2]) {
        if size[0] <= 0 || size[1] <= 0 {
            // Zero is the synthetic case the checks use to drive the
            // InvalidWindow path. Positive requests below must land
            // on the real client size.
            self.state.logical.set(size);
            self.state.pixels.set(size);
            return;
        }
        let wanted = [
            pixel_dimension(size[0], u64::from(self.state.dpi.get()), 96),
            pixel_dimension(size[1], u64::from(self.state.dpi.get()), 96),
        ];
        if self.state.pixels.get() == wanted {
            self.fit_client(size);
            let _ = self.drain_messages(None);
            self.sync_client();
            self.state.logical.set(size);
            return;
        }
        // The client rect updates before the window system's surface
        // catches up. Wait for the size message the resize generates,
        // then for the queue to go quiet, which gives the underlying
        // window time to take the new size before the caller draws.
        let serial = self.state.size_serial.get();
        self.fit_client(size);
        let started = tick_ms();
        let mut quiet = 0u32;
        loop {
            self.sync_client();
            if self.state.size_serial.get() != serial
                && self.state.pixels.get() == wanted
                && quiet >= 4
            {
                break;
            }
            if tick_ms().saturating_sub(started) >= 250 {
                break;
            }
            let waited = wait_for_message(5);
            if waited == WAIT_FAILED {
                break;
            }
            if waited == WAIT_TIMEOUT {
                quiet += 1;
            } else {
                quiet = 0;
                let _ = self.drain_messages(None);
            }
        }
        assert_eq!(
            self.state.pixels.get(),
            wanted,
            "real client size after resize_for_test"
        );
        assert_ne!(
            self.state.size_serial.get(),
            serial,
            "size message arrived after resize_for_test"
        );
        self.state.logical.set(size);
    }

    // A minimized or zero-sized window never reports a redraw.
    // The dirty flag survives, so restoring the size redraws at once.
    // Compositor pacing completes a request only in pace (the
    // DwmFlush block in wait) or at the nominal deadline in the
    // timed consultations, so presents track the refresh rate. A
    // frame presented since the request completes it at once only
    // under unlocked pacing, where presentation backpressure in
    // that present already paced the loop.
    pending_method!(|s: &State| {
        let size = s.pixels.get();
        if s.frame.get() == FramePhase::Presented
            && s.pacing.get() == Pacing::Unlocked
            && size[0] > 0
            && size[1] > 0
        {
            s.frame.set(FramePhase::Idle);
            false
        } else {
            size[0] <= 0
                || size[1] <= 0
                || s.frame.get() != FramePhase::Idle
                || !(s.space.get() || s.dirty.get())
        }
    });

    pub(super) fn note_presented(&self) {
        // Only a pending request can complete at presentation pace.
        // A present with no request outstanding leaves the phase
        // idle, so the next consultation still blocks instead of
        // reporting a redraw nobody asked for.
        if self.state.frame.get() == FramePhase::Pending {
            self.state.frame.set(FramePhase::Presented);
        }
    }

    pub(super) fn pacing(&self) -> Pacing {
        self.state.pacing.get()
    }

    /// Dispatch queued messages without blocking, at most `limit`
    /// of them when bounded. The timed wait bounds each consultation
    /// this way, so a flood of messages cannot extend it past its
    /// deadline; the rest of the queue dispatches on the next turn
    /// or the next call.
    fn drain_messages(&self, limit: Option<usize>) -> DrawResult {
        // SAFETY: Messages dispatch on the thread that created the
        // window, which is the only thread that pumps here.
        unsafe {
            let mut left = limit;
            loop {
                if left == Some(0) {
                    break;
                }
                let mut msg: Msg = std::mem::zeroed();
                if PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE | PM_NOYIELD) == 0 {
                    break;
                }
                if msg.message == WM_QUIT {
                    self.state.close.set(true);
                    break;
                }
                left = left.map(|n| n - 1);
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        Ok(())
    }

    /// One native wait of at most `timeout_ms` for a message or,
    /// when `include_wake` and the window is drawable, the wake
    /// event. Returns after the wait; the caller drains messages
    /// and recomputes its remainder, so timeout, message and wake
    /// all take the same path. The wake event is excluded while a
    /// frame is pending or the window is minimized, so a signaled
    /// request stays pending instead of busy-looping the wait or
    /// piercing frame pacing. `INFINITE` is only for the unbounded
    /// `wait`; timed callers pass a capped finite value, never the
    /// sentinel. The process timer resolution is left alone, so a
    /// finite timeout can land late by the system granularity.
    fn msg_wait(&self, timeout_ms: u32, include_wake: bool) -> DrawResult {
        #[cfg(feature = "wake")]
        let signal = include_wake
            .then(|| self.state.wake.signal())
            .flatten()
            .filter(|_| self.size().iter().all(|&d| d > 0))
            .map(|s| s.0.as_raw_handle());
        #[cfg(not(feature = "wake"))]
        let signal: Option<*mut std::ffi::c_void> = {
            let _ = include_wake;
            None
        };
        // SAFETY: The window owns the event throughout the wait.
        let handles = signal.as_slice();
        let waited = unsafe {
            MsgWaitForMultipleObjectsEx(
                handles.len() as u32,
                handles.as_ptr(),
                timeout_ms,
                QS_ALLINPUT,
                MWMO_INPUTAVAILABLE,
            )
        };
        match waited {
            WAIT_FAILED => Err(Error::Disconnected),
            // Timeout and the message result (WAIT_OBJECT_0 plus
            // the handle count) need no marking here: the caller
            // drains the queue and checks its deadline either way.
            WAIT_TIMEOUT => Ok(()),
            _ => {
                if signal.is_some() && waited == WAIT_OBJECT_0 {
                    self.state.dirty.set(true);
                }
                Ok(())
            }
        }
    }

    // Nominal frame completion, then wake delivery. Both callers
    // run this after draining messages, in this order.
    fn complete_frame_and_wake(&self) -> DrawResult {
        if self.state.frame.get() != FramePhase::Idle
            && frame_request_due(
                self.state.pacing.get() == Pacing::Unlocked,
                tick_ms(),
                self.state.frame_deadline.get(),
            )
        {
            self.state.frame.set(FramePhase::Idle);
            self.state.dirty.set(true);
        }
        #[cfg(feature = "wake")]
        if self.state.frame.get() == FramePhase::Idle
            && self.size().iter().all(|&d| d > 0)
            && self.state.wake.poll()?
        {
            self.state.dirty.set(true);
        }
        Ok(())
    }

    /// The non-blocking consultation of the timed wait: one bounded
    /// message drain, nominal frame completion and wake delivery,
    /// in the same order `poll` uses, so close dispatched here
    /// precedes any redraw the same consultation makes eligible.
    fn consult(&self) -> DrawResult {
        self.drain_messages(Some(256))?;
        self.complete_frame_and_wake()
    }

    fn pace(&self) -> DrawResult {
        // Unlocked pacing completes the request at once instead of
        // blocking in the compositor flush: the present that follows
        // the request already applied presentation backpressure on
        // the GPU route, and the soft route asked for render pace.
        if self.state.pacing.get() == Pacing::Unlocked {
            self.state.frame.set(FramePhase::Idle);
            self.state.dirty.set(true);
            return Ok(());
        }
        // DwmFlush blocks until the compositor presents the next frame.
        // It is the Windows counterpart of a Wayland frame callback.
        // SAFETY: No arguments, documented to block until flush.
        if unsafe { DwmFlush() } == 0 {
            self.state.frame.set(FramePhase::Idle);
            self.state.dirty.set(true);
            return Ok(());
        }
        // Fallback where DWM is unavailable. Wait one nominal frame in
        // the kernel instead of spinning. Messages arriving during the
        // wait stay queued and pump on the next wait loop turn.
        let start = tick_ms();
        loop {
            let elapsed = tick_ms().saturating_sub(start);
            if elapsed >= NOMINAL_FRAME_MS {
                break;
            }
            let waited = wait_for_message((NOMINAL_FRAME_MS - elapsed) as u32);
            if waited == WAIT_FAILED {
                return Err(Error::Disconnected);
            }
            if waited == WAIT_OBJECT_0 {
                // A message arrived. Pump it, then keep waiting out the
                // remainder so pacing still holds without busy waiting.
                self.drain_messages(None)?;
                if self.state.close.get() {
                    break;
                }
            }
        }
        self.state.frame.set(FramePhase::Idle);
        self.state.dirty.set(true);
        Ok(())
    }

    pub fn wait(&self) -> DrawResult<Event> {
        loop {
            // Drain queued messages before consulting pending, so
            // a presented frame completing its request at
            // presentation pace cannot starve input behind a fast
            // loop. The blocking wait below still parks the loop
            // when nothing is pending.
            self.drain_messages(None)?;
            match self.pending() {
                Event::Idle => {
                    if self.state.frame.get() != FramePhase::Idle {
                        self.pace()?;
                        // Messages queued during the flush block must
                        // dispatch before the redraw they may cancel,
                        // or an animated loop would starve input forever.
                        self.drain_messages(None)?;
                    } else {
                        self.msg_wait(INFINITE, true)?;
                        self.drain_messages(None)?;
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
            // One bounded non-blocking consultation first, so
            // messages already queued, close included, precede both
            // the deadline and any redraw state from before the
            // call. After a timed wait this is also the single
            // non-blocking consultation an expired deadline gets:
            // the loop returns Idle below without consulting again.
            self.consult()?;
            match self.pending() {
                Event::Idle => {}
                event => {
                    #[cfg(feature = "wake")]
                    self.state.wake.acknowledge()?;
                    return Ok(event);
                }
            }
            // Recompute the remainder from the same absolute
            // deadline after every message batch, wake or capped
            // native wait. Nothing here extends it.
            let Some(left) = remaining(deadline, Instant::now()) else {
                return Ok(Event::Idle);
            };
            if self.state.frame.get() != FramePhase::Idle {
                // The compositor flush has no timeout, so it is
                // never the timed wait. Bound the native wait by
                // the earlier of the caller's deadline and the
                // nominal frame deadline instead: expiry before the
                // frame returns Idle with the frame still pending,
                // and the frame completes at its nominal deadline
                // like poll, delivering the redraw before a later
                // caller deadline. Exact compositor pacing stays
                // with wait().
                let now_ms = tick_ms();
                match frame_pacing(now_ms, self.state.frame_deadline.get(), left) {
                    // The consultation above already completed a due
                    // frame, so this only fires if the tick crossed
                    // the deadline since. Loop to consult and
                    // deliver, with messages dispatched first.
                    FramePacing::Complete => continue,
                    FramePacing::Wait(ms) => self.msg_wait(ms, false)?,
                }
            } else {
                self.msg_wait(wait_timeout_ms(left), true)?;
            }
        }
    }

    pub fn poll(&self) -> DrawResult<Event> {
        self.drain_messages(None)?;
        // Poll never blocks on the compositor. A frame request whose
        // nominal period has passed completes here, so a poll-only
        // loop still receives redraws at frame cadence.
        self.complete_frame_and_wake()?;
        Ok(self.pending())
    }

    /// Direct presentation has no Win32 route. The DIB section
    /// blit owns its bytes for one call, so rendering into it
    /// would need the section kept as a borrowed surface across
    /// the blit. Callers fall back to the copied presents.
    #[cfg(feature = "soft-present")]
    pub(crate) fn cpu_begin(
        &self,
        _width: u32,
        _height: u32,
    ) -> DrawResult<Option<super::CpuBufferToken>> {
        Ok(None)
    }

    #[cfg(feature = "soft-present")]
    pub(crate) fn cpu_begin_with_format(
        &self,
        _width: u32,
        _height: u32,
        _format: crate::PixelFormat,
    ) -> DrawResult<Option<super::CpuBufferToken>> {
        Ok(None)
    }

    #[cfg(feature = "soft-present")]
    pub(crate) fn cpu_commit<'a, D: super::DamageArg<'a>>(
        &self,
        _token: &super::CpuBufferToken,
        _damage: D,
    ) -> DrawResult {
        Ok(())
    }

    #[cfg(feature = "soft-present")]
    pub(crate) fn cpu_abandon(&self) {}

    /// Present one validated frame through a top-down DIB
    /// section blitted to the window. The section is cached
    /// between frames at one size. Rows copy converted into
    /// the DIB byte order, and the input format selects how
    /// the copy reads them. With damage named and a cached
    /// section that already holds the previous frame, only the
    /// damaged rectangles copy and blit; a recreated section
    /// has no previous frame, so that present covers the whole
    /// frame whatever damage the caller named.
    #[cfg(feature = "soft-present")]
    pub(super) fn present_frame<'a, D: super::DamageArg<'a>>(
        &self,
        pixels: &[u8],
        width: u32,
        height: u32,
        format: crate::PixelFormat,
        damage: D,
    ) -> DrawResult {
        // SAFETY: The window thread owns the HWND. The cached
        // DIB section is recreated only on a size change, holds
        // exactly width*height*4 bytes for the validated caller
        // length, and is released at connection teardown. The
        // blit reads only the section the call selected. Pixel
        // conversion matches the Wayland route byte for byte:
        // premultiplied channels in BGRA byte order. The window
        // itself is opaque, so translucent pixels blend against
        // black here instead of against the desktop as they do
        // under a Wayland compositor.
        unsafe {
            // Same stale-frame skip as the Wayland route: a
            // resize or fullscreen toggle since the caller
            // rendered changes the pixel size, and presenting
            // the old extent would blit a partial frame. The
            // queued redraw presents again at the new size.
            let [pixel_w, pixel_h] = self.state.pixels.get();
            if pixel_w != width as i32 || pixel_h != height as i32 {
                return Ok(());
            }
            let stale_dib = self.dib_width.get() != width || self.dib_height.get() != height;
            if stale_dib {
                self.destroy_dib_unchecked();
                let dc = GetDC(self.hwnd);
                if dc.is_null() {
                    return Err(Error::SurfaceCreation);
                }
                let mem_dc = CreateCompatibleDC(dc);
                if mem_dc.is_null() {
                    ReleaseDC(self.hwnd, dc);
                    return Err(Error::SurfaceCreation);
                }
                let info = BitmapInfo {
                    size: 40,
                    width: width as i32,
                    height: -(height as i32),
                    planes: 1,
                    bit_count: 32,
                    compression: 0,
                    size_image: pixels.len() as u32,
                    x_pels_per_meter: 0,
                    y_pels_per_meter: 0,
                    colors_used: 0,
                    colors_important: 0,
                    colors: [0],
                };
                let mut bits: *mut std::ffi::c_void = null_mut();
                // DIB_RGB_COLORS.
                let bmp = CreateDIBSection(mem_dc, &info, 0, &mut bits, null_mut(), 0);
                if bmp.is_null() || bits.is_null() {
                    DeleteDC(mem_dc);
                    ReleaseDC(self.hwnd, dc);
                    return Err(Error::SurfaceCreation);
                }
                let old = SelectObject(mem_dc, bmp);
                if old.is_null() {
                    DeleteObject(bmp);
                    DeleteDC(mem_dc);
                    ReleaseDC(self.hwnd, dc);
                    return Err(Error::SurfaceCreation);
                }
                self.dib_dc.set(mem_dc);
                self.dib_bmp.set(bmp);
                self.dib_old.set(old);
                self.dib_bits.set(bits);
                self.dib_width.set(width);
                self.dib_height.set(height);
                ReleaseDC(self.hwnd, dc);
            }
            // A batched BitBlt from the previous frame may not
            // have executed yet. Flush before touching the bits
            // so the earlier presentation cannot land over this
            // frame's pixels.
            GdiFlush();
            let map =
                core::slice::from_raw_parts_mut(self.dib_bits.get().cast::<u8>(), pixels.len());
            if D::DAMAGED
                && !stale_dib
                && !self.state.repaint.get()
                && let Some(rects) = damage.rects()
            {
                // The cached section holds the previous frame,
                // so copying and blitting only the rectangles
                // leaves the rest of the window showing that
                // frame, which the caller's promise says is
                // identical there. Rectangles that clamp to
                // nothing copy and blit nothing, so an unchanged
                // frame never touches the window.
                let mut any = false;
                for rect in rects {
                    if let Some(rect) = rect.clamped(width, height) {
                        any = true;
                        super::copy_present_region(map, pixels, width, rect, format, true);
                    }
                }
                if !any {
                    return Ok(());
                }
                let dc = GetDC(self.hwnd);
                if dc.is_null() {
                    // The section now holds regions the screen
                    // does not. Forget its size so the next
                    // present recreates it and covers the whole
                    // frame instead of trusting the agreement.
                    self.dib_width.set(0);
                    return Err(Error::SurfaceCreation);
                }
                let mut ok = 1;
                for rect in rects {
                    if let Some(rect) = rect.clamped(width, height) {
                        // SRCCOPY, same origin in section and window.
                        ok &= BitBlt(
                            dc,
                            rect.x as i32,
                            rect.y as i32,
                            rect.width as i32,
                            rect.height as i32,
                            self.dib_dc.get(),
                            rect.x as i32,
                            rect.y as i32,
                            0x00CC_0020,
                        );
                    }
                }
                GdiFlush();
                ReleaseDC(self.hwnd, dc);
                if ok == 0 {
                    self.dib_width.set(0);
                    return Err(Error::SurfaceCreation);
                }
                return Ok(());
            }
            super::copy_present_pixels(map, pixels, format, true);
            let dc = GetDC(self.hwnd);
            if dc.is_null() {
                return Err(Error::SurfaceCreation);
            }
            // SRCCOPY.
            let ok = BitBlt(
                dc,
                0,
                0,
                width as i32,
                height as i32,
                self.dib_dc.get(),
                0,
                0,
                0x00CC_0020,
            );
            // Complete the blit before returning so the frame
            // is on screen when the caller proceeds.
            GdiFlush();
            ReleaseDC(self.hwnd, dc);
            if ok == 0 {
                return Err(Error::SurfaceCreation);
            }
            self.state.repaint.set(false);
            // No presented note here: a GDI blit has no compositor
            // backpressure behind it (BitBlt plus GdiFlush complete
            // without waiting for a refresh), so completing a frame
            // request on this present would spin a CPU animation
            // loop at render speed. Pacing stays with the nominal
            // deadline and DwmFlush like before. Only the Vulkan
            // route, whose acquire blocks when no swapchain image
            // is free, records a presented frame on Win32.
            Ok(())
        }
    }

    /// Release the cached presentation DIB, restoring the memory
    /// DC's original object first.
    ///
    /// # Safety
    /// Called only on the window thread while this connection
    /// owns the handles.
    #[cfg(feature = "soft-present")]
    unsafe fn destroy_dib_unchecked(&self) {
        unsafe {
            if self.dib_bmp.get().is_null() {
                return;
            }
            if !self.dib_old.get().is_null() {
                SelectObject(self.dib_dc.get(), self.dib_old.get());
            }
            DeleteObject(self.dib_bmp.get());
            DeleteDC(self.dib_dc.get());
            self.dib_dc.set(null_mut());
            self.dib_bmp.set(null_mut());
            self.dib_old.set(null_mut());
            self.dib_bits.set(null_mut());
            self.dib_width.set(0);
            self.dib_height.set(0);
        }
    }

    pub fn request_frame(&self) -> DrawResult {
        if self.state.frame.get() == FramePhase::Idle {
            self.state.frame.set(FramePhase::Pending);
            let now = tick_ms();
            self.state
                .frame_deadline
                .set(now.saturating_add(NOMINAL_FRAME_MS));
        }
        Ok(())
    }
}

#[cfg(feature = "embed")]
impl Connection {
    /// A non-owning shell over a host window. Only the size and
    /// damage cells are live state. Nothing here pumps messages,
    /// changes DPI awareness or destroys the window, and drop
    /// releases nothing.
    pub(super) fn borrowed(hinstance: Hinstance, hwnd: Hwnd, size: [i32; 2]) -> Self {
        let state = Box::new(State::default());
        state.logical.set(size);
        state.pixels.set(size);
        state.dpi.set(96);
        state.dirty.set(true);
        Self {
            hinstance,
            hwnd,
            owned: false,
            state,
            #[cfg(feature = "soft-present")]
            dib_dc: std::cell::Cell::new(null_mut()),
            #[cfg(feature = "soft-present")]
            dib_bmp: std::cell::Cell::new(null_mut()),
            #[cfg(feature = "soft-present")]
            dib_old: std::cell::Cell::new(null_mut()),
            #[cfg(feature = "soft-present")]
            dib_bits: std::cell::Cell::new(null_mut()),
            #[cfg(feature = "soft-present")]
            dib_width: std::cell::Cell::new(0),
            #[cfg(feature = "soft-present")]
            dib_height: std::cell::Cell::new(0),
        }
    }

    pub(super) fn set_external_size(&self, size: [i32; 2]) {
        self.state.logical.set(size);
        self.state.pixels.set(size);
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
        #[cfg(feature = "soft-present")]
        // SAFETY: No present is in flight while the connection
        // drops on the window thread.
        unsafe {
            self.destroy_dib_unchecked()
        };
        // Take the handle first so destruction happens exactly once,
        // here, after the renderer has dropped in with_window.
        let hwnd = std::mem::replace(&mut self.hwnd, null_mut());
        if !hwnd.is_null() {
            // SAFETY: This connection owns the window. Destroying sends
            // WM_DESTROY and WM_NCDESTROY to our proc while the boxed
            // state is still alive, and NCDESTROY clears the userdata.
            unsafe {
                DestroyWindow(hwnd);
            }
        }
    }
}

// SAFETY: Runs on the thread that created the window, during that
// thread's pump. The userdata pointer is the boxed State from
// with_window, stored at WM_NCCREATE and never moved afterwards.
unsafe extern "system" fn window_proc(
    hwnd: Hwnd,
    msg: u32,
    w_param: usize,
    l_param: isize,
) -> isize {
    unsafe {
        if msg == WM_CREATE {
            let create = &*(l_param as *const CreateStruct);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.create_params as isize);
            return 0;
        }
        // WM_NCCREATE carries the same CREATESTRUCT pointer. Handle
        // both spellings so early size messages still find the state.
        let raw = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
        if raw == 0 {
            if msg == 0x0081 {
                let create = &*(l_param as *const CreateStruct);
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.create_params as isize);
                return DefWindowProcW(hwnd, msg, w_param, l_param);
            }
            return DefWindowProcW(hwnd, msg, w_param, l_param);
        }
        let state: &State = &*(raw as *const State);
        match msg {
            #[cfg(feature = "gestures")]
            0x0119 if gestures::dispatch(state, l_param) => 0,
            WM_GETMINMAXINFO => {
                let result = DefWindowProcW(hwnd, msg, w_param, l_param);
                let info = &mut *(l_param as *mut MinMaxInfo);
                let minimum = state.min_size.get();
                let maximum = state.max_size.get();
                // Stored bounds are logical client sizes. Track
                // sizes are outer sizes, so convert each set
                // dimension through the current frame.
                for axis in 0..2 {
                    if minimum[axis] > 0 {
                        let outer = track_outer(state, hwnd, minimum);
                        if axis == 0 {
                            info.pt_min_track_size.x = outer[0];
                        } else {
                            info.pt_min_track_size.y = outer[1];
                        }
                    }
                    if maximum[axis] > 0 {
                        let outer = track_outer(state, hwnd, maximum);
                        if axis == 0 {
                            info.pt_max_track_size.x = outer[0];
                        } else {
                            info.pt_max_track_size.y = outer[1];
                        }
                    }
                }
                result
            }
            WM_ACTIVATE => {
                state.activated.set(w_param != 0);
                // The default procedure assigns keyboard focus
                // to an activated window. Returning without it
                // would leave this window without focus input.
                DefWindowProcW(hwnd, msg, w_param, l_param)
            }
            WM_ENTERSIZEMOVE => {
                state.resizing.set(true);
                0
            }
            WM_EXITSIZEMOVE => {
                state.resizing.set(false);
                state.dirty.set(true);
                0
            }
            WM_SIZE => {
                #[cfg(test)]
                state
                    .size_serial
                    .set(state.size_serial.get().wrapping_add(1));
                if w_param == SIZE_MINIMIZED {
                    // No redraw fires at zero size. pending gates on
                    // the pixel size, and the restore size message
                    // marks the window dirty again.
                    state.pixels.set([0, 0]);
                } else {
                    let pixels = [(l_param & 0xffff) as i32, ((l_param >> 16) & 0xffff) as i32];
                    state.pixels.set(pixels);
                    let dpi = state.dpi.get();
                    state.logical.set([
                        logical_dimension(pixels[0], dpi),
                        logical_dimension(pixels[1], dpi),
                    ]);
                    if pixels[0] > 0 && pixels[1] > 0 {
                        state.dirty.set(true);
                    }
                }
                0
            }
            WM_DPICHANGED => {
                let dpi = (w_param & 0xffff) as u32;
                if dpi > 0 {
                    state.dpi.set(dpi);
                }
                let suggested = &*(l_param as *const Rect);
                set_window_rect(
                    hwnd,
                    null_mut(),
                    suggested.left,
                    suggested.top,
                    suggested,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                state.dirty.set(true);
                0
            }
            WM_CLOSE => {
                // Only mark the close. The window itself destroys in
                // Connection::drop, after the renderer that owns GPU
                // resources on this HWND has already dropped.
                state.close.set(true);
                0
            }
            WM_DESTROY => {
                state.close.set(true);
                0
            }
            WM_NCDESTROY => {
                // Last message this window receives. Clear the userdata
                // pointer so nothing can chase the soon-dead state.
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                state.close.set(true);
                DefWindowProcW(hwnd, msg, w_param, l_param)
            }
            WM_ERASEBKGND => 1,
            WM_PAINT => {
                let mut paint: PaintStruct = std::mem::zeroed();
                let hdc = BeginPaint(hwnd, &mut paint);
                if !hdc.is_null() {
                    EndPaint(hwnd, &paint);
                }
                state.dirty.set(true);
                #[cfg(feature = "soft-present")]
                state.repaint.set(true);
                0
            }
            #[cfg(feature = "input")]
            WM_SETCURSOR => {
                // Only the client area takes the requested shape.
                // Borders, caption and system menu keep the system
                // cursors the default procedure provides.
                if w_param as Hwnd == hwnd && (l_param & 0xffff) as u16 == HTCLIENT {
                    state.apply_cursor();
                    1
                } else {
                    DefWindowProcW(hwnd, msg, w_param, l_param)
                }
            }
            #[cfg(feature = "ime")]
            0x010d..=0x010f if state.input.borrow().ime.is_some() => {
                if msg == 0x010d {
                    let rect = state.input.borrow().ime;
                    ime::apply(hwnd, rect);
                } else if msg == 0x010e || ime::cancelled(l_param) {
                    state.input.borrow_mut().preedit("", None);
                } else if l_param & (8 | 0x80) != 0 {
                    ime::composition(hwnd, state);
                }
                // DefWindowProc delivers committed text through WM_CHAR.
                DefWindowProcW(hwnd, msg, w_param, l_param)
            }
            #[cfg(feature = "input")]
            WM_CHAR => {
                state.queue_wm_char((w_param & 0xffff) as u16);
                0
            }
            WM_KEYDOWN => {
                let vk = w_param as u32;
                let repeat = l_param & (1 << 30) != 0;
                let scan = ((l_param >> 16) & 0xff) as u32;
                let extended = l_param >> 24 & 1 != 0;
                if let Some(code) = key_code(vk, scan, extended) {
                    state.ordinary_key_down(code, repeat);
                }
                0
            }
            WM_KEYUP => {
                #[cfg(feature = "input")]
                {
                    let scan = ((l_param >> 16) & 0xff) as u32;
                    let extended = l_param >> 24 & 1 != 0;
                    if let Some(code) = key_code(w_param as u32, scan, extended) {
                        state.key_up(code);
                    }
                }
                0
            }
            #[cfg(feature = "input")]
            m @ (WM_SYSKEYDOWN | WM_SYSKEYUP) => {
                let scan = ((l_param >> 16) & 0xff) as u32;
                let extended = l_param >> 24 & 1 != 0;
                if let Some(code) = key_code(w_param as u32, scan, extended) {
                    if m == WM_SYSKEYDOWN {
                        state.key_down(code, l_param & (1 << 30) != 0);
                    } else {
                        state.key_up(code);
                    }
                }
                // Forward so native shortcuts such as Alt+F4 and the
                // system menu keep working. No borrow is live here.
                DefWindowProcW(hwnd, msg, w_param, l_param)
            }
            #[cfg(feature = "input")]
            WM_CAPTURECHANGED => {
                // Capture moved to another window or was released
                // without a button up. Release held buttons once. The
                // pointer may still be inside, so this is not a leave.
                // A change naming this window is not a loss. Ordinary
                // ups remove their button first, so they never duplicate.
                if l_param as Hwnd != hwnd {
                    state.input.borrow_mut().release_buttons();
                }
                0
            }
            #[cfg(feature = "input")]
            WM_CANCELMODE => {
                state.input.borrow_mut().release_buttons();
                // Forward after the release: the default procedure
                // cancels any menu and releases capture. No borrow is
                // live across the call, and the capture change it sends
                // back finds nothing held.
                DefWindowProcW(hwnd, msg, w_param, l_param)
            }
            #[cfg(feature = "input")]
            WM_SETFOCUS => {
                state.seed_focus();
                0
            }
            #[cfg(feature = "input")]
            WM_KILLFOCUS => {
                state.pending_surrogate.set(0);
                state.input.borrow_mut().lose_keyboard();
                0
            }
            #[cfg(feature = "input")]
            WM_MOUSEMOVE => {
                let position = point_from_lparam(l_param);
                if !state.pointer_tracked.get() {
                    state.pointer_tracked.set(true);
                    let mut track = TrackMouseEvent {
                        cb_size: size_of::<TrackMouseEvent>() as u32,
                        flags: TME_LEAVE,
                        hwnd_track: hwnd,
                    };
                    track_mouse_event(&mut track);
                    state.input.borrow_mut().enter_pointer(position);
                } else {
                    if !state.input.borrow().pointer_focused() {
                        state.input.borrow_mut().enter_pointer(position);
                    } else {
                        state
                            .input
                            .borrow_mut()
                            .queue(InputEvent::PointerMotion { position });
                    }
                }
                0
            }
            #[cfg(feature = "input")]
            WM_MOUSELEAVE => {
                state.pointer_tracked.set(false);
                state.input.borrow_mut().lose_pointer();
                0
            }
            #[cfg(feature = "input")]
            m @ (WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN) => {
                let button = match m {
                    WM_LBUTTONDOWN => PointerButton::LEFT,
                    WM_RBUTTONDOWN => PointerButton::RIGHT,
                    _ => PointerButton::MIDDLE,
                };
                if !state.input.borrow().pointer_focused() {
                    state
                        .input
                        .borrow_mut()
                        .enter_pointer(point_from_lparam(l_param));
                }
                let _ = SetCapture(hwnd);
                state.input.borrow_mut().press_button_event(button.0);
                0
            }
            #[cfg(feature = "input")]
            m @ (WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP) => {
                let button = match m {
                    WM_LBUTTONUP => PointerButton::LEFT,
                    WM_RBUTTONUP => PointerButton::RIGHT,
                    _ => PointerButton::MIDDLE,
                };
                // A physical up after capture loss already synthesized
                // its release must not dispatch a second one.
                state.input.borrow_mut().release_button(button.0);
                // No tracker borrow is live here. ReleaseCapture sends
                // a message synchronously, and its handler may borrow
                // the tracker again. Release only capture this window
                // owns, never another window's.
                let none_held = state.input.borrow().held_buttons().codes().is_empty();
                // GetCapture only reads this thread's capture.
                if none_held && GetCapture() == hwnd {
                    ReleaseCapture();
                }
                0
            }
            #[cfg(feature = "input")]
            m @ (WM_MOUSEWHEEL | WM_MOUSEHWHEEL) => {
                if state.input.borrow().pointer_focused() {
                    let vertical = m == WM_MOUSEWHEEL;
                    let delta = ((w_param >> 16) & 0xffff) as u16 as i16;
                    state.input.borrow_mut().queue(InputEvent::PointerAxis {
                        axis: if vertical {
                            PointerAxis::VERTICAL
                        } else {
                            PointerAxis::HORIZONTAL
                        },
                        value: wheel_from_raw(delta, state.dpi.get(), vertical),
                    });
                }
                0
            }
            _ => DefWindowProcW(hwnd, msg, w_param, l_param),
        }
    }
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "input")]
    use super::super::input::Key;
    use super::*;

    #[test]
    fn style_for_choices_drops_only_the_named_controls() {
        let normal = style_for(Decorations::ServerSide, true);
        assert_eq!(normal, WS_OVERLAPPEDWINDOW | WS_VISIBLE);
        let client = style_for(Decorations::ClientSide, true);
        assert_eq!(client & WS_CAPTION, 0, "no caption or buttons");
        assert_ne!(client & WS_THICKFRAME, 0, "resize edges remain");
        let fixed = style_for(Decorations::ServerSide, false);
        assert_ne!(fixed & WS_CAPTION, 0);
        assert_eq!(fixed & WS_THICKFRAME, 0);
        assert_eq!(fixed & WS_MAXIMIZEBOX, 0);
        assert_ne!(fixed & WS_MINIMIZEBOX, 0);
    }

    #[cfg(feature = "input")]
    #[test]
    fn resize_edges_map_to_hit_test_values() {
        assert_eq!(ht_for(ResizeEdge::Top), 12);
        assert_eq!(ht_for(ResizeEdge::Bottom), 15);
        assert_eq!(ht_for(ResizeEdge::Left), 10);
        assert_eq!(ht_for(ResizeEdge::Right), 11);
        assert_eq!(ht_for(ResizeEdge::TopLeft), 13);
        assert_eq!(ht_for(ResizeEdge::TopRight), 14);
        assert_eq!(ht_for(ResizeEdge::BottomLeft), 16);
        assert_eq!(ht_for(ResizeEdge::BottomRight), 17);
    }

    #[cfg(feature = "input")]
    #[test]
    fn focus_snapshot_resets_on_overflow_and_never_fires_actions() {
        let state = State::default();
        state
            .input
            .borrow_mut()
            .seed_keyboard([Key::SPACE.0, Key::SPACE.0, Key::LEFT_SHIFT.0]);
        let mut events = [InputEvent::Reset; 64];
        let n = state.input.borrow_mut().drain_into(&mut events);
        assert_eq!(
            &events[..n],
            &[
                InputEvent::HeldKey { key: Key::SPACE },
                InputEvent::HeldKey {
                    key: Key::LEFT_SHIFT
                },
                InputEvent::KeyboardEnter
            ]
        );
        assert!(!state.space.get());
        state.input.borrow_mut().seed_keyboard(1..=33);
        let n = state.input.borrow_mut().drain_into(&mut events);
        assert_eq!(
            &events[..n],
            &[InputEvent::Reset, InputEvent::KeyboardEnter]
        );
        assert!(state.input.borrow().held_keys().codes().is_empty());
    }

    #[cfg(feature = "input")]
    fn drained(state: &State) -> Vec<InputEvent> {
        let mut events = [InputEvent::Reset; 64];
        let count = state.input.borrow_mut().drain_into(&mut events);
        events[..count].to_vec()
    }

    #[cfg(feature = "input")]
    fn escape_event(pressed: bool) -> InputEvent {
        InputEvent::Key {
            key: Key::ESCAPE,
            pressed,
        }
    }

    #[cfg(feature = "input")]
    fn focused_state() -> State {
        let state = State::default();
        state.input.borrow_mut().seed_keyboard([]);
        drained(&state);
        state
    }

    #[cfg(feature = "input")]
    #[test]
    fn clipboard_chords_queue_keys_without_control_text() {
        // Ctrl+C, Ctrl+V, Ctrl+X and Ctrl+A reach the handler as
        // physical keys. TranslateMessage also turns each chord
        // into a WM_CHAR control scalar (0x03, 0x16, 0x18, 0x01),
        // which must never queue as text beside the key.
        let state = focused_state();
        for (key, control) in [
            (Key::C, 0x03u16),
            (Key::V, 0x16),
            (Key::X, 0x18),
            (Key::A, 0x01),
        ] {
            state.ordinary_key_down(key.0, false);
            state.queue_wm_char(control);
            state.key_up(key.0);
            assert_eq!(
                drained(&state),
                [
                    InputEvent::Key { key, pressed: true },
                    InputEvent::Key {
                        key,
                        pressed: false
                    },
                ],
                "{key:?}"
            );
        }
    }

    #[cfg(feature = "input")]
    #[cfg(feature = "ime")]
    #[test]
    fn portuguese_wm_char_commits_in_ime_mode() {
        let s = focused_state();
        s.input.borrow_mut().ime = Some([1, 2, 1, 16]);
        for unit in "ação".encode_utf16() {
            s.queue_wm_char(unit);
        }
        let mut out = [InputEvent::Reset; 8];
        let n = s.input.borrow_mut().drain_into(&mut out);
        let mut result = String::new();
        for event in &out[..n] {
            if let InputEvent::TextCommit { text } = event {
                result.push_str(text.as_str());
            }
        }
        assert_eq!(result, "ação");
    }

    #[test]
    #[cfg(feature = "input")]
    fn wm_char_combines_surrogates_and_drops_lone_units() {
        let state = focused_state();
        state.queue_wm_char(0xd83d);
        state.queue_wm_char(0xde00);
        state.queue_wm_char(0x0001);
        state.queue_wm_char('a' as u16);
        state.queue_wm_char(0xd83d);
        state.queue_wm_char('b' as u16);
        state.queue_wm_char(0xde00);
        assert_eq!(
            drained(&state),
            [
                InputEvent::Text('😀'),
                InputEvent::Text('a'),
                InputEvent::Text('b'),
            ]
        );
    }

    #[cfg(feature = "input")]
    #[test]
    fn cursor_resource_ids_match_winuser() {
        use super::super::CursorShape;
        assert_eq!(win32_cursor_id(CursorShape::Default), 32512);
        assert_eq!(win32_cursor_id(CursorShape::Pointer), 32649);
        assert_eq!(win32_cursor_id(CursorShape::Text), 32513);
        assert_eq!(win32_cursor_id(CursorShape::Move), 32646);
        assert_eq!(win32_cursor_id(CursorShape::ResizeEw), 32644);
        assert_eq!(win32_cursor_id(CursorShape::ResizeNs), 32645);
        assert_eq!(win32_cursor_id(CursorShape::ResizeNesw), 32643);
        assert_eq!(win32_cursor_id(CursorShape::ResizeNwse), 32642);
        assert_eq!(win32_cursor_id(CursorShape::Hidden), 0);
    }

    #[cfg(feature = "input")]
    #[test]
    fn disabled_escape_is_ordinary_and_repeat_is_suppressed() {
        let state = focused_state();
        state.input.borrow_mut().set_close_on_escape(false);
        state.ordinary_key_down(1, false);
        state.ordinary_key_down(1, true);
        state.key_up(1);
        assert!(!state.close.get());
        assert_eq!(drained(&state), [escape_event(true), escape_event(false)]);
        state.ordinary_key_down(57, false);
        assert!(state.space.get());
        assert!(!state.close.get());
    }

    #[cfg(feature = "input")]
    #[test]
    fn toggling_escape_policy_while_held_never_closes_on_repeat() {
        let state = focused_state();
        state.input.borrow_mut().set_close_on_escape(false);
        state.ordinary_key_down(1, false);
        state.input.borrow_mut().set_close_on_escape(true);
        state.ordinary_key_down(1, true);
        state.key_up(1);
        assert!(!state.close.get());
        assert_eq!(drained(&state), [escape_event(true), escape_event(false)]);
        // A fresh press under the enabled policy closes, and
        // disabling afterwards does not cancel that close.
        state.ordinary_key_down(1, false);
        assert!(state.close.get());
        state.input.borrow_mut().set_close_on_escape(false);
        assert!(state.close.get());
        state.key_up(1);
        assert_eq!(drained(&state), [escape_event(true), escape_event(false)]);
    }

    #[cfg(feature = "input")]
    #[test]
    fn held_escape_at_focus_never_closes_under_either_policy() {
        for enabled in [true, false] {
            let state = State::default();
            state.input.borrow_mut().set_close_on_escape(enabled);
            state.input.borrow_mut().seed_keyboard([Key::ESCAPE.0]);
            assert!(!state.close.get(), "enabled={enabled}");
            assert_eq!(
                drained(&state),
                [
                    InputEvent::HeldKey { key: Key::ESCAPE },
                    InputEvent::KeyboardEnter,
                ],
                "enabled={enabled}"
            );
            state.ordinary_key_down(1, true);
            assert!(!state.close.get(), "enabled={enabled}");
            assert!(drained(&state).is_empty(), "enabled={enabled}");
            state.input.borrow_mut().lose_keyboard();
            assert_eq!(
                drained(&state),
                [escape_event(false), InputEvent::KeyboardLeave],
                "enabled={enabled}"
            );
        }
    }

    #[cfg(feature = "input")]
    #[test]
    fn full_queue_escape_resets_and_only_closes_when_enabled() {
        for enabled in [false, true] {
            let state = focused_state();
            state.input.borrow_mut().set_close_on_escape(enabled);
            for _ in 0..super::super::input::INPUT_QUEUE_CAPACITY {
                state.input.borrow_mut().queue(InputEvent::Key {
                    key: Key::A,
                    pressed: true,
                });
            }
            state.ordinary_key_down(1, false);
            assert_eq!(state.close.get(), enabled, "enabled={enabled}");
            assert_eq!(drained(&state), [InputEvent::Reset], "enabled={enabled}");
            assert_eq!(state.input.borrow().dropped(), 1, "enabled={enabled}");
        }
    }

    #[cfg(feature = "input")]
    #[test]
    fn escape_policy_is_per_window() {
        let disabled = focused_state();
        disabled.input.borrow_mut().set_close_on_escape(false);
        let plain = focused_state();
        disabled.ordinary_key_down(1, false);
        plain.ordinary_key_down(1, false);
        assert!(!disabled.close.get());
        assert!(plain.close.get());
        assert_eq!(drained(&disabled), [escape_event(true)]);
        assert_eq!(drained(&plain), [escape_event(true)]);
    }

    #[cfg(feature = "input")]
    #[test]
    fn virtual_keys_translate_to_current_evdev_values() {
        for (vk, key) in [
            (0x1b, Key::ESCAPE),
            (0x31, Key::DIGIT_1),
            (0x35, Key::DIGIT_5),
            (0x30, Key::DIGIT_0),
            (0xbd, Key::MINUS),
            (0xbb, Key::EQUAL),
            (0x08, Key::BACKSPACE),
            (0x09, Key::TAB),
            (0x51, Key::Q),
            (0x57, Key::W),
            (0x45, Key::E),
            (0x50, Key::P),
            (0xdb, Key::LEFT_BRACE),
            (0xdd, Key::RIGHT_BRACE),
            (0x0d, Key::ENTER),
            (0xa2, Key::LEFT_CONTROL),
            (0x41, Key::A),
            (0x53, Key::S),
            (0x44, Key::D),
            (0x4c, Key::L),
            (0xba, Key::SEMICOLON),
            (0xde, Key::APOSTROPHE),
            (0xc0, Key::GRAVE),
            (0xa0, Key::LEFT_SHIFT),
            (0xdc, Key::BACKSLASH),
            (0x5a, Key::Z),
            (0x4d, Key::M),
            (0xbc, Key::COMMA),
            (0xbe, Key::PERIOD),
            (0xbf, Key::SLASH),
            (0xa1, Key::RIGHT_SHIFT),
            (0xa4, Key::LEFT_ALT),
            (0x20, Key::SPACE),
            (0x14, Key::CAPS_LOCK),
            (0x70, Key::F1),
            (0x79, Key::F10),
            (0x90, Key::NUM_LOCK),
            (0x91, Key::SCROLL_LOCK),
            (0x7a, Key::F11),
            (0x7b, Key::F12),
            (0xa3, Key::RIGHT_CONTROL),
            (0xa5, Key::RIGHT_ALT),
            (0x24, Key::HOME),
            (0x26, Key::UP),
            (0x21, Key::PAGE_UP),
            (0x25, Key::LEFT),
            (0x27, Key::RIGHT),
            (0x23, Key::END),
            (0x28, Key::DOWN),
            (0x22, Key::PAGE_DOWN),
            (0x2d, Key::INSERT),
            (0x2e, Key::DELETE),
            (0x13, Key::PAUSE),
            (0x5b, Key::LEFT_META),
            (0x5c, Key::RIGHT_META),
        ] {
            assert_eq!(key_code(vk, 0, false), Some(key.0), "vk {vk:#x}");
        }
        // Generic modifiers resolve by scan code.
        assert_eq!(key_code(0x10, 0x2a, false), Some(Key::LEFT_SHIFT.0));
        assert_eq!(key_code(0x10, 0x36, false), Some(Key::RIGHT_SHIFT.0));
        assert_eq!(key_code(0x11, 0x1d, true), Some(Key::RIGHT_CONTROL.0));
        assert_eq!(key_code(0x12, 0x38, true), Some(Key::RIGHT_ALT.0));
        // Scan codes name physical positions, not layout glyphs. The
        // key in the US Q position sends a different virtual key on an
        // AZERTY layout and still means the Q position here.
        assert_eq!(key_code(0x41, 0x10, false), Some(Key::Q.0));
        assert_eq!(key_code(0x0d, 0x1c, true), Some(96));
        assert_eq!(key_code(0x26, 0x48, true), Some(Key::UP.0));
        assert_eq!(key_code(0x00, 0, false), None);
        assert_eq!(key_code(0xffff, 0, false), None);
    }

    #[test]
    fn ffi_layouts_match_the_windows_x64_abi() {
        assert_eq!(size_of::<Rect>(), 16);
        assert_eq!(size_of::<Point>(), 8);
        assert_eq!(size_of::<Msg>(), 48);
        assert_eq!(size_of::<WndClassEx>(), 80);
        assert_eq!(size_of::<CreateStruct>(), 80);
        assert_eq!(align_of::<Msg>(), 8);
        assert_eq!(align_of::<WndClassEx>(), 8);
    }

    #[test]
    fn dpi_pixel_rounding_matches_half_up() {
        assert_eq!(pixel_dimension(320, 96, 96), 320);
        assert_eq!(pixel_dimension(320, 144, 96), 480);
        assert_eq!(pixel_dimension(321, 144, 96), 482);
        assert_eq!(pixel_dimension(0, 144, 96), 0);
        assert_eq!(logical_dimension(480, 144), 320);
        assert_eq!(logical_dimension(0, 144), 0);
    }

    const TEST_MSG: u32 = 0x0401;
    static SAW_MESSAGE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    static PRIVATE_CLASS: OnceLock<bool> = OnceLock::new();

    // SAFETY: Test proc. Only records TEST_MSG and forwards the rest.
    unsafe extern "system" fn private_proc(
        hwnd: Hwnd,
        msg: u32,
        w_param: usize,
        l_param: isize,
    ) -> isize {
        if msg == TEST_MSG {
            SAW_MESSAGE.store(true, std::sync::atomic::Ordering::SeqCst);
            return 0;
        }
        unsafe { DefWindowProcW(hwnd, msg, w_param, l_param) }
    }

    fn private_window() -> Hwnd {
        let instance = process_instance();
        let mut name: Vec<u16> = "RiscoPrivateTest".encode_utf16().collect();
        name.push(0);
        let registered = *PRIVATE_CLASS.get_or_init(|| {
            let class = WndClassEx {
                cb_size: size_of::<WndClassEx>() as u32,
                style: 0,
                wnd_proc: private_proc,
                cb_cls_extra: 0,
                cb_wnd_extra: 0,
                h_instance: instance,
                h_icon: null_mut(),
                h_cursor: null_mut(),
                hbr_background: null_mut(),
                menu_name: null(),
                class_name: name.as_ptr(),
                h_icon_sm: null_mut(),
            };
            // SAFETY: The class struct and name outlive the call.
            unsafe { RegisterClassExW(&class) != 0 || GetLastError() == ERROR_CLASS_ALREADY_EXISTS }
        });
        assert!(registered, "private test class registration");
        // SAFETY: All pointers are valid for the call.
        unsafe {
            CreateWindowExW(
                0,
                name.as_ptr(),
                name.as_ptr(),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                100,
                100,
                null_mut(),
                null_mut(),
                instance,
                null(),
            )
        }
    }

    #[test]
    #[ignore = "requires a window station (desktop or Wine on Xvfb)"]
    fn paced_frames_pump_messages_and_poll_completes_frames() -> DrawResult {
        use std::time::Duration;
        let before = thread_dpi_context();
        let private = private_window();
        assert!(!private.is_null(), "private test window");
        let result = Connection::with_window(c"pacing", [320, 240], |window| {
            let inside = thread_dpi_context();
            // The scoped context differs from the thread context at
            // entry. Real Windows reports the -4 handle here, Wine
            // reports its translated context object instead.
            assert_ne!(inside, before, "scoped thread DPI applied");
            // Paced wait loop, shaped like run with Control::Animate.
            // The private window message must dispatch during the
            // flush block, before the redraw it races with.
            SAW_MESSAGE.store(false, std::sync::atomic::Ordering::SeqCst);
            let mut frames = 0;
            while !SAW_MESSAGE.load(std::sync::atomic::Ordering::SeqCst) {
                window.request_frame()?;
                assert_ne!(
                    unsafe { PostMessageW(private, TEST_MSG, 0, 0) },
                    0,
                    "post to private window"
                );
                match window.wait()? {
                    Event::Redraw { .. } => frames += 1,
                    Event::Close => panic!("window closed during pacing"),
                    Event::Idle => panic!("wait returned Idle"),
                }
                assert!(frames <= 20, "message starved for {frames} frames");
            }
            // Poll-only loop. Poll must dispatch the posted message
            // and complete the frame request when its period passes.
            // The bound is elapsed time, not a poll count. An empty
            // poll costs only a queue check and a tick read, so a
            // fixed count can expire before the tick deadline passes
            // on a fast runner.
            SAW_MESSAGE.store(false, std::sync::atomic::Ordering::SeqCst);
            window.request_frame()?;
            assert_ne!(
                unsafe { PostMessageW(private, TEST_MSG, 0, 0) },
                0,
                "post to private window"
            );
            let start = Instant::now();
            loop {
                assert!(
                    start.elapsed() < Duration::from_secs(5),
                    "poll loop never completed a frame"
                );
                match window.poll()? {
                    Event::Redraw { .. } => break,
                    Event::Close => panic!("window closed during poll loop"),
                    Event::Idle => {}
                }
            }
            assert!(
                SAW_MESSAGE.load(std::sync::atomic::Ordering::SeqCst),
                "poll loop dispatched the posted message"
            );
            // A present with no frame request outstanding must not
            // make the next poll report a redraw nobody asked for.
            window.note_presented();
            assert_eq!(window.poll()?, Event::Idle);
            // Minimized recovery. A zero size reports Idle, never a
            // zero redraw, and restoring the size redraws again.
            let hwnd = window.hwnd;
            assert_ne!(
                unsafe { PostMessageW(hwnd, WM_SIZE, SIZE_MINIMIZED, 0) },
                0,
                "post minimize"
            );
            assert_eq!(window.poll()?, Event::Idle);
            assert_eq!(window.size(), [0, 0]);
            #[cfg(feature = "wake")]
            window.redraw_handle()?.request_redraw()?;
            assert_eq!(window.poll()?, Event::Idle);
            assert_ne!(
                unsafe { PostMessageW(hwnd, WM_SIZE, 0, (240 << 16) | 320) },
                0,
                "post restore"
            );
            match window.poll()? {
                Event::Redraw { size, .. } => assert_eq!(size, [320, 240]),
                other => panic!("expected redraw after restore, got {other:?}"),
            }
            #[cfg(feature = "wake")]
            {
                let handle = window.redraw_handle()?;
                handle.request_redraw()?;
                // SAFETY: Post only to the live window owned by this test.
                assert_ne!(unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) }, 0);
                assert_eq!(window.wait()?, Event::Close);
                assert_eq!(handle.request_redraw(), Err(Error::Disconnected));
                assert_eq!(window.redraw_handle().unwrap_err(), Error::Disconnected);
            }
            Ok(())
        });
        // SAFETY: The private window is ours and still alive.
        unsafe {
            DestroyWindow(private);
        }
        let after = thread_dpi_context();
        assert_eq!(after, before, "thread DPI context restored");
        result
    }

    #[test]
    #[ignore = "requires a window station (desktop or Wine on Xvfb)"]
    fn timed_wait_expires_and_events_precede_the_deadline() -> DrawResult {
        use std::time::Duration;
        let private = private_window();
        assert!(!private.is_null(), "private test window");
        let result = Connection::with_window(c"timed", [320, 240], |window| {
            // The initial redraw is eligible, so it beats even a
            // deadline in the past.
            let past = Instant::now() - Duration::from_secs(1);
            assert!(matches!(window.wait_until(past)?, Event::Redraw { .. }));
            // Nothing pending: past and near deadlines expire as
            // Idle, never as a fabricated redraw. Bounds are coarse
            // because the system timer granularity is not ours to
            // change.
            assert_eq!(window.wait_until(past)?, Event::Idle);
            let start = Instant::now();
            assert_eq!(
                window.wait_until(start + Duration::from_millis(120))?,
                Event::Idle
            );
            assert!(start.elapsed() >= Duration::from_millis(100));
            assert!(start.elapsed() < Duration::from_secs(5));
            // A message flood cannot extend the wait: each
            // consultation drains a bounded batch and the deadline
            // still expires as Idle.
            for _ in 0..1000 {
                // SAFETY: Post only to the private window this test owns.
                assert_ne!(unsafe { PostMessageW(private, TEST_MSG, 0, 0) }, 0);
            }
            let start = Instant::now();
            assert_eq!(
                window.wait_until(start + Duration::from_millis(100))?,
                Event::Idle
            );
            assert!(start.elapsed() < Duration::from_secs(5));
            // Minimized: expiry is Idle at zero size, a frame
            // request does not pierce it, and the restore redraws.
            let hwnd = window.hwnd;
            // SAFETY: Post only to the live window owned by this test.
            assert_ne!(unsafe { PostMessageW(hwnd, WM_SIZE, SIZE_MINIMIZED, 0) }, 0);
            window.request_frame()?;
            let start = Instant::now();
            assert_eq!(
                window.wait_until(start + Duration::from_millis(50))?,
                Event::Idle
            );
            assert_eq!(window.size(), [0, 0]);
            // SAFETY: Post only to the live window owned by this test.
            assert_ne!(
                unsafe { PostMessageW(hwnd, WM_SIZE, 0, (240 << 16) | 320) },
                0
            );
            match window.wait_until(Instant::now() + Duration::from_secs(5))? {
                Event::Redraw { size, .. } => assert_eq!(size, [320, 240]),
                other => panic!("expected redraw after restore, got {other:?}"),
            }
            #[cfg(feature = "wake")]
            {
                // A concurrent wake beats a far deadline, and close
                // beats both a pending wake and a past deadline.
                let handle = window.redraw_handle()?;
                let sender = handle.clone();
                let worker = std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(30));
                    let _ = sender.request_redraw();
                });
                let start = Instant::now();
                assert!(matches!(
                    window.wait_until(start + Duration::from_secs(30))?,
                    Event::Redraw { .. }
                ));
                assert!(start.elapsed() < Duration::from_secs(5));
                worker.join().unwrap();
                handle.request_redraw()?;
                // SAFETY: Post only to the live window owned by this test.
                assert_ne!(unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) }, 0);
                assert_eq!(window.wait_until(past)?, Event::Close);
            }
            Ok(())
        });
        // SAFETY: The private window is ours and still alive.
        unsafe {
            DestroyWindow(private);
        }
        result
    }

    fn thread_dpi_context() -> isize {
        // SAFETY: Only reads the current thread's DPI awareness context.
        unsafe { GetThreadDpiAwarenessContext() }
    }

    #[cfg(feature = "input")]
    fn capture_window() -> Hwnd {
        // SAFETY: GetCapture only reads this thread's capture window.
        unsafe { GetCapture() }
    }

    #[cfg(feature = "input")]
    fn release_capture() -> i32 {
        // SAFETY: ReleaseCapture only affects this thread's capture.
        unsafe { ReleaseCapture() }
    }

    // SAFETY: Only posts to windows this test owns on this thread.
    #[cfg(feature = "input")]
    fn post(hwnd: Hwnd, msg: u32, w_param: usize, l_param: isize) {
        assert_ne!(unsafe { PostMessageW(hwnd, msg, w_param, l_param) }, 0);
    }

    #[cfg(feature = "input")]
    fn released(button: PointerButton) -> InputEvent {
        InputEvent::PointerButton {
            button,
            pressed: false,
        }
    }

    // A real cursor under a window manager legitimately delivers
    // pointer motion beside the synthesized releases. Removing only
    // motion keeps every other event exact in count and order, so a
    // duplicate or missing button release still fails.
    #[cfg(feature = "input")]
    fn without_motion(events: &[InputEvent]) -> Vec<InputEvent> {
        events
            .iter()
            .copied()
            .filter(|event| !matches!(event, InputEvent::PointerMotion { .. }))
            .collect()
    }

    #[cfg(feature = "input")]
    fn pump(window: &Connection, events: &mut [InputEvent; 64]) -> DrawResult<Vec<InputEvent>> {
        window.poll()?;
        Ok(window.drain_input(events).to_vec())
    }

    // Clears the queue, then posts a left-button press at (10, 10)
    // - plus a right-button press when asked - and pumps the down
    // events back out. Returns the packed point for later posts.
    #[cfg(feature = "input")]
    fn press_buttons(
        window: &Connection,
        events: &mut [InputEvent; 64],
        right: bool,
    ) -> DrawResult<usize> {
        pump(window, events)?;
        let point = (10usize << 16) | 10;
        post(window.hwnd, WM_LBUTTONDOWN, 1, point as isize);
        if right {
            post(window.hwnd, WM_RBUTTONDOWN, 2, point as isize);
        }
        pump(window, events)?;
        Ok(point)
    }

    #[cfg(feature = "input")]
    #[test]
    fn without_motion_keeps_button_events_exact() {
        let events = [
            released(PointerButton::LEFT),
            InputEvent::PointerMotion { position: [0., 0.] },
            released(PointerButton::RIGHT),
            released(PointerButton::RIGHT),
        ];
        assert_eq!(
            without_motion(&events),
            [
                released(PointerButton::LEFT),
                released(PointerButton::RIGHT),
                released(PointerButton::RIGHT),
            ]
        );
    }

    #[cfg(feature = "input")]
    #[test]
    #[ignore = "requires a window station (desktop or Wine on Xvfb)"]
    fn lost_capture_releases_held_buttons_once() -> DrawResult {
        Connection::with_window(c"Capture audit", [320, 240], |window| {
            let mut events = [InputEvent::PointerLeave; 64];
            let point = press_buttons(window, &mut events, true)?;
            assert_ne!(release_capture(), 0, "capture was held");
            let drained = pump(window, &mut events)?;
            assert_eq!(
                without_motion(&drained),
                [
                    released(PointerButton::LEFT),
                    released(PointerButton::RIGHT)
                ],
                "capture loss releases each held button once, in press order"
            );
            post(window.hwnd, WM_LBUTTONUP, 0, point as isize);
            post(window.hwnd, WM_RBUTTONUP, 0, point as isize);
            let drained = pump(window, &mut events)?;
            assert!(without_motion(&drained).is_empty());
            Ok(())
        })
    }

    #[cfg(feature = "input")]
    #[test]
    #[ignore = "requires a window station (desktop or Wine on Xvfb)"]
    fn cancel_mode_releases_buttons_and_capture() -> DrawResult {
        Connection::with_window(c"Cancel audit", [320, 240], |window| {
            let mut events = [InputEvent::PointerLeave; 64];
            let point = press_buttons(window, &mut events, true)?;
            assert_eq!(capture_window(), window.hwnd);
            post(window.hwnd, WM_CANCELMODE, 0, 0);
            let drained = pump(window, &mut events)?;
            assert_eq!(
                without_motion(&drained),
                [
                    released(PointerButton::LEFT),
                    released(PointerButton::RIGHT)
                ],
                "cancel releases each held button once, in press order"
            );
            // The forwarded default procedure released capture.
            assert!(capture_window().is_null(), "capture released");
            post(window.hwnd, WM_LBUTTONUP, 0, point as isize);
            let drained = pump(window, &mut events)?;
            assert!(without_motion(&drained).is_empty());
            Ok(())
        })
    }

    #[cfg(feature = "input")]
    #[test]
    #[ignore = "requires a window station (desktop or Wine on Xvfb)"]
    fn capture_transfer_releases_once_and_late_up_keeps_new_capture() -> DrawResult {
        let private = private_window();
        assert!(!private.is_null(), "private test window");
        let result = Connection::with_window(c"Transfer audit", [320, 240], |window| {
            let mut events = [InputEvent::PointerLeave; 64];
            let point = press_buttons(window, &mut events, false)?;
            // Transfer capture to the private window on this thread.
            // SAFETY: These calls only affect this thread's capture to
            // windows this test owns.
            assert_eq!(unsafe { SetCapture(private) }, window.hwnd);
            let drained = pump(window, &mut events)?;
            assert_eq!(
                without_motion(&drained),
                [released(PointerButton::LEFT)],
                "transfer releases the held button once"
            );
            assert_eq!(capture_window(), private);
            // A late physical up delivered here is untracked. It must
            // neither dispatch a duplicate nor release the private
            // window's capture.
            post(window.hwnd, WM_LBUTTONUP, 0, point as isize);
            let drained = pump(window, &mut events)?;
            assert!(without_motion(&drained).is_empty());
            assert_eq!(capture_window(), private);
            release_capture();
            Ok(())
        });
        // SAFETY: The private window is ours and still alive.
        unsafe {
            DestroyWindow(private);
        }
        result
    }

    #[cfg(feature = "input")]
    #[test]
    #[ignore = "requires a window station (desktop or Wine on Xvfb)"]
    fn system_keys_track_alt_state() -> DrawResult {
        Connection::with_window(c"System key audit", [320, 240], |window| {
            let mut events = [InputEvent::PointerLeave; 64];
            post(window.hwnd, WM_SETFOCUS, 0, 0);
            pump(window, &mut events)?;
            let scan38 = (0x38usize << 16) as isize;
            post(window.hwnd, WM_SYSKEYDOWN, 0x12, scan38);
            let drained = pump(window, &mut events)?;
            let alt_down = InputEvent::Key {
                key: Key::LEFT_ALT,
                pressed: true,
            };
            assert!(
                drained.contains(&alt_down),
                "syskeydown tracks left alt, got {:?}",
                drained
            );
            post(window.hwnd, WM_SYSKEYUP, 0x12, scan38);
            let drained = pump(window, &mut events)?;
            let alt_up = InputEvent::Key {
                key: Key::LEFT_ALT,
                pressed: false,
            };
            assert!(
                drained.contains(&alt_up),
                "syskeyup releases left alt, got {:?}",
                drained
            );
            Ok(())
        })
    }

    #[cfg(feature = "input")]
    #[test]
    #[ignore = "requires a window station (desktop or Wine on Xvfb)"]
    fn escape_policy_and_native_close_sources() -> DrawResult {
        // Disabled Escape is ordinary input, Space still fires, a
        // fresh press after re-enabling closes, and disabling after
        // that close does not cancel it.
        Connection::with_window(c"Escape audit", [320, 240], |window| {
            let mut events = [InputEvent::PointerLeave; 64];
            window.set_close_on_escape(false);
            post(window.hwnd, WM_SETFOCUS, 0, 0);
            pump(window, &mut events)?;
            let escape_scan = (1usize << 16) as isize;
            post(window.hwnd, WM_KEYDOWN, 0x1b, escape_scan);
            assert!(matches!(window.poll()?, Event::Redraw { .. }));
            let drained = window.drain_input(&mut events);
            assert!(drained.contains(&escape_event(true)));
            post(window.hwnd, WM_KEYDOWN, 0x1b, escape_scan | (1 << 30));
            assert_eq!(window.poll()?, Event::Idle);
            assert!(window.drain_input(&mut events).is_empty());
            post(window.hwnd, WM_KEYUP, 0x1b, escape_scan);
            assert!(matches!(window.poll()?, Event::Redraw { .. }));
            let drained = window.drain_input(&mut events);
            assert!(drained.contains(&escape_event(false)));
            post(window.hwnd, WM_KEYDOWN, 0x20, (57usize << 16) as isize);
            assert!(matches!(
                window.poll()?,
                Event::Redraw {
                    space_pressed: true,
                    ..
                }
            ));
            window.drain_input(&mut events);
            post(window.hwnd, WM_KEYUP, 0x20, (57usize << 16) as isize);
            pump(window, &mut events)?;
            window.set_close_on_escape(true);
            post(window.hwnd, WM_KEYDOWN, 0x1b, escape_scan);
            assert_eq!(window.poll()?, Event::Close);
            let drained = window.drain_input(&mut events);
            assert!(drained.contains(&escape_event(true)));
            window.set_close_on_escape(false);
            assert_eq!(window.poll()?, Event::Close);
            Ok(())
        })?;
        // The close button path closes under the disabled policy.
        Connection::with_window(c"Close audit", [320, 240], |window| {
            window.set_close_on_escape(false);
            post(window.hwnd, WM_CLOSE, 0, 0);
            assert_eq!(window.poll()?, Event::Close);
            Ok(())
        })?;
        // Alt+F4 forwards to the default procedure and closes
        // under the disabled policy.
        Connection::with_window(c"Alt F4 audit", [320, 240], |window| {
            window.set_close_on_escape(false);
            let f4 = ((0x3eusize << 16) | (1 << 29)) as isize;
            post(window.hwnd, WM_SYSKEYDOWN, 0x73, f4);
            assert_eq!(window.poll()?, Event::Close);
            Ok(())
        })?;
        // WM_QUIT closes under the disabled policy. It is consumed
        // by the drain, so no later window inherits it.
        Connection::with_window(c"Quit audit", [320, 240], |window| {
            window.set_close_on_escape(false);
            // SAFETY: Posts WM_QUIT to this thread's queue, which
            // this window's drain is about to consume.
            unsafe { PostQuitMessage(0) };
            assert_eq!(window.poll()?, Event::Close);
            Ok(())
        })
    }

    #[cfg(feature = "input")]
    #[test]
    fn wheel_deltas_use_the_documented_buffer_pixel_unit() {
        // Windows up is positive raw. Shared vertical is positive down.
        assert_eq!(wheel_from_raw(120, 96, true), -15.);
        assert_eq!(wheel_from_raw(-120, 96, true), 15.);
        assert_eq!(wheel_from_raw(-120, 192, true), 30.);
        // Horizontal positive is right.
        assert_eq!(wheel_from_raw(120, 96, false), 15.);
        assert_eq!(wheel_from_raw(-120, 96, false), -15.);
        // Fractional deltas stay fractional per event.
        assert_eq!(wheel_from_raw(30, 96, true), -3.75);
        assert_eq!(wheel_from_raw(1, 96, false), 15. / 120.);
    }

    #[test]
    fn mouse_point_sign_extends_both_axes() {
        let packed = ((-5i32) as u16 as isize) | (((300i32) as u16 as isize) << 16);
        assert_eq!(point_from_lparam(packed), [-5., 300.]);
    }
}

#[cfg(feature = "ime")]
mod ime;

#[cfg(feature = "gestures")]
mod gestures;
