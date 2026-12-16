#[cfg(test)]
mod checks;
#[cfg(not(feature = "vulkan"))]
mod gl;
#[cfg(feature = "input")]
mod input;
#[cfg(feature = "vulkan")]
mod vulkan;
mod wayland;
use crate::{DrawResult, Scene};
#[cfg(not(feature = "vulkan"))]
use gl::Gpu;
#[cfg(feature = "input")]
pub use input::{INPUT_QUEUE_CAPACITY, InputEvent, Key, PointerAxis, PointerButton};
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
    /// Pointer and keyboard events dispatched before this redraw, in
    /// arrival order. The slice is drained from the window queue, so each
    /// event appears in exactly one frame. Escape still closes the window
    /// and its event is not delivered through `run`. Queued input never
    /// interrupts an outstanding frame callback, so animation pacing stays
    /// with the compositor.
    #[cfg(feature = "input")]
    pub events: &'a [InputEvent],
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

    /// Remove queued input events in arrival order and return how many
    /// were copied. Events beyond `out` stay queued. Call this after
    /// `wait` or `poll` reports a redraw, and also after `Close` to read
    /// events queued before the close, including Escape. Dropped events
    /// and resets under queue pressure are counted by `dropped_input`.
    #[cfg(feature = "input")]
    pub fn drain_input(&mut self, out: &mut [InputEvent]) -> usize {
        self.0.drain_input(out)
    }

    #[cfg(feature = "input")]
    pub fn dropped_input(&self) -> u32 {
        self.0.dropped_input()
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

    /// Upload an image into a new GPU texture slot owned by this renderer.
    /// The handle stays valid until [`Renderer::destroy_texture`] or until
    /// this renderer is dropped. Presenting a handle from another renderer
    /// returns `Error::InvalidTexture`.
    #[cfg(feature = "textures")]
    pub fn create_texture(&mut self, image: &crate::Image) -> DrawResult<crate::Texture> {
        if self.failed {
            return Err(crate::Error::Presentation);
        }
        self.gpu.create_texture(image)
    }

    /// Re-upload an image into its texture when its revision changed since
    /// the last upload. An unchanged revision is a no-op and allocates
    /// nothing. The image must be the one the texture was created from.
    #[cfg(feature = "textures")]
    pub fn update_texture(&mut self, texture: crate::Texture, image: &crate::Image) -> DrawResult {
        if self.failed {
            return Err(crate::Error::Presentation);
        }
        self.gpu.update_texture(texture, image)
    }

    /// Free a texture slot. Later textures may reuse the slot, but old
    /// handles stay invalid through the generation counter.
    #[cfg(feature = "textures")]
    pub fn destroy_texture(&mut self, texture: crate::Texture) -> DrawResult {
        if self.failed {
            return Err(crate::Error::Presentation);
        }
        self.gpu.destroy_texture(texture)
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
        #[cfg(feature = "input")]
        let mut events = [InputEvent::PointerLeave; INPUT_QUEUE_CAPACITY];
        #[cfg(not(feature = "vulkan"))]
        let name = renderer.name();
        while let Event::Redraw {
            size,
            space_pressed,
        } = window.wait()?
        {
            #[cfg(feature = "input")]
            let count = window.drain_input(&mut events);
            #[cfg(feature = "vulkan")]
            let name = renderer.name();
            let frame = Frame {
                size: size.map(|n| n as f32),
                space_pressed,
                renderer: name,
                #[cfg(feature = "input")]
                events: &events[..count],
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
