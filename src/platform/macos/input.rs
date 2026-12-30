use super::*;
use crate::platform::{PointerAxis, apple_keys::evdev};

impl Connection {
    pub(super) fn track(&self) -> DrawResult {
        let tracking = Owned::new(
            send!(alloc(c"NSTrackingArea"),c"initWithRect:options:owner:userInfo:", Rect=>Rect::default(), usize=>0x283,Id=>self.view.0,Id=>NIL;Id),
        )?;
        send!(self.view.0,c"addTrackingArea:",Id=>tracking.0);
        Ok(())
    }

    pub(super) fn input(&self, event: Id, kind: usize) {
        let mut input = self.state.input.borrow_mut();
        match kind {
            10..=12 => {
                let key = send!(event,c"keyCode";u16);
                let code = evdev(key);
                let flags = send!(event,c"modifierFlags";usize);
                let pressed = match kind {
                    12 => match key {
                        57 => flags & (1 << 16) != 0,
                        63 => flags & (1 << 23) != 0,
                        _ => !input.key_down(code),
                    },
                    10 => true,
                    _ => false,
                };
                if pressed {
                    if kind == 12 || !yes(event, c"isARepeat") {
                        input.press_key_event(code);
                    }
                    if kind == 10 && flags & ((1 << 20) | (1 << 18)) == 0 {
                        let text = send!(event,c"characters";Id);
                        if let Some(chars) = utf8(text) {
                            for ch in chars
                                .chars()
                                .filter(|c| !('\u{f700}'..='\u{f8ff}').contains(c))
                            {
                                input.queue_text(ch);
                            }
                        }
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
                            *self.drag.borrow_mut() = Owned::new(send!(event,c"retain";Id)).ok();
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
        let event = self
            .drag
            .borrow()
            .as_ref()
            .map(|ev| ev.0)
            .ok_or(Error::InvalidWindow)?;
        send!(self.window.0,c"performWindowDragWithEvent:",Id=>event);
        Ok(())
    }
    pub fn start_resize(&self, _edge: ResizeEdge) -> DrawResult {
        Err(Error::InvalidWindow)
    }
    pub fn show_window_menu(&self, _position: [f32; 2]) -> DrawResult {
        Err(Error::InvalidWindow)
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
