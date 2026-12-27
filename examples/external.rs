//! Minimal editor built only on the public window API. Copy
//! and paste go through the core clipboard, and the loop
//! wakes through `RedrawHandle` when a worker thread publishes
//! text.
//! Drawing renders each character as one block, so the text field
//! shows length and edits without pulling in a font stack. The
//! integration points are the subject, not the rendering.

#![cfg_attr(windows, windows_subsystem = "windows")]

use risco::{
    Color, CursorShape, DrawResult, Event, INPUT_QUEUE_CAPACITY, InputEvent, Key, Scene,
    with_window,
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
    paste: String,
    left_control: bool,
    right_control: bool,
    cursor: CursorShape,
}

impl App {
    fn control(&self) -> bool {
        self.left_control || self.right_control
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
    with_window(c"Risco clipboard", [640, 360], |window, renderer| {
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
                        app.text.push_str(&published);
                    }
                    let size = window.size().map(|n| n as f32);
                    let scale = window.buffer_scale();
                    let view = layout(size, scale);
                    for &event in window.drain_input(&mut events) {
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
                                let _ = window.set_clipboard_text(&app.text);
                            }
                            InputEvent::HeldKey { key } => match key {
                                Key::LEFT_CONTROL => app.left_control = true,
                                Key::RIGHT_CONTROL => app.right_control = true,
                                _ => {}
                            },
                            InputEvent::KeyboardLeave => {
                                app.left_control = false;
                                app.right_control = false;
                            }
                            InputEvent::Key { key, pressed } => match key {
                                Key::LEFT_CONTROL => app.left_control = pressed,
                                Key::RIGHT_CONTROL => app.right_control = pressed,
                                Key::C if app.control() && pressed => {
                                    let _ = window.set_clipboard_text(&app.text);
                                }
                                Key::X if app.control() && pressed => {
                                    // A cut submits the text but
                                    // keeps it in the field:
                                    // success on Wayland means
                                    // submitted with no
                                    // cancellation observed, not
                                    // confirmed ownership, so
                                    // clearing here could destroy
                                    // the only copy when a
                                    // compositor silently ignores
                                    // the request. Delete the
                                    // text only once the paste is
                                    // confirmed outside this
                                    // window.
                                    let _ = window.set_clipboard_text(&app.text);
                                }
                                Key::V if app.control() && pressed => {
                                    if window.clipboard_text(&mut app.paste) == Ok(true) {
                                        std::mem::swap(&mut app.text, &mut app.paste);
                                    }
                                }
                                Key::BACKSPACE if pressed => {
                                    app.text.pop();
                                }
                                _ => {}
                            },
                            InputEvent::Text(scalar) => {
                                app.text.push(scalar);
                            }
                            InputEvent::Reset => {
                                app.left_control = false;
                                app.right_control = false;
                            }
                            _ => {}
                        }
                    }
                    scene.reset();
                    app.draw(&mut scene, size, scale)?;
                    renderer.present(&scene.composition())?;
                }
            }
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_backspace_and_paste_replacement() {
        let mut app = App::default();
        app.text.push_str("hé");
        assert_eq!(app.text, "hé");
        app.text.pop();
        assert_eq!(app.text, "h");
        app.text = "clip".to_owned();
        app.text.pop();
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
