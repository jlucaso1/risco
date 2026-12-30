use super::*;
use crate::platform::{PointerAxis, apple_keys::evdev};

pub(super) fn held_positions() -> impl Iterator<Item = u32> {
    use std::ffi::{c_char, c_void};
    type KeyState = unsafe extern "C" fn(i32, u16) -> bool;
    unsafe extern "C" {
        fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
    }
    // Darwin's RTLD_DEFAULT searches AppKit's loaded frameworks.
    // Cocotron has no session key snapshot. Modifier flags still work.
    // SAFETY: This symbol has the CGEventSourceKeyState signature and
    // remains loaded for the lifetime of the application.
    let key_state = unsafe {
        let ptr = dlsym((-2isize) as *mut c_void, c"CGEventSourceKeyState".as_ptr());
        (!ptr.is_null()).then(|| std::mem::transmute::<*mut c_void, KeyState>(ptr))
    };
    (0..128u16)
        .filter(move |k| {
            !(54..=63).contains(k)
                && key_state.is_some_and(|query| {
                    // SAFETY: Zero selects the combined session and k is a virtual key code.
                    unsafe { query(0, *k) }
                })
        })
        .map(evdev)
}

pub(super) enum Drag {
    Pressed {
        event: Owned,
        button: u32,
    },
    Moving(u32),
    Resize {
        button: u32,
        frame: Rect,
        origin: Point,
        edge: ResizeEdge,
    },
}

impl Drag {
    fn button(&self) -> u32 {
        match *self {
            Self::Pressed { button, .. } | Self::Moving(button) | Self::Resize { button, .. } => {
                button
            }
        }
    }
}

fn move_pending(input: &mut InputTracker, button: u32, pressed: usize) -> bool {
    let code = 0x110 + button;
    if pressed & (1 << button) == 0 {
        input.release_button(code);
        return false;
    }
    input.held_buttons().contains(code)
}

fn screen_point(window: Id, event: Id) -> Point {
    let point = send!(event,c"locationInWindow";Point);
    send!(window,c"convertPointToScreen:",Point=>point;Point)
}

impl Connection {
    pub(super) fn track(&self) -> DrawResult {
        let tracking = Owned::new(
            send!(alloc(c"NSTrackingArea"),c"initWithRect:options:owner:userInfo:", Rect=>Rect::default(), usize=>0x283,Id=>self.view.0,Id=>NIL;Id),
        )?;
        send!(self.view.0,c"addTrackingArea:",Id=>tracking.0);
        Ok(())
    }

    pub(super) fn input(&self, event: Id, kind: usize) {
        if matches!(kind, 6 | 7 | 27) && self.resize_motion(event) {
            return;
        }
        let mut input = self.state.input.borrow_mut();
        #[cfg(feature = "gestures")]
        if matches!(kind, 18 | 22 | 30 | 31) {
            use crate::platform::{Gesture, GesturePhase};
            let phase = send!(event,c"phase";usize);
            let momentum = kind == 22 && send!(event,c"momentumPhase";usize) != 0;
            let phase = if momentum {
                GesturePhase::Momentum
            } else if phase & 16 != 0 {
                GesturePhase::Cancel
            } else if phase & 8 != 0 {
                GesturePhase::End
            } else if phase & 1 != 0 {
                GesturePhase::Begin
            } else {
                GesturePhase::Update
            };
            let gesture = match kind {
                18 => Gesture::Pinch {
                    scale: 1.,
                    rotation: -send!(event,c"rotation";f32).to_radians(),
                    delta: [0.; 2],
                },
                30 => Gesture::Pinch {
                    scale: 1. + send!(event,c"magnification";f64) as f32,
                    rotation: 0.,
                    delta: [0.; 2],
                },
                31 => Gesture::Swipe {
                    delta: [
                        send!(event,c"deltaX";f64) as f32,
                        -send!(event,c"deltaY";f64) as f32,
                    ],
                },
                _ => Gesture::Scroll,
            };
            input.queue(InputEvent::Gesture { phase, gesture });
        }
        match kind {
            10..=12 => {
                let key = send!(event,c"keyCode";u16);
                let code = evdev(key);
                let flags = send!(event,c"modifierFlags";usize);
                let pressed = match kind {
                    12 => crate::platform::apple_keys::modifier(key, flags, input.key_down(code)),
                    10 => true,
                    _ => false,
                };
                if pressed {
                    if kind == 12 || !yes(event, c"isARepeat") {
                        input.press_key_event(code);
                    }
                    if kind == 10 && flags & ((1 << 20) | (1 << 18)) == 0 {
                        #[cfg(feature = "ime")]
                        if input.ime.is_some() {
                            return;
                        }
                        let text = send!(event,c"characters";Id);
                        with_text(text, |chars| {
                            for ch in chars
                                .chars()
                                .filter(|c| !('\u{f700}'..='\u{f8ff}').contains(c))
                            {
                                input.queue_text(ch);
                            }
                        });
                    }
                } else {
                    input.release_key(code);
                }
            }
            9 if input.held_buttons().codes().is_empty() => {
                input.lose_pointer();
            }
            1..=8 | 22 | 25..=27 => {
                let (position, inside) =
                    self.content_position(send!(event,c"locationInWindow";Point));
                if !inside && !matches!(kind, 6 | 7 | 27) {
                    if matches!(kind, 2 | 4 | 26) {
                        self.release_button(&mut input, send!(event,c"buttonNumber";isize));
                    }
                    if input.held_buttons().codes().is_empty() {
                        input.lose_pointer();
                    }
                    return;
                }
                if !input.pointer_focused() {
                    input.enter_pointer(position);
                } else {
                    input.queue(InputEvent::PointerMotion { position });
                }
                match kind {
                    1 | 3 | 25 => {
                        let number = send!(event,c"buttonNumber";isize);
                        if (0..=31).contains(&number) {
                            let button = number as u32;
                            if matches!(*self.drag.borrow(), None | Some(Drag::Pressed { .. })) {
                                *self.drag.borrow_mut() = Owned::new(send!(event,c"retain";Id))
                                    .ok()
                                    .map(|event| Drag::Pressed { event, button });
                            }
                            input.press_button_event(0x110 + button);
                        }
                    }
                    2 | 4 | 26 => {
                        self.release_button(&mut input, send!(event,c"buttonNumber";isize))
                    }
                    22 => {
                        let unit = if yes(event, c"hasPreciseScrollingDeltas") {
                            self.buffer_scale()
                        } else {
                            15. * self.buffer_scale()
                        };
                        for (axis, delta) in [
                            (PointerAxis::HORIZONTAL, send!(event,c"scrollingDeltaX";f64)),
                            (PointerAxis::VERTICAL, send!(event,c"scrollingDeltaY";f64)),
                        ] {
                            if delta != 0. {
                                input.queue(InputEvent::PointerAxis {
                                    axis,
                                    value: -(delta as f32) * unit,
                                });
                            }
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    pub fn set_cursor(&self, shape: CursorShape) {
        use CursorShape::*;
        let _pool = Pool::new();
        let class = get(c"NSCursor");
        let hide = shape == Hidden;
        if self.hidden.replace(hide) != hide {
            if hide {
                send!(class, c"hide");
            } else {
                send!(class, c"unhide");
            }
        }
        let name = match shape {
            Default | Hidden => c"arrowCursor",
            Pointer => c"pointingHandCursor",
            Text => c"IBeamCursor",
            Move => c"openHandCursor",
            ResizeEw => c"resizeLeftRightCursor",
            ResizeNs => c"resizeUpDownCursor",
            ResizeNesw | ResizeNwse => c"crosshairCursor",
        };
        let cursor = send!(class,name;Id);
        send!(cursor, c"set");
    }
    fn content_position(&self, point: Point) -> ([f32; 2], bool) {
        let p = send!(self.view.0,c"convertPoint:fromView:",Point=>point,Id=>NIL;Point);
        let y = if yes(self.view.0, c"isFlipped") {
            p.y
        } else {
            rect(self.view.0, c"bounds").size.height - p.y
        };
        let [width, height] = self.logical_size().map(f64::from);
        let inside = (0.0..width).contains(&p.x) && (0.0..height).contains(&y);
        let scale = self.buffer_scale();
        ([p.x as f32 * scale, y as f32 * scale], inside)
    }

    fn release_button(&self, input: &mut InputTracker, number: isize) {
        if !(0..=31).contains(&number) {
            return;
        }
        let button = number as u32;
        input.release_button(0x110 + button);
        if self
            .drag
            .borrow()
            .as_ref()
            .is_some_and(|drag| drag.button() == button)
        {
            self.drag.take();
        }
    }

    fn take_press(&self) -> DrawResult<(Owned, u32)> {
        match self.drag.take() {
            Some(Drag::Pressed { event, button }) => {
                if self
                    .state
                    .input
                    .borrow()
                    .held_buttons()
                    .contains(0x110 + button)
                {
                    Ok((event, button))
                } else {
                    Err(Error::InvalidWindow)
                }
            }
            other => {
                self.drag.replace(other);
                Err(Error::InvalidWindow)
            }
        }
    }

    pub fn start_drag(&self) -> DrawResult {
        let (event, button) = self.take_press()?;
        self.drag.replace(Some(Drag::Moving(button)));
        send!(self.window.0,c"performWindowDragWithEvent:",Id=>event.0);
        Ok(())
    }

    // WindowServer takes over the drag asynchronously and may consume mouse-up.
    pub(super) fn sync_move(&self) -> bool {
        let Some(Drag::Moving(button)) = *self.drag.borrow() else {
            return false;
        };
        let pressed = send!(get(c"NSEvent"),c"pressedMouseButtons";usize);
        let mut input = self.state.input.borrow_mut();
        if move_pending(&mut input, button, pressed) {
            return true;
        }
        let point = send!(self.window.0,c"mouseLocationOutsideOfEventStream";Point);
        if input.held_buttons().codes().is_empty() && !self.content_position(point).1 {
            input.lose_pointer();
        }
        self.drag.take();
        false
    }

    pub fn start_resize(&self, edge: ResizeEdge) -> DrawResult {
        if self.fullscreen() || send!(self.window.0,c"styleMask";usize) & 8 == 0 {
            return Err(Error::InvalidWindow);
        }
        let (event, button) = self.take_press()?;
        let frame = rect(self.window.0, c"frame");
        let origin = screen_point(self.window.0, event.0);
        self.drag.replace(Some(Drag::Resize {
            button,
            frame,
            origin,
            edge,
        }));
        Ok(())
    }
    fn resize_motion(&self, event: Id) -> bool {
        use ResizeEdge::*;
        let Some(Drag::Resize {
            mut frame,
            origin,
            edge,
            ..
        }) = *self.drag.borrow()
        else {
            return false;
        };
        let current = screen_point(self.window.0, event);
        let actual = rect(self.window.0, c"frame");
        let content = rect(self.view.0, c"bounds").size;
        let chrome = [
            actual.size.width - content.width,
            actual.size.height - content.height,
        ];
        let clamp = |axis: usize, value: f64| {
            let minimum = self.state.min_size.get()[axis].max(1);
            let maximum = self.state.max_size.get()[axis];
            (value - chrome[axis]).clamp(
                f64::from(minimum),
                if maximum == 0 {
                    f64::INFINITY
                } else {
                    f64::from(maximum)
                },
            ) + chrome[axis]
        };
        let dx = current.x - origin.x;
        let dy = current.y - origin.y;
        let left = matches!(edge, Left | TopLeft | BottomLeft);
        if left || matches!(edge, Right | TopRight | BottomRight) {
            let width = clamp(0, frame.size.width + if left { -dx } else { dx });
            if left {
                frame.origin.x += frame.size.width - width;
            }
            frame.size.width = width;
        }
        let bottom = matches!(edge, Bottom | BottomLeft | BottomRight);
        if bottom || matches!(edge, Top | TopLeft | TopRight) {
            let height = clamp(1, frame.size.height + if bottom { -dy } else { dy });
            if bottom {
                frame.origin.y += frame.size.height - height;
            }
            frame.size.height = height;
        }
        send!(self.window.0,c"setFrame:display:",Rect=>frame,ObjBool=>YES);
        true
    }
    pub fn show_window_menu(&self, position: [f32; 2]) -> DrawResult {
        if !position.iter().all(|n| n.is_finite()) {
            return Err(Error::InvalidWindow);
        }
        let menu = send!(self.app,c"windowsMenu";Id);
        if menu == NIL {
            return Err(Error::InvalidWindow);
        }
        let [x, y] = position.map(|v| f64::from(v / self.buffer_scale()));
        let point = Point {
            x,
            y: if yes(self.view.0, c"isFlipped") {
                y
            } else {
                rect(self.view.0, c"bounds").size.height - y
            },
        };
        send!(menu,c"popUpMenuPositioningItem:atLocation:inView:",Id=>NIL,Point=>point,Id=>self.view.0;ObjBool);
        Ok(())
    }
}

#[cfg(feature = "clipboard")]
impl Connection {
    pub fn set_clipboard_text(&self, text: &str) -> DrawResult {
        crate::platform::clipboard::check_set_text(text)?;
        let _pool = Pool::new();
        let value = send!(get(c"NSData"),c"dataWithBytes:length:",*const u8=>text.as_ptr(),usize=>text.len();Id);
        Self::publish(value, c"public.utf8-plain-text")
    }

    fn publish(data: Id, mime: &CStr) -> DrawResult {
        if data == NIL {
            return Err(Error::Clipboard);
        }
        let board = send!(get(c"NSPasteboard"),c"generalPasteboard";Id);
        send!(board,c"clearContents";isize);
        if send!(board,c"setData:forType:",Id=>data,Id=>string(mime);ObjBool) == NO {
            return Err(Error::Clipboard);
        }
        Ok(())
    }

    pub fn clipboard_text(&self, out: &mut String) -> DrawResult<bool> {
        let _pool = Pool::new();
        let board = send!(get(c"NSPasteboard"),c"generalPasteboard";Id);
        let data = send!(board,c"dataForType:",Id=>string(c"public.utf8-plain-text");Id);
        if data == NIL {
            return Ok(false);
        }
        let len = send!(data,c"length";usize);
        crate::platform::clipboard::check_payload(len)?;
        let ptr = send!(data,c"bytes";*const u8);
        let bytes = if len == 0 {
            &[][..]
        } else {
            if ptr.is_null() {
                return Err(Error::Clipboard);
            }
            // SAFETY: The immutable NSData retains its bytes through this
            // pool and the size is bounded before creating the view.
            unsafe { std::slice::from_raw_parts(ptr, len) }
        };
        if bytes.contains(&0) {
            return Err(Error::Clipboard);
        }
        crate::platform::clipboard::decode_utf8_into(out, bytes)?;
        Ok(true)
    }
}

#[cfg(feature = "clipboard-image")]
impl Connection {
    pub fn set_clipboard_image(&self, image: &crate::Image) -> DrawResult {
        use crate::platform::clipboard::check_payload;
        check_payload(image.pixels().len())?;
        let _pool = Pool::new();
        let rep = bitmap_rep(image.width(), image.height(), true)?;
        let ptr = send!(rep.0,c"bitmapData";*mut u8);
        if ptr.is_null() {
            return Err(Error::Clipboard);
        }
        // SAFETY: The owned four-channel representation has the same
        // checked row stride as the packed image and no other writers.
        unsafe { std::ptr::copy_nonoverlapping(image.pixels().as_ptr(), ptr, image.pixels().len()) }
        let props = send!(get(c"NSDictionary"),c"dictionary";Id);
        let png = send!(rep.0,c"representationUsingType:properties:",usize=>4,Id=>props;Id);
        if png == NIL {
            return Err(Error::Clipboard);
        }
        check_payload(send!(png,c"length";usize))?;
        Self::publish(png, c"public.png")
    }
    pub fn clipboard_image(&self) -> DrawResult<Option<crate::Image>> {
        let _pool = Pool::new();
        let board = send!(get(c"NSPasteboard"),c"generalPasteboard";Id);
        for mime in [c"public.png", c"public.tiff"] {
            let data = send!(board,c"dataForType:",Id=>string(mime);Id);
            if data == NIL {
                continue;
            }
            let len = send!(data,c"length";usize);
            super::super::clipboard::check_payload(len)?;
            let rep = send!(get(c"NSBitmapImageRep"),c"imageRepWithData:",Id=>data;Id);
            if rep == NIL {
                return Err(Error::Clipboard);
            }
            let w = u32::try_from(send!(rep,c"pixelsWide";isize)).map_err(|_| Error::Clipboard)?;
            let h = u32::try_from(send!(rep,c"pixelsHigh";isize)).map_err(|_| Error::Clipboard)?;
            let total = crate::checked_rgba_bytes(w, h)
                .filter(|&n| n != 0)
                .ok_or(Error::Clipboard)?;
            super::super::clipboard::check_payload(total)?;
            let samples = send!(rep,c"samplesPerPixel";isize);
            if !matches!(samples, 3 | 4) || send!(rep,c"bitsPerSample";isize) != 8 {
                return Err(Error::Clipboard);
            }
            let flags = send!(rep,c"bitmapFormat";usize);
            let alpha = yes(rep, c"hasAlpha");
            if (samples == 4) != alpha {
                return Err(Error::Clipboard);
            }
            if yes(rep, c"isPlanar") || send!(rep,c"bitsPerPixel";isize) != samples * 8 {
                return Err(Error::Clipboard);
            }
            let stride =
                usize::try_from(send!(rep,c"bytesPerRow";isize)).map_err(|_| Error::Clipboard)?;
            let visible = w as usize * samples as usize;
            let extent = stride.checked_mul(h as usize).ok_or(Error::Clipboard)?;
            let ptr = send!(rep,c"bitmapData";*const u8);
            if ptr.is_null() || stride < visible || extent > isize::MAX as usize {
                return Err(Error::Clipboard);
            }
            let mut pixels = crate::try_vec_filled(total, 0u8)?;
            for (y, row) in pixels.chunks_exact_mut(w as usize * 4).enumerate() {
                // SAFETY: The nonplanar representation owns these rows through
                // the autorelease pool. Exclude uninitialized alignment padding.
                let source = unsafe { std::slice::from_raw_parts(ptr.add(y * stride), visible) };
                if alpha && flags == 2 {
                    row.copy_from_slice(source);
                    continue;
                }
                for (dst, src) in row
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .zip(source.chunks_exact(samples as usize))
                {
                    if !alpha {
                        *dst = [src[0], src[1], src[2], 255];
                        continue;
                    }
                    dst.copy_from_slice(src);
                    if flags & (1 << 9) != 0 {
                        dst.reverse();
                    }
                    if flags & 1 != 0 {
                        dst.rotate_left(1);
                    }
                    if flags & 2 == 0 {
                        *dst = crate::straight_bytes(*dst);
                    }
                }
            }
            return crate::Image::from_vec(w, h, pixels).map(Some);
        }
        Ok(None)
    }
}

#[test]
fn window_move_tracks_its_button_until_release_or_reset() {
    use crate::PointerButton;
    let mut input = InputTracker::default();
    let left = PointerButton::LEFT.0;
    input.press_button_event(left);
    assert!(move_pending(&mut input, 0, 3));
    assert!(move_pending(&mut input, 0, 1));
    assert!(!move_pending(&mut input, 0, 2));
    assert!(!input.release_button(left));
    let mut events = [InputEvent::Reset; 3];
    assert_eq!(input.drain_into(&mut events), 2);
    assert_eq!(
        events[1],
        InputEvent::PointerButton {
            button: PointerButton::LEFT,
            pressed: false,
        }
    );
    input.press_button_event(left);
    input.queue_reset();
    assert!(!move_pending(&mut input, 0, 1));
}
