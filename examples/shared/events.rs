// Pure InputEvent constructors for example tests. Test modules
// include this file, so the event types come from the includer scope.

fn enter(position: [f32; 2]) -> InputEvent {
    InputEvent::PointerEnter { position }
}

fn motion(position: [f32; 2]) -> InputEvent {
    InputEvent::PointerMotion { position }
}

fn button(button: PointerButton, pressed: bool) -> InputEvent {
    InputEvent::PointerButton { button, pressed }
}

fn key(which: Key, pressed: bool) -> InputEvent {
    InputEvent::Key {
        key: which,
        pressed,
    }
}

fn axis(axis: PointerAxis, value: f32) -> InputEvent {
    InputEvent::PointerAxis { axis, value }
}

#[allow(dead_code)]
fn held(which: Key) -> InputEvent {
    InputEvent::HeldKey { key: which }
}
