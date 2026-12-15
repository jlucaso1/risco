mod gl;
mod wayland;
use crate::Scene;
use std::ffi::CStr;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Control {
    Animate,
    Wait,
    Exit,
}

pub struct Frame<'a> {
    pub size: [f32; 2],
    pub space_pressed: bool,
    pub renderer: &'a CStr,
}

pub fn run(
    title: &CStr,
    size: [u16; 2],
    mut paint: impl FnMut(Frame<'_>, &mut Scene) -> Control,
) -> Result<(), &'static str> {
    let window = wayland::Connection::open(title, size)?;
    let mut gpu = gl::Gpu::open(&window)?;
    let mut scene = Scene::default();
    let mut animate = true;
    while let Some(space_pressed) = window.next(animate)? {
        let frame = Frame {
            size: window.size().map(|n| n as f32),
            space_pressed,
            renderer: gpu.renderer(),
        };
        scene.reset();
        let control = paint(frame, &mut scene);
        if control == Control::Exit {
            break;
        }
        animate = control == Control::Animate;
        if animate {
            window.request_frame()?;
        }
        gpu.draw(&scene)?;
        gpu.present()?;
    }
    Ok(())
}
