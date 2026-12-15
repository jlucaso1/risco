use risco::{Control, run};

fn main() -> Result<(), &'static str> {
    let mut active = false;
    run(c"Risco | Toggle with Space", [420, 240], |frame, scene| {
        active ^= frame.space_pressed;
        let [w, h] = frame.size;
        let (x, y) = (w / 2. - 56., h / 2. - 32.);
        scene.clear = [9, 16, 33, 255];
        let color = if active {
            [34, 174, 145, 255]
        } else {
            [56, 74, 104, 255]
        };
        scene.overlay.rect(x, y, 112., 64., color);
        let knob = x + if active { 56. } else { 8. };
        scene
            .overlay
            .rect(knob, y + 8., 48., 48., [238, 245, 255, 255]);
        Control::Wait
    })
}
