use super::*;
use crate::platform::{PointerAxis, apple_keys::evdev};

pub(super) fn held_positions() -> impl Iterator<Item = u32> {
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventSourceKeyState(source: i32, code: u16) -> bool;
    }
    // SAFETY: Query each non-modifier position once when the window
    // becomes key. Device flags supply modifier sides separately.
    (0..128u16)
        .filter(|k| !(54..=63).contains(k) && unsafe { CGEventSourceKeyState(0, *k) })
        .map(evdev)
}

pub(super) enum Drag {
    Pressed(Owned),
    Resize {
        frame: Rect,
        origin: Point,
        edge: ResizeEdge,
    },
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
            9 => {
                input.lose_pointer();
            }
            1..=8 | 22 | 25..=27 => {
                let window_point = send!(event,c"locationInWindow";Point);
                let p =
                    send!(self.view.0,c"convertPoint:fromView:",Point=>window_point,Id=>NIL;Point);
                let scale = self.buffer_scale();
                let y = if yes(self.view.0, c"isFlipped") {
                    p.y
                } else {
                    rect(self.view.0, c"bounds").size.height - p.y
                };
                let [width, height] = self.logical_size().map(f64::from);
                if !(0.0..width).contains(&p.x) || !(0.0..height).contains(&y) {
                    if matches!(kind, 2 | 4 | 26) {
                        let number = send!(event,c"buttonNumber";isize);
                        if (0..=31).contains(&number) {
                            input.release_button(0x110 + number as u32);
                        }
                        self.drag.borrow_mut().take();
                    }
                    if !matches!(kind, 6 | 7 | 27) {
                        input.lose_pointer();
                        return;
                    }
                }
                let position = [p.x as f32 * scale, y as f32 * scale];
                if !input.pointer_focused() {
                    input.enter_pointer(position);
                } else {
                    input.queue(InputEvent::PointerMotion { position });
                }
                match kind {
                    1..=4 | 25 | 26 => {
                        let number = send!(event,c"buttonNumber";isize);
                        if !(0..=31).contains(&number) {
                            return;
                        }
                        let code = 0x110 + number as u32;
                        if matches!(kind, 1 | 3 | 25) {
                            *self.drag.borrow_mut() = Owned::new(send!(event,c"retain";Id))
                                .ok()
                                .map(Drag::Pressed);
                            input.press_button_event(code);
                        } else {
                            self.drag.borrow_mut().take();
                            input.release_button(code);
                        }
                    }
                    22 => {
                        let unit = if yes(event, c"hasPreciseScrollingDeltas") {
                            scale
                        } else {
                            15. * scale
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
    pub fn start_drag(&self) -> DrawResult {
        let Some(Drag::Pressed(event)) = self.drag.borrow_mut().take() else {
            return Err(Error::InvalidWindow);
        };
        let button = send!(event.0,c"buttonNumber";isize);
        send!(self.window.0,c"performWindowDragWithEvent:",Id=>event.0);
        self.state
            .input
            .borrow_mut()
            .release_button(0x110 + button as u32);
        Ok(())
    }
    pub fn start_resize(&self, edge: ResizeEdge) -> DrawResult {
        if self.fullscreen() || send!(self.window.0,c"styleMask";usize) & 8 == 0 {
            return Err(Error::InvalidWindow);
        }
        let Some(Drag::Pressed(event)) = self.drag.borrow_mut().take() else {
            return Err(Error::InvalidWindow);
        };
        let frame = rect(self.window.0, c"frame");
        let origin = screen_point(self.window.0, event.0);
        self.drag.replace(Some(Drag::Resize {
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
        send!(self.window.0,c"setFrame:display:",Rect=>frame,i8=>1);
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
        send!(menu,c"popUpMenuPositioningItem:atLocation:inView:",Id=>NIL,Point=>point,Id=>self.view.0;i8);
        Ok(())
    }
}

#[cfg(feature = "clipboard")]
impl Connection {
    pub fn set_clipboard_text(&self, text: &str) -> DrawResult {
        crate::platform::clipboard::check_set_text(text)?;
        let _pool = Pool::new();
        let board = send!(get(c"NSPasteboard"),c"generalPasteboard";Id);
        let value = Owned::new(
            send!(alloc(c"NSString"),c"initWithBytes:length:encoding:",*const u8=>text.as_ptr(),usize=>text.len(),usize=>4;Id),
        )?;
        send!(board,c"clearContents";isize);
        if send!(board,c"setString:forType:",Id=>value.0,Id=>string(c"public.utf8-plain-text");i8)
            == 0
        {
            return Err(Error::Clipboard);
        }
        Ok(())
    }
    pub fn clipboard_text(&self, out: &mut String) -> DrawResult<bool> {
        let _pool = Pool::new();
        let board = send!(get(c"NSPasteboard"),c"generalPasteboard";Id);
        let value = send!(board,c"stringForType:",Id=>string(c"public.utf8-plain-text");Id);
        if value == NIL {
            return Ok(false);
        }
        crate::platform::clipboard::check_payload(
            send!(value,c"lengthOfBytesUsingEncoding:",usize=>4;usize),
        )?;
        let text = utf8(value).ok_or(Error::Clipboard)?;
        crate::platform::clipboard::check_set_text(&text)?;
        out.clear();
        out.push_str(&text);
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
        let board = send!(get(c"NSPasteboard"),c"generalPasteboard";Id);
        send!(board,c"clearContents";isize);
        if send!(board,c"setData:forType:",Id=>png,Id=>string(c"public.png");i8) == 0 {
            return Err(Error::Clipboard);
        }
        Ok(())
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
            let mut pixels = crate::try_vec_filled(total, 0u8)?;
            for (i, p) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let mut channels = [255usize; 4];
                send!(rep,c"getPixel:atX:y:",*mut usize=>channels.as_mut_ptr(),isize=>(i%w as usize) as isize,isize=>(i/w as usize) as isize);
                *p = channels.map(|c| c as u8);
                if alpha && flags & 1 != 0 {
                    p.rotate_left(1);
                }
                if alpha && flags & 2 == 0 {
                    *p = crate::straight_bytes(*p);
                }
            }
            return crate::Image::from_vec(w, h, pixels).map(Some);
        }
        Ok(None)
    }
}
