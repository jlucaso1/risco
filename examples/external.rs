//! Minimal editor built only on the public window API plus the
//! borrowed native handle. The core implements none of the
//! clipboard work here: this example talks to the compositor or
//! to Win32 itself, from the window thread, and wakes the loop
//! through `RedrawHandle` when a worker thread publishes text.
//! Drawing renders each character as one block, so the text field
//! shows length and edits without pulling in a font stack. The
//! integration points are the subject, not the rendering.

use risco::{
    Color, CursorShape, DrawResult, Event, INPUT_QUEUE_CAPACITY, InputEvent, Key, NativeHandle,
    Scene, with_window,
};
use std::time::Duration;

const CLEAR: Color = [12, 18, 30, 255];
const FIELD: Color = [238, 245, 255, 255];
const FIELD_FILL: Color = [24, 34, 52, 255];
const BUTTON: Color = [87, 248, 206, 255];
const BLOCK: Color = [255, 193, 109, 255];
const CARET: Color = [255, 255, 255, 255];

/// Field and copy button in buffer pixels for one window size.
struct Layout {
    field: [f32; 4],
    button: [f32; 4],
}

fn layout([w, h]: [f32; 2], scale: f32) -> Layout {
    let margin = 16. * scale;
    let bar = 28. * scale;
    Layout {
        field: [margin, margin, (w - 2. * margin).max(0.), bar],
        button: [margin, (h - margin - bar).max(margin), 140. * scale, bar],
    }
}

fn inside([x, y, w, h]: [f32; 4], [px, py]: [f32; 2]) -> bool {
    px >= x && px < x + w && py >= y && py < y + h
}

#[derive(Default)]
struct App {
    text: String,
    control: bool,
    cursor: CursorShape,
}

impl App {
    fn insert(&mut self, text: char) {
        self.text.push(text);
    }

    fn backspace(&mut self) {
        self.text.pop();
    }

    fn shape_at(&self, position: [f32; 2], layout: &Layout) -> CursorShape {
        if inside(layout.button, position) {
            CursorShape::Pointer
        } else if inside(layout.field, position) {
            CursorShape::Text
        } else {
            CursorShape::Default
        }
    }

    fn draw(&self, scene: &mut Scene, size: [f32; 2], scale: f32) -> DrawResult {
        let layout = layout(size, scale);
        scene.clear = CLEAR;
        let background = &mut scene.background;
        let [fx, fy, fw, fh] = layout.field;
        background.rect(fx - 2., fy - 2., fw + 4., 3., FIELD)?;
        background.rect(fx - 2., fy + fh - 1., fw + 4., 3., FIELD)?;
        background.rect(fx - 2., fy - 2., 3., fh + 4., FIELD)?;
        background.rect(fx + fw - 1., fy - 2., 3., fh + 4., FIELD)?;
        background.rect(fx, fy, fw, fh, FIELD_FILL)?;
        let cell = 8. * scale;
        let glyph_h = 16. * scale;
        for (index, _) in self.text.chars().enumerate() {
            let x = fx + 6. * scale + index as f32 * (cell + 2. * scale);
            if x + cell > fx + fw {
                break;
            }
            background.rect(x, fy + (fh - glyph_h) / 2., cell, glyph_h, BLOCK)?;
        }
        let caret_x = fx + 6. * scale + self.text.chars().count() as f32 * (cell + 2. * scale);
        if caret_x + 2. * scale <= fx + fw {
            background.rect(caret_x, fy + 4. * scale, 2. * scale, fh - 8. * scale, CARET)?;
        }
        let [bx, by, bw, bh] = layout.button;
        background.rect(bx, by, bw, bh, BUTTON)?;
        Ok(())
    }
}

fn main() -> DrawResult {
    let mut app = App::default();
    with_window(
        c"Risco external clipboard",
        [640, 360],
        |window, renderer| {
            let mut clipboard = Clipboard::new(window.native_handle());
            let wake = window.redraw_handle()?;
            let (publish, consumed) = std::sync::mpsc::channel::<String>();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(300));
                let _ = publish.send("woken ".to_owned());
                let _ = wake.request_redraw();
            });
            let mut scene = Scene::default();
            let mut events = [InputEvent::PointerLeave; INPUT_QUEUE_CAPACITY];
            let mut pointer = [0.; 2];
            loop {
                match window.wait()? {
                    Event::Close => break,
                    Event::Idle => {}
                    Event::Redraw { .. } => {
                        if let Ok(published) = consumed.try_recv() {
                            for scalar in published.chars() {
                                app.insert(scalar);
                            }
                        }
                        let size = window.size().map(|n| n as f32);
                        let scale = window.buffer_scale();
                        let view = layout(size, scale);
                        let count = window.drain_input(&mut events);
                        for &event in &events[..count] {
                            match event {
                                InputEvent::PointerEnter { position }
                                | InputEvent::PointerMotion { position } => {
                                    pointer = position;
                                    let shape = app.shape_at(position, &view);
                                    if shape != app.cursor {
                                        app.cursor = shape;
                                        window.set_cursor(shape);
                                    }
                                }
                                InputEvent::PointerButton {
                                    button: risco::PointerButton::LEFT,
                                    pressed: true,
                                } if inside(view.button, pointer) => {
                                    clipboard.copy(&app.text);
                                }
                                InputEvent::Key { key, pressed } => match key {
                                    Key::LEFT_CONTROL => app.control = pressed,
                                    Key::RIGHT_CONTROL => app.control = pressed,
                                    Key::C if app.control && pressed => clipboard.copy(&app.text),
                                    Key::V if app.control && pressed => {
                                        if let Some(pasted) = clipboard.paste() {
                                            app.text = pasted;
                                        }
                                    }
                                    Key::BACKSPACE if pressed => app.backspace(),
                                    _ => {}
                                },
                                InputEvent::Text(scalar) => app.insert(scalar),
                                InputEvent::Reset => app.control = false,
                                _ => {}
                            }
                        }
                        scene.reset();
                        app.draw(&mut scene, size, scale)?;
                        renderer.present(&scene.composition())?;
                    }
                }
            }
            clipboard.destroy_all();
            Ok(())
        },
    )
}

/// Clipboard owner living outside the core, built from the
/// borrowed native handle. Every call runs on the window thread.
struct Clipboard {
    #[cfg(target_os = "linux")]
    inner: wayland::WlClipboard,
    #[cfg(target_os = "windows")]
    inner: win32::WinClipboard,
}

impl Clipboard {
    fn new(handle: NativeHandle<'_>) -> Self {
        #[cfg(target_os = "linux")]
        {
            let NativeHandle::Wayland { display, .. } = handle;
            Self {
                inner: wayland::WlClipboard::new(display),
            }
        }
        #[cfg(target_os = "windows")]
        {
            let NativeHandle::Win32 { hwnd, .. } = handle;
            Self {
                inner: win32::WinClipboard { hwnd },
            }
        }
    }

    fn copy(&mut self, text: &str) {
        #[cfg(target_os = "linux")]
        self.inner.copy(text);
        #[cfg(target_os = "windows")]
        self.inner.copy(text);
    }

    fn paste(&mut self) -> Option<String> {
        #[cfg(target_os = "linux")]
        {
            self.inner.paste()
        }
        #[cfg(target_os = "windows")]
        {
            self.inner.paste()
        }
    }

    fn destroy_all(&mut self) {
        #[cfg(target_os = "linux")]
        self.inner.destroy_all();
        #[cfg(target_os = "windows")]
        self.inner.destroy_all();
    }
}

#[cfg(target_os = "linux")]
mod wayland {
    use std::{
        cell::RefCell,
        ffi::{CStr, CString, c_char, c_void},
        ptr::{null, null_mut},
        rc::Rc,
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

    // SAFETY: Protocol descriptors here reference only immutable
    // static data, as in the core backend.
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
        fd: i32,
    }

    const fn msg(name: &'static CStr, signature: &'static CStr) -> Message {
        Message {
            name: name.as_ptr(),
            signature: signature.as_ptr(),
            types: [null(); 4].as_ptr(),
        }
    }

    const DESTROY: Message = msg(c"destroy", c"");

    static SOURCE: Interface = interface(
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
    static SOURCE_TYPES: [&Interface; 1] = [&SOURCE];
    static OFFER: Interface = interface(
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
    static OFFER_TYPES: [&Interface; 1] = [&OFFER];
    static DEVICE: Interface = interface(
        c"wl_data_device",
        &[
            msg(c"start_drag", c"oous"),
            Message {
                types: SOURCE_TYPES.as_ptr().cast(),
                ..msg(c"set_selection", c"ou")
            },
            msg(c"release", c""),
        ],
        &[
            Message {
                types: OFFER_TYPES.as_ptr().cast(),
                ..msg(c"data_offer", c"n")
            },
            msg(c"enter", c"uoffo"),
            msg(c"leave", c""),
            msg(c"motion", c"uff"),
            msg(c"drop", c""),
            msg(c"selection", c"o"),
        ],
    );
    static DEVICE_TYPES: [&Interface; 2] = [&DEVICE, unsafe { &wl_seat_interface }];
    static MANAGER: Interface = interface(
        c"wl_data_device_manager",
        &[
            Message {
                types: SOURCE_TYPES.as_ptr().cast(),
                ..msg(c"create_data_source", c"n")
            },
            Message {
                types: DEVICE_TYPES.as_ptr().cast(),
                ..msg(c"get_data_device", c"no")
            },
            msg(c"release", c""),
        ],
        &[],
    );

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

    #[repr(C)]
    struct PollFd {
        fd: i32,
        events: i16,
        revents: i16,
    }

    #[link(name = "wayland-client")]
    unsafe extern "C" {
        static wl_registry_interface: Interface;
        static wl_seat_interface: Interface;
        static wl_keyboard_interface: Interface;
        static wl_pointer_interface: Interface;
        fn wl_display_roundtrip(display: Ptr) -> i32;
        fn wl_proxy_destroy(proxy: Ptr);
        fn wl_proxy_add_dispatcher(
            proxy: Ptr,
            cb: Dispatch,
            state: *const c_void,
            data: Ptr,
        ) -> i32;
        fn wl_proxy_marshal_flags(
            proxy: Ptr,
            op: u32,
            iface: *const Interface,
            version: u32,
            flags: u32,
            ...
        ) -> Ptr;
        fn pipe(fds: *mut i32) -> i32;
        fn read(fd: i32, buffer: *mut c_void, count: usize) -> isize;
        fn write(fd: i32, buffer: *const c_void, count: usize) -> isize;
        fn close(fd: i32) -> i32;
        fn poll(fds: *mut PollFd, count: usize, timeout_ms: i32) -> i32;
        fn fcntl(fd: i32, cmd: i32, ...) -> i32;
    }

    const TEXT_MIME: &CStr = c"text/plain;charset=utf-8";
    const ACCEPTED_MIMES: [&CStr; 3] = [TEXT_MIME, c"text/plain", c"UTF8_STRING"];
    const F_GETFL: i32 = 3;
    const F_SETFL: i32 = 4;
    const O_NONBLOCK: i32 = 0o4000;
    const POLLIN: i16 = 1;

    struct WlInner {
        display: Ptr,
        registry: Ptr,
        seat: Ptr,
        keyboard: Ptr,
        pointer: Ptr,
        manager: Ptr,
        manager_version: u32,
        device: Ptr,
        source: Ptr,
        offer: Ptr,
        serial: u32,
        paste_mime: Option<String>,
        payload: String,
        pending_write: Option<(i32, usize)>,
    }

    /// Clipboard state lives behind a `RefCell` because paste
    /// roundtrips the display, which re-enters the dispatcher
    /// while no borrow is held.
    pub struct WlClipboard {
        inner: Rc<RefCell<WlInner>>,
    }

    impl WlClipboard {
        pub fn new(display: Ptr) -> Self {
            let inner = Rc::new(RefCell::new(WlInner {
                display,
                registry: null_mut(),
                seat: null_mut(),
                keyboard: null_mut(),
                pointer: null_mut(),
                manager: null_mut(),
                manager_version: 1,
                device: null_mut(),
                source: null_mut(),
                offer: null_mut(),
                serial: 0,
                paste_mime: None,
                payload: String::new(),
                pending_write: None,
            }));
            let this = Self { inner };
            let data = this.data();
            let mut inner = this.inner.borrow_mut();
            // SAFETY: The display comes from the borrowed handle and
            // the registry proxy belongs to this connection.
            unsafe {
                let registry = wl_proxy_marshal_flags(
                    display,
                    1,
                    &wl_registry_interface,
                    1,
                    0,
                    null_mut::<c_void>(),
                );
                inner.registry = registry;
                watch(registry, data);
                inner.maybe_device(data);
            }
            drop(inner);
            this
        }

        fn data(&self) -> *const c_void {
            Rc::as_ptr(&self.inner).cast::<c_void>()
        }

        pub fn copy(&self, text: &str) {
            let mut inner = self.inner.borrow_mut();
            if inner.manager.is_null() || inner.device.is_null() || inner.serial == 0 {
                return;
            }
            inner.payload.clear();
            inner.payload.push_str(text);
            let version = inner.manager_version;
            let data = self.data();
            // SAFETY: The manager, device and new source belong to
            // this connection on the window thread. Marshaling only
            // queues requests, so no dispatch re-enters here.
            unsafe {
                if !inner.source.is_null() {
                    wl_proxy_destroy(inner.source);
                    inner.source = null_mut();
                }
                let source = wl_proxy_marshal_flags(
                    inner.manager,
                    0,
                    &SOURCE,
                    version,
                    0,
                    null_mut::<c_void>(),
                );
                inner.source = source;
                watch(source, data);
                // No set_actions here. The protocol restricts that
                // request to drag-and-drop sources, and this source
                // owns the clipboard selection instead. Like the
                // set_selection below, offer constructs nothing, so
                // its interface argument stays null.
                wl_proxy_marshal_flags(source, 0, null(), version, 0, TEXT_MIME.as_ptr());
                wl_proxy_marshal_flags(inner.device, 1, null(), version, 0, source, inner.serial);
            }
        }

        pub fn paste(&self) -> Option<String> {
            let (display, offer, mime) = {
                let inner = self.inner.borrow();
                if inner.offer.is_null() {
                    return None;
                }
                (inner.display, inner.offer, inner.paste_mime.clone()?)
            };
            let mime = CString::new(mime).ok()?;
            let mut fds = [0i32; 2];
            // SAFETY: pipe writes two descriptors into owned storage.
            if unsafe { pipe(fds.as_mut_ptr()) } != 0 {
                return None;
            }
            // SAFETY: The offer belongs to this connection. The
            // borrow drops before the roundtrip, which flushes the
            // receive request and dispatches the owner's send. The
            // owner writes to the pipe and closes its end.
            unsafe {
                {
                    let inner = self.inner.borrow();
                    wl_proxy_marshal_flags(
                        offer,
                        1,
                        null(),
                        inner.manager_version,
                        0,
                        mime.as_ptr(),
                        fds[1],
                    );
                }
                close(fds[1]);
                if wl_display_roundtrip(display) < 0 {
                    close(fds[0]);
                    return None;
                }
            }
            let text = self.read_paste_pipe(fds[0]);
            // SAFETY: fds[0] is the open pipe read end.
            unsafe { close(fds[0]) };
            // The offer stays for a repeated paste of the same
            // selection. The next selection event replaces it.
            String::from_utf8(text).ok()
        }

        /// Read one paste reply while flushing any partial write
        /// of our own payload. A paste of our own selection larger
        /// than the pipe fills the pipe during the roundtrip, so
        /// the send handler writes only what fits and stores the
        /// rest here. Draining the read end and writing the rest
        /// alternate until the owner closes its end, with a one
        /// second idle gap as the bound for a silent owner.
        fn read_paste_pipe(&self, fd: i32) -> Vec<u8> {
            let mut bytes = Vec::new();
            // SAFETY: fcntl reads and sets this descriptor's flags.
            unsafe {
                let flags = fcntl(fd, F_GETFL);
                if flags >= 0 {
                    fcntl(fd, F_SETFL, flags | O_NONBLOCK);
                }
            }
            let mut eof = false;
            let mut idle_polls = 0u32;
            while !eof {
                let mut progressed = false;
                {
                    let mut inner = self.inner.borrow_mut();
                    if let Some((write_fd, offset)) = inner.pending_write {
                        let left = &inner.payload[offset..];
                        // SAFETY: write_fd is the open send end and
                        // left is the unwritten payload suffix.
                        let written = unsafe { write(write_fd, left.as_ptr().cast(), left.len()) };
                        if written > 0 {
                            progressed = true;
                            let next = offset + written as usize;
                            if next >= inner.payload.len() {
                                // SAFETY: write_fd closes exactly once here.
                                unsafe { close(write_fd) };
                                inner.pending_write = None;
                            } else if let Some(pending) = &mut inner.pending_write {
                                pending.1 = next;
                            }
                        }
                    }
                }
                let mut pfd = PollFd {
                    fd,
                    events: POLLIN,
                    revents: 0,
                };
                // SAFETY: pfd is owned storage the kernel fills.
                let ready = unsafe { poll(&mut pfd, 1, 10) };
                if ready > 0 && pfd.revents & POLLIN != 0 {
                    loop {
                        let mut chunk = [0u8; 256];
                        // SAFETY: chunk is owned writable storage.
                        let read_now = unsafe { read(fd, chunk.as_mut_ptr().cast(), chunk.len()) };
                        match read_now {
                            1.. => {
                                progressed = true;
                                bytes.extend_from_slice(&chunk[..read_now as usize]);
                            }
                            0 => {
                                eof = true;
                                break;
                            }
                            _ => break,
                        }
                    }
                }
                let pending = self.inner.borrow().pending_write.is_some();
                if eof && !pending {
                    break;
                }
                if progressed {
                    idle_polls = 0;
                } else {
                    idle_polls += 1;
                    if idle_polls >= 100 {
                        break;
                    }
                }
            }
            if let Some((write_fd, _)) = self.inner.borrow_mut().pending_write.take() {
                // SAFETY: write_fd is still open on this exit path.
                unsafe { close(write_fd) };
            }
            bytes
        }

        pub fn destroy_all(&self) {
            let mut inner = self.inner.borrow_mut();
            if let Some((write_fd, _)) = inner.pending_write.take() {
                // SAFETY: write_fd is still open on this path.
                unsafe { close(write_fd) };
            }
            let proxies = [
                std::mem::replace(&mut inner.source, null_mut()),
                std::mem::replace(&mut inner.offer, null_mut()),
                std::mem::replace(&mut inner.device, null_mut()),
                std::mem::replace(&mut inner.keyboard, null_mut()),
                std::mem::replace(&mut inner.pointer, null_mut()),
                std::mem::replace(&mut inner.seat, null_mut()),
                std::mem::replace(&mut inner.manager, null_mut()),
                std::mem::replace(&mut inner.registry, null_mut()),
            ];
            for proxy in proxies {
                if !proxy.is_null() {
                    // SAFETY: Every proxy here was created by this
                    // clipboard on the display from the handle.
                    unsafe { wl_proxy_destroy(proxy) };
                }
            }
            inner.paste_mime = None;
        }
    }

    impl Drop for WlClipboard {
        fn drop(&mut self) {
            self.destroy_all();
        }
    }

    impl WlInner {
        fn clear_offer(&mut self) {
            if !self.offer.is_null() {
                // SAFETY: The offer belongs to this connection.
                unsafe { wl_proxy_destroy(self.offer) };
                self.offer = null_mut();
            }
            self.paste_mime = None;
        }

        fn maybe_device(&mut self, data: *const c_void) {
            if !self.device.is_null() || self.manager.is_null() || self.seat.is_null() {
                return;
            }
            // SAFETY: The manager and seat belong to this connection.
            unsafe {
                let device = wl_proxy_marshal_flags(
                    self.manager,
                    1,
                    &DEVICE,
                    self.manager_version,
                    0,
                    null_mut::<c_void>(),
                    self.seat,
                );
                self.device = device;
                watch(device, data);
            }
        }
    }

    // SAFETY: Every proxy passed here belongs to the clipboard's
    // connection, and the cell outlives every watched proxy.
    unsafe fn watch(proxy: Ptr, data: *const c_void) {
        if !proxy.is_null() {
            // SAFETY: The caller contract covers the proxy and data.
            unsafe { wl_proxy_add_dispatcher(proxy, dispatch, data, null_mut()) };
        }
    }

    // SAFETY: libwayland passes argument arrays matching the wire
    // signature of each event handled below, and the state pointer
    // is the clipboard cell for every watched proxy.
    unsafe extern "C" fn dispatch(
        data: *const c_void,
        object: Ptr,
        op: u32,
        _: *const Message,
        args: *const Argument,
    ) -> i32 {
        // SAFETY: The caller contract covers the data pointer. The
        // cell stays alive in the clipboard the loop owns, and no
        // borrow is held across a nested dispatch.
        let cell = unsafe { &*data.cast_mut().cast::<RefCell<WlInner>>() };
        let mut clip = cell.borrow_mut();
        unsafe {
            if object == clip.registry {
                if op == 0 {
                    let name = CStr::from_ptr((*args.add(1)).string).to_bytes();
                    let global = (*args).uint;
                    let advertised = (*args.add(2)).uint;
                    let version = if name == b"wl_data_device_manager" {
                        advertised.clamp(1, 3)
                    } else {
                        1
                    };
                    let (slot, iface) = match name {
                        b"wl_seat" => (&mut clip.seat, &wl_seat_interface),
                        b"wl_data_device_manager" => (&mut clip.manager, &MANAGER),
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
                        watch(proxy, data);
                        if name == b"wl_data_device_manager" {
                            clip.manager_version = version;
                        }
                        clip.maybe_device(data);
                    }
                }
            } else if object == clip.seat {
                if op == 0 {
                    let capabilities = (*args).uint;
                    if capabilities & 1 != 0 && clip.pointer.is_null() {
                        let pointer = wl_proxy_marshal_flags(
                            object,
                            0,
                            &wl_pointer_interface,
                            1,
                            0,
                            null_mut::<c_void>(),
                        );
                        clip.pointer = pointer;
                        watch(pointer, data);
                    }
                    if capabilities & 2 != 0 && clip.keyboard.is_null() {
                        let keyboard = wl_proxy_marshal_flags(
                            object,
                            1,
                            &wl_keyboard_interface,
                            1,
                            0,
                            null_mut::<c_void>(),
                        );
                        clip.keyboard = keyboard;
                        watch(keyboard, data);
                    }
                }
            } else if object == clip.keyboard {
                // Opcode 1 is enter and opcode 3 is key. Both carry
                // their serial first. Opcode 0 is the keymap, whose
                // first argument is a format, not a serial.
                if op == 1 || op == 3 {
                    clip.serial = (*args).uint;
                }
            } else if !clip.pointer.is_null() && object == clip.pointer {
                if op == 3 {
                    // Button serial first, timestamp second.
                    clip.serial = (*args).uint;
                }
            } else if object == clip.device {
                match op {
                    0 => {
                        clip.clear_offer();
                        clip.offer = (*args).object;
                        watch(clip.offer, data);
                    }
                    5 => {
                        let offered = (*args).object;
                        if offered.is_null() {
                            clip.clear_offer();
                        } else if offered != clip.offer {
                            clip.clear_offer();
                            clip.offer = offered;
                            watch(clip.offer, data);
                        }
                    }
                    _ => {}
                }
            } else if !clip.offer.is_null() && object == clip.offer {
                if op == 0 {
                    // An unsupported mime listed after a supported
                    // one must not erase it. Only replacing or
                    // removing the offer clears the kept mime.
                    let mime = (*args).string;
                    if !mime.is_null() {
                        let text = CStr::from_ptr(mime);
                        if let Some(accepted) = ACCEPTED_MIMES
                            .iter()
                            .find(|accepted| accepted.to_bytes() == text.to_bytes())
                        {
                            clip.paste_mime = Some(accepted.to_string_lossy().into_owned());
                        }
                    }
                }
            } else if !clip.source.is_null() && object == clip.source {
                match op {
                    1 => {
                        // Write only what fits without blocking.
                        // A payload larger than the pipe would
                        // deadlock against a paste that waits for
                        // this dispatch to return before draining.
                        // The rest stays pending for the paste loop.
                        let fd = (*args.add(1)).fd;
                        let flags = fcntl(fd, F_GETFL);
                        if flags >= 0 {
                            fcntl(fd, F_SETFL, flags | O_NONBLOCK);
                        }
                        let mut offset = 0usize;
                        loop {
                            let left = &clip.payload.as_bytes()[offset..];
                            if left.is_empty() {
                                close(fd);
                                clip.pending_write = None;
                                break;
                            }
                            let written = write(fd, left.as_ptr().cast(), left.len());
                            if written <= 0 {
                                clip.pending_write = Some((fd, offset));
                                break;
                            }
                            offset += written as usize;
                        }
                    }
                    2 => {
                        let source = std::mem::replace(&mut clip.source, null_mut());
                        wl_proxy_destroy(source);
                    }
                    _ => {}
                }
            }
        }
        0
    }
}

#[cfg(target_os = "windows")]
mod win32 {
    use std::ffi::c_void;

    type Handle = *mut c_void;
    const CF_UNICODETEXT: u32 = 13;
    const GMEM_MOVEABLE: u32 = 0x0002;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn OpenClipboard(owner: Handle) -> i32;
        fn CloseClipboard() -> i32;
        fn EmptyClipboard() -> i32;
        fn SetClipboardData(format: u32, data: Handle) -> Handle;
        fn GetClipboardData(format: u32) -> Handle;
        fn IsClipboardFormatAvailable(format: u32) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalAlloc(flags: u32, bytes: usize) -> Handle;
        fn GlobalLock(data: Handle) -> *mut u8;
        fn GlobalUnlock(data: Handle) -> i32;
        fn GlobalFree(data: Handle) -> Handle;
        fn GlobalSize(data: Handle) -> usize;
    }

    pub struct WinClipboard {
        pub hwnd: Handle,
    }

    impl WinClipboard {
        pub fn copy(&mut self, text: &str) {
            let units: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
            // SAFETY: Every call below takes documented values. The
            // allocation is filled before the clipboard opens, so a
            // failure here leaves the previous contents in place.
            // After SetClipboardData takes ownership, failure frees
            // the block again.
            unsafe {
                let data = GlobalAlloc(GMEM_MOVEABLE, units.len() * 2);
                if data.is_null() {
                    return;
                }
                let locked = GlobalLock(data);
                if locked.is_null() {
                    GlobalFree(data);
                    return;
                }
                let target = std::slice::from_raw_parts_mut(locked.cast::<u16>(), units.len());
                target.copy_from_slice(&units);
                GlobalUnlock(data);
                if OpenClipboard(self.hwnd) == 0 {
                    GlobalFree(data);
                    return;
                }
                // Zero is also the success return when the clipboard
                // held nothing, so only the SetClipboardData result
                // decides failure.
                EmptyClipboard();
                if SetClipboardData(CF_UNICODETEXT, data).is_null() {
                    GlobalFree(data);
                }
                CloseClipboard();
            }
        }

        pub fn paste(&mut self) -> Option<String> {
            // SAFETY: Every call below takes documented values, and
            // the lock is released before the clipboard closes.
            unsafe {
                if OpenClipboard(self.hwnd) == 0 {
                    return None;
                }
                if IsClipboardFormatAvailable(CF_UNICODETEXT) == 0 {
                    CloseClipboard();
                    return None;
                }
                let data = GetClipboardData(CF_UNICODETEXT);
                if data.is_null() {
                    CloseClipboard();
                    return None;
                }
                let size = GlobalSize(data);
                let locked = GlobalLock(data);
                if locked.is_null() {
                    CloseClipboard();
                    return None;
                }
                let count = size / 2;
                let words = std::slice::from_raw_parts(locked.cast::<u16>(), count);
                let end = words.iter().position(|&unit| unit == 0).unwrap_or(count);
                let text = String::from_utf16(&words[..end]).ok();
                GlobalUnlock(data);
                CloseClipboard();
                text
            }
        }

        pub fn destroy_all(&mut self) {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_backspace_and_paste_replacement() {
        let mut app = App::default();
        for scalar in "hé".chars() {
            app.insert(scalar);
        }
        assert_eq!(app.text, "hé");
        app.backspace();
        assert_eq!(app.text, "h");
        app.text = "clip".to_owned();
        app.backspace();
        assert_eq!(app.text, "cli");
    }

    #[test]
    fn hit_test_follows_the_scaled_layout() {
        let app = App::default();
        let view = layout([640., 360.], 2.);
        assert_eq!(
            app.shape_at([view.field[0] + 1., view.field[1] + 1.], &view),
            CursorShape::Text
        );
        assert_eq!(
            app.shape_at([view.button[0] + 1., view.button[1] + 1.], &view),
            CursorShape::Pointer
        );
        assert_eq!(app.shape_at([0., 0.], &view), CursorShape::Default);
    }
}
