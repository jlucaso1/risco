//! A single-line editor. The native title shows Unicode text, and the bar
//! marks the composition span without requiring a font file.
use risco::{Batch, Composition, DrawResult, Event, InputEvent, Key, with_window};
use std::ffi::CStr;

fn main() -> DrawResult {
    with_window(c"Type here", [480, 96], |window, renderer| {
        let mut text = String::new();
        let mut preview = String::new();
        let mut title = String::new();
        let mut batch = Batch::default();
        let mut continuing = false;
        while let Event::Redraw { size, .. } = window.wait()? {
            while let Some(event) = window.next_input() {
                match event {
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
                        text.push_str(part.as_str());
                    }
                    InputEvent::Text(ch) => text.push(ch),
                    InputEvent::Key {
                        key: Key::BACKSPACE,
                        pressed: true,
                    } if preview.is_empty() => {
                        text.pop();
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
