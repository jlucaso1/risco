#[cfg(test)]
mod checks;
#[cfg(not(feature = "vulkan"))]
mod gl;
#[cfg(feature = "vulkan")]
mod vulkan;
mod wayland;
use crate::{DrawResult, Scene};
#[cfg(not(feature = "vulkan"))]
use gl::Gpu;
use std::ffi::CStr;
#[cfg(feature = "vulkan")]
use vulkan::Gpu;
#[cfg(feature = "vulkan")]
pub(crate) use vulkan::RetainedUpload;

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Redraw { size: [i32; 2], space_pressed: bool },
    Idle,
    Close,
}

pub struct Window<'a>(&'a wayland::Connection);

impl Window<'_> {
    pub fn size(&self) -> [i32; 2] {
        self.0.size()
    }

    /// Wait for input, a configuration change or a requested frame callback.
    pub fn wait(&mut self) -> DrawResult<Event> {
        self.0.wait()
    }

    /// Dispatch available Wayland events without blocking the caller's loop.
    pub fn poll(&mut self) -> DrawResult<Event> {
        self.0.poll()
    }

    /// Request one callback before presenting the next frame.
    pub fn request_frame(&mut self) -> DrawResult {
        self.0.request_frame()
    }
}

pub struct Renderer<'a, const N: usize = 3> {
    #[cfg(feature = "vulkan")]
    gpu: Gpu<'a, N>,
    #[cfg(not(feature = "vulkan"))]
    gpu: Gpu<'a>,
    failed: bool,
}

impl<const N: usize> Renderer<'_, N> {
    pub fn name(&self) -> &CStr {
        self.gpu.renderer()
    }

    /// A failed submission ends the session. Reopen the window before retrying.
    pub fn present(&mut self, frame: &crate::Composition<'_, N>) -> DrawResult {
        if self.failed {
            return Err(crate::Error::Presentation);
        }
        let result = self.gpu.render(frame);
        self.failed = result.is_err();
        result
    }
}

/// The scoped borrow keeps the Wayland dispatch state stable until the GPU drops.
pub fn with_window<const N: usize, T>(
    title: &CStr,
    size: [u16; 2],
    body: impl FnOnce(&mut Window<'_>, &mut Renderer<'_, N>) -> DrawResult<T>,
) -> DrawResult<T> {
    wayland::Connection::with_window(title, size, |connection| {
        let mut renderer = Renderer {
            gpu: Gpu::open(connection)?,
            failed: false,
        };
        body(&mut Window(connection), &mut renderer)
    })
}

pub fn run(
    title: &CStr,
    size: [u16; 2],
    mut paint: impl FnMut(Frame<'_>, &mut Scene) -> DrawResult<Control>,
) -> DrawResult {
    with_window::<3, _>(title, size, |window, renderer| {
        let mut scene = Scene::default();
        #[cfg(not(feature = "vulkan"))]
        let name = renderer.name();
        while let Event::Redraw {
            size,
            space_pressed,
        } = window.wait()?
        {
            #[cfg(feature = "vulkan")]
            let name = renderer.name();
            let frame = Frame {
                size: size.map(|n| n as f32),
                space_pressed,
                renderer: name,
            };
            scene.reset();
            match paint(frame, &mut scene)? {
                Control::Exit => break,
                Control::Animate => window.request_frame()?,
                Control::Wait => {}
            }
            renderer.gpu.render(&scene.composition())?;
        }
        Ok(())
    })
}
