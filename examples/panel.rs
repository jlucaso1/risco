#![cfg_attr(windows, windows_subsystem = "windows")]

use risco::{Control, Point, Rect, Transform2D};
#[cfg(feature = "input")]
use risco::{InputEvent, PointerButton};

fn main() -> risco::DrawResult {
    let mut active = false;
    let mut pointer: Option<[f32; 2]> = None;
    // The inverse is recomputed only when the transform changes, so
    // pointer motion pays one apply and one contains per frame.
    let mut cached: Option<(Transform2D, Option<Transform2D>)> = None;
    run(
        c"Risco | Toggle with Space or click",
        [420, 240],
        |frame, scene| {
            active ^= frame.space_pressed;
            let [w, h] = frame.size;
            // Buffer pixels throughout: frame.size, the pointer
            // positions and the drawing all share that space. The
            // control itself lives in local coordinates around the
            // origin, rotated a little and zoomed to fit the window.
            let zoom = (w / 420.).min(h / 240.).clamp(0.5, 2.);
            let transform = Transform2D::translation(Point {
                x: w / 2.,
                y: h / 2.,
            }) * Transform2D::rotation(-0.12)
                * Transform2D::scale(zoom, zoom);
            if cached.map(|(seen, _)| seen) != Some(transform) {
                cached = Some((transform, transform.inverse()));
            }
            let inverse = cached.and_then(|(_, inverse)| inverse);
            let control = Rect::new(-56., -32., 112., 64.);
            let to_local = |[x, y]: [f32; 2]| inverse.map(|inverse| inverse.apply(Point { x, y }));
            #[cfg(feature = "input")]
            for &event in frame.events {
                match event {
                    InputEvent::PointerEnter { position }
                    | InputEvent::PointerMotion { position } => pointer = Some(position),
                    InputEvent::PointerLeave => pointer = None,
                    InputEvent::PointerButton {
                        button: PointerButton::LEFT,
                        pressed: true,
                    } if pointer
                        .and_then(to_local)
                        .is_some_and(|local| control.contains(local)) =>
                    {
                        active = !active;
                    }
                    _ => {}
                }
            }
            #[cfg(not(feature = "input"))]
            let _ = &mut pointer;
            let hover = pointer
                .and_then(to_local)
                .is_some_and(|local| control.contains(local));
            scene.clear = [9, 16, 33, 255];
            let color = match (active, hover) {
                (true, true) => [52, 204, 168, 255],
                (true, false) => [34, 174, 145, 255],
                (false, true) => [76, 98, 132, 255],
                (false, false) => [56, 74, 104, 255],
            };
            scene.overlay.reserve_triangles(4)?;
            let mut canvas = scene.overlay.canvas();
            let mut local = canvas.transformed(transform);
            local.rect(control, color)?;
            let knob = if active { 0. } else { -48. };
            local.rect(Rect::new(knob, -24., 48., 48.), [238, 245, 255, 255])?;
            Ok(Control::Wait)
        },
    )
}

#[cfg(target_os = "macos")]
#[path = "support/apple.rs"]
mod apple;
#[cfg(target_os = "macos")]
use apple::run;
#[cfg(not(target_os = "macos"))]
use risco::run;
