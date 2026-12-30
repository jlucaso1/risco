//! A single-line editor. The native title shows Unicode text, and the bar
//! marks the composition span without requiring a font file.
use risco::{Batch, Composition, DrawResult, EditCommand, Event, InputEvent, Key, with_window};
use std::ffi::CStr;

fn main() -> DrawResult {
    with_window(c"Type here", [480, 96], |window, renderer| {
        let mut text = String::new();
        let mut preview = String::new();
        let mut title = String::new();
        let mut batch = Batch::default();
        let mut continuing = false;
        let mut selected = false;
        let mut paste = String::new();
        let mut events = [InputEvent::Reset; risco::INPUT_QUEUE_CAPACITY];
        while let Event::Redraw { size, .. } = window.wait()? {
            for &event in window.drain_input(&mut events) {
                match event {
                    InputEvent::Edit(EditCommand::SelectAll) => selected = true,
                    InputEvent::Edit(EditCommand::Copy | EditCommand::Cut) if selected => {
                        // Submission alone cannot confirm ownership. Leave deletion
                        // to Backspace after the user verifies the copy.
                        let _ = window.set_clipboard_text(&text);
                    }
                    InputEvent::Edit(EditCommand::Paste) => {
                        if window.clipboard_text(&mut paste) == Ok(true) {
                            if selected {
                                text.clear();
                                selected = false;
                            }
                            text.push_str(&paste);
                        }
                    }
                    InputEvent::TextPreedit { text: part, .. } => {
                        if !continuing {
                            preview.clear();
                        }
                        preview.push_str(part.as_str());
                        continuing = part.more();
                    }
                    InputEvent::TextCommit { text: part } => {
                        preview.clear();
                        continuing = false;
                        if selected {
                            text.clear();
                            selected = false;
                        }
                        text.push_str(part.as_str());
                    }
                    InputEvent::Text(ch) => text.push(ch),
                    InputEvent::Key {
                        key: Key::BACKSPACE,
                        pressed: true,
                    } if preview.is_empty() => {
                        if selected {
                            text.clear();
                            selected = false;
                        } else {
                            text.pop();
                        }
                    }
                    InputEvent::KeyboardLeave | InputEvent::Reset => {
                        continuing = false;
                        preview.clear();
                    }
                    _ => {}
                }
            }
            title.clear();
            title.push_str(&text);
            title.push_str(&preview);
            title.retain(|ch| !ch.is_control());
            title.truncate(title.floor_char_boundary(1024));
            title.push('\0');
            window.set_title(CStr::from_bytes_with_nul(title.as_bytes()).unwrap())?;

            let x = (12 + 8 * text.chars().count()).min(size[0] as usize) as i32;
            window.set_ime_cursor(Some([x, 12, 2, 24]))?;
            batch.clear();
            if selected {
                batch.rect(12., 12., (x - 12).max(0) as f32, 24., [40, 90, 120, 255])?;
            }
            batch.rect(x as f32, 12., 2., 24., [250, 235, 192, 255])?;
            if !preview.is_empty() {
                batch.rect(
                    x as f32,
                    38.,
                    8. * preview.chars().count() as f32,
                    2.,
                    [75, 209, 183, 255],
                )?;
            }
            renderer.present(&Composition::flat(&batch, [14, 26, 48, 255]))?;
        }
        Ok(())
    })
}
