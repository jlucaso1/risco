#[cfg(not(feature = "vulkan"))]
mod gl;
#[cfg(feature = "vulkan")]
mod vulkan;
mod wayland;
use crate::Scene;
#[cfg(not(feature = "vulkan"))]
use gl::Gpu;
use std::ffi::CStr;
#[cfg(feature = "vulkan")]
use vulkan::Gpu;

const NEAR: f64 = 1.;
const FAR: f64 = 64.;
const HALF_HEIGHT: f64 = 0.5;

fn half_width(w: i32, h: i32) -> f64 {
    HALF_HEIGHT * w as f64 / h as f64
}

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
    wayland::Connection::with_window(title, size, |window| {
        let gpu = Gpu::open(window)?;
        #[cfg(feature = "vulkan")]
        let mut gpu = gpu;
        #[cfg(not(feature = "vulkan"))]
        let renderer = gpu.renderer();
        let mut scene = Scene::default();
        let mut animate = true;
        while let Some(space_pressed) = window.next(animate)? {
            #[cfg(feature = "vulkan")]
            let renderer = gpu.renderer();
            let frame = Frame {
                size: window.size().map(|n| n as f32),
                space_pressed,
                renderer,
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
            gpu.render(&scene)?;
        }
        Ok(())
    })
}
