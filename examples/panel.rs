use risco::{Control, Rect, run};

fn main() -> risco::DrawResult {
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
        scene.overlay.reserve_triangles(4)?;
        let mut canvas = scene.overlay.canvas();
        canvas.rect(Rect::new(x, y, 112., 64.), color)?;
        let knob = if active { 56. } else { 8. };
        canvas
            .translated(x, y)
            .rect(Rect::new(knob, 8., 48., 48.), [238, 245, 255, 255])?;
        Ok(Control::Wait)
    })
}
