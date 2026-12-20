//! A borderless window with its own title bar. Drag the title
//! bar to move, drag an edge to resize, and right-click the bar
//! for the compositor window menu. The buttons on the right
//! minimize, maximize and close. F9 asks for server decorations
//! instead, F11 toggles fullscreen, and Escape exits.

#![cfg_attr(windows, windows_subsystem = "windows")]

use risco::{
    Color, Decorations, DrawResult, Event, INPUT_QUEUE_CAPACITY, InputEvent, Key, PointerButton,
    ResizeEdge, Scene, WindowOptions, with_window_options,
};

const BAR: Color = [31, 41, 66, 255];
const BAR_ACTIVE: Color = [48, 63, 99, 255];
const MINT: Color = [87, 248, 206, 255];
const PINK: Color = [255, 121, 198, 255];
const BUTTON: Color = [220, 238, 255, 255];
const CLOSE: Color = [255, 84, 112, 255];
const EDGE: f32 = 8.;
const BAR_HEIGHT: f32 = 36.;

fn edge_at(position: [f32; 2], size: [i32; 2]) -> Option<ResizeEdge> {
    let [x, y] = position;
    let [w, h] = [size[0] as f32, size[1] as f32];
    match (x < EDGE, x > w - EDGE, y < EDGE, y > h - EDGE) {
        (true, _, true, _) => Some(ResizeEdge::TopLeft),
        (_, true, true, _) => Some(ResizeEdge::TopRight),
        (true, _, _, true) => Some(ResizeEdge::BottomLeft),
        (_, true, _, true) => Some(ResizeEdge::BottomRight),
        (true, _, _, _) => Some(ResizeEdge::Left),
        (_, true, _, _) => Some(ResizeEdge::Right),
        (_, _, true, _) => Some(ResizeEdge::Top),
        (_, _, _, true) => Some(ResizeEdge::Bottom),
        _ => None,
    }
}

fn main() -> DrawResult {
    let mut options = WindowOptions::new(c"Risco | Window controls", [640, 400]);
    options.app_id = Some(c"risco-window");
    options.decorations = Decorations::ClientSide;
    options.min_size = Some([320, 200]);
    with_window_options::<3, _>(options, |window, renderer| {
        window.set_close_on_escape(false);
        let mut scene = Scene::default();
        let mut events = [InputEvent::PointerLeave; INPUT_QUEUE_CAPACITY];
        let mut pointer: Option<[f32; 2]> = None;
        let mut server_decorations = false;
        let mut fullscreen = false;
        let mut maximized = false;
        'outer: while let Event::Redraw { size, .. } = window.wait()? {
            // A custom title bar only makes sense while the
            // compositor is not drawing its own frame.
            let client_frame = window.decorations() != Some(Decorations::ServerSide);
            for &event in window.drain_input(&mut events) {
                match event {
                    InputEvent::PointerEnter { position }
                    | InputEvent::PointerMotion { position } => pointer = Some(position),
                    InputEvent::PointerLeave => pointer = None,
                    InputEvent::PointerButton {
                        button: PointerButton::LEFT,
                        pressed: true,
                    } => {
                        let Some(position) = pointer else { continue };
                        let [x, y] = position;
                        let w = size[0] as f32;
                        if client_frame && y < BAR_HEIGHT {
                            if x > w - 36. {
                                break 'outer;
                            } else if x > w - 72. {
                                maximized = !maximized;
                                window.set_maximized(maximized)?;
                            } else if x > w - 108. {
                                window.minimize()?;
                            } else {
                                window.start_drag()?;
                            }
                        } else if let Some(edge) = edge_at(position, size) {
                            window.start_resize(edge)?;
                        }
                    }
                    InputEvent::PointerButton {
                        button: PointerButton::RIGHT,
                        pressed: true,
                    } => {
                        if client_frame
                            && let Some(position) = pointer
                            && position[1] < BAR_HEIGHT
                        {
                            window.show_window_menu(position)?;
                        }
                    }
                    // F9 is evdev 67 and has no named constant here.
                    InputEvent::Key {
                        key: Key(67),
                        pressed: true,
                    } => {
                        server_decorations = !server_decorations;
                        window.set_decorations(if server_decorations {
                            Decorations::ServerSide
                        } else {
                            Decorations::ClientSide
                        })?;
                    }
                    InputEvent::Key {
                        key: Key::F11,
                        pressed: true,
                    } => {
                        fullscreen = !fullscreen;
                        window.set_fullscreen(fullscreen)?;
                    }
                    InputEvent::Key {
                        key: Key::ESCAPE,
                        pressed: true,
                    } => break 'outer,
                    _ => {}
                }
            }
            scene.reset();
            scene.clear = [9, 16, 33, 255];
            let state = window.window_state();
            let mut canvas = scene.overlay.canvas();
            let [w, h] = [size[0] as f32, size[1] as f32];
            if client_frame {
                canvas.rect(
                    risco::Rect::new(0., 0., w, BAR_HEIGHT),
                    if state.is_activated() {
                        BAR_ACTIVE
                    } else {
                        BAR
                    },
                )?;
                for (slot, color) in [BUTTON, BUTTON, CLOSE].iter().enumerate() {
                    let x = w - 108. + 36. * slot as f32;
                    canvas.rect(risco::Rect::new(x + 14., 12., 8., 12.), *color)?;
                }
            }
            // State lamps along the bottom. Pink is fullscreen,
            // mint is maximized, and the bar above them all is
            // the active color.
            if state.is_fullscreen() {
                canvas.rect(risco::Rect::new(24., h - 48., 72., 12.), PINK)?;
            }
            if state.is_maximized() {
                canvas.rect(risco::Rect::new(104., h - 48., 72., 12.), MINT)?;
            }
            if state.is_resizing() {
                canvas.rect(risco::Rect::new(24., h - 64., w - 48., 4.), MINT)?;
            }
            canvas.rect(risco::Rect::new(24., h - 24., w - 48., 2.), BAR_ACTIVE)?;
            renderer.present(&scene.composition())?;
        }
        Ok(())
    })
}
