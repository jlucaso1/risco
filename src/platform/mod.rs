#[cfg(test)]
mod checks;
#[cfg(feature = "input")]
mod input;
mod vulkan;
#[cfg(feature = "wake")]
mod wake;
#[cfg(feature = "wake")]
pub use wake::RedrawHandle;
#[cfg(target_os = "linux")]
mod wayland;
#[cfg(target_os = "linux")]
use wayland::Connection;
#[cfg(target_os = "windows")]
mod win32;
use crate::{DrawResult, Scene};
#[cfg(feature = "input")]
pub use input::{INPUT_QUEUE_CAPACITY, InputEvent, Key, PointerAxis, PointerButton};
use std::ffi::CStr;
use vulkan::Gpu;
pub(crate) use vulkan::RetainedUpload;
#[cfg(target_os = "windows")]
use win32::Connection;

const NEAR: f64 = 1.;
const FAR: f64 = 64.;
const HALF_HEIGHT: f64 = 0.5;

fn half_width(w: i32, h: i32) -> f64 {
    HALF_HEIGHT * w as f64 / h as f64
}

#[derive(Clone, Copy, PartialEq, Eq)]
/// Instruction from the paint callback to the `run` loop.
pub enum Control {
    /// Present this frame after requesting a frame callback, so the
    /// compositor paces the next redraw.
    Animate,
    /// Present this frame, then block in `wait` for the next redraw.
    Wait,
    /// Stop the loop. The scene built in this call is not presented.
    Exit,
}

/// State for one redraw, passed to the paint callback of `run`.
pub struct Frame<'a> {
    /// Buffer size in pixels. Drawing coordinates use this size.
    pub size: [f32; 2],
    /// Surface size in logical coordinates, before buffer scaling.
    /// This equals `size` at scale 1.
    pub logical_size: [f32; 2],
    /// Buffer pixels per logical unit, as preferred by the compositor.
    /// This is 1.0 on 1x displays and with compositors that send no
    /// preferred scale.
    pub buffer_scale: f32,
    /// True once when Space was pressed since the previous redraw.
    pub space_pressed: bool,
    /// Name of the Vulkan device presenting this frame.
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
/// Outcome of `Window::wait` or `Window::poll`.
pub enum Event {
    /// The window needs a redraw, including after a scale change.
    Redraw {
        /// Window size in pixels as [width, height].
        size: [i32; 2],
        /// True once when Space was pressed since the previous redraw.
        space_pressed: bool,
    },
    /// Nothing is pending. `wait` blocks again. `poll` returns at once.
    Idle,
    /// The window was closed. With the `input` feature, events queued
    /// before the close can still be drained from the window.
    Close,
}

/// Handle to the open window. Callers get it inside the `with_window`
/// callback, and it stays valid only for that call.
pub struct Window<'a>(&'a Connection);

impl Window<'_> {
    /// Buffer size in pixels. This is the drawing size, and the
    /// renderer presents at this size. A dimension is 0 when the
    /// logical size times the scale does not fit, and presentation
    /// then fails with `InvalidWindow` before allocating.
    pub fn size(&self) -> [i32; 2] {
        self.0.size()
    }

    /// Surface size in logical coordinates, before buffer scaling.
    pub fn logical_size(&self) -> [i32; 2] {
        self.0.logical_size()
    }

    /// Buffer size in pixels. Same value as [`Window::size`].
    pub fn pixel_size(&self) -> [i32; 2] {
        self.0.pixel_size()
    }

    /// Buffer pixels per logical unit, as preferred by the compositor.
    /// This is 1.0 on 1x displays, with v1 compositors and until the
    /// first preferred scale arrives. On compositors from version 3
    /// to 5 without fractional scaling, the scale follows the output
    /// under the surface instead.
    pub fn buffer_scale(&self) -> f32 {
        self.0.buffer_scale()
    }

    /// Wait for input, a configuration change, a frame callback or an external redraw.
    pub fn wait(&mut self) -> DrawResult<Event> {
        self.0.wait()
    }

    /// Dispatch available platform events without blocking the caller's loop.
    pub fn poll(&mut self) -> DrawResult<Event> {
        self.0.poll()
    }

    /// Get a handle that can request a redraw from another thread.
    /// The first call creates one native signal. Later calls share it.
    /// Returns [`crate::Error::Wake`] if creation fails, or
    /// [`crate::Error::Disconnected`] after the window closes.
    #[cfg(feature = "wake")]
    pub fn redraw_handle(&mut self) -> DrawResult<RedrawHandle> {
        self.0.redraw_handle()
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
    /// Input events dropped or reset under queue pressure since the
    /// window opened. Drops and resets count together.
    pub fn dropped_input(&self) -> u32 {
        self.0.dropped_input()
    }

    /// Request one callback before presenting the next frame.
    pub fn request_frame(&mut self) -> DrawResult {
        self.0.request_frame()
    }
}

/// GPU renderer bound to one window session. Get one from the
/// `with_window` callback. Dropping it ends the session and releases
/// every texture it owns.
pub struct Renderer<'a, const N: usize = 3> {
    gpu: Gpu<'a, N>,
    failed: bool,
}

/// Only loss of the device, context or surface ends the session from a
/// texture operation. Stale handles and invalid images are caller errors
/// and leave the renderer usable.
#[cfg(any(feature = "textures", test))]
fn texture_loss(error: crate::Error) -> bool {
    matches!(error, crate::Error::DeviceLost | crate::Error::SurfaceLost)
}

/// Validate explicit views and instance transforms for layers that
/// would draw. The renderer calls this before clearing, so a bad
/// transform fails before any layer is submitted.
#[cfg(feature = "mesh3d")]
pub(super) fn validate_mesh_layers<const N: usize>(
    scene: &crate::Composition<'_, N>,
) -> DrawResult {
    for layer in &scene.layers {
        match layer {
            crate::Layer::WorldView(batch, view) if !batch.vertices().is_empty() => {
                view.validate().map_err(|_| crate::Error::InvalidCamera)?;
            }
            crate::Layer::IndexedWorld(mesh, instances, view)
                if !instances.is_empty() && !mesh.indices().is_empty() =>
            {
                if let Some(view) = view {
                    view.validate().map_err(|_| crate::Error::InvalidCamera)?;
                }
                for instance in *instances {
                    instance.validate()?;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

impl<const N: usize> Renderer<'_, N> {
    /// Backend name for this session. Returns `unknown` after the
    /// session has ended.
    pub fn name(&self) -> &CStr {
        if self.failed {
            return c"unknown";
        }
        self.gpu.renderer()
    }

    fn check(&self) -> DrawResult {
        if self.failed {
            Err(crate::Error::Presentation)
        } else {
            Ok(())
        }
    }

    #[cfg(feature = "textures")]
    fn latch_loss<T>(&mut self, result: DrawResult<T>) -> DrawResult<T> {
        if let Err(error) = &result
            && texture_loss(*error)
        {
            self.failed = true;
        }
        result
    }

    /// Upload an image into a new GPU texture slot owned by this renderer.
    /// The handle stays valid until [`Renderer::destroy_texture`] or until
    /// this renderer is dropped. Presenting a handle from another renderer
    /// returns `Error::InvalidTexture`.
    #[cfg(feature = "textures")]
    pub fn create_texture(&mut self, image: &crate::Image) -> DrawResult<crate::Texture> {
        self.check()?;
        let result = self.gpu.create_texture(image);
        self.latch_loss(result)
    }

    /// Upload an immutable coverage atlas. Sampling yields white RGB
    /// and glyph coverage in alpha. Hardware without single-channel
    /// filtering gets an RGBA copy. Destroy the handle with
    /// [`Renderer::destroy_texture`] when the font is no longer needed.
    #[cfg(all(feature = "textures", feature = "vector-font"))]
    pub fn create_font_texture(&mut self, font: &crate::VectorFont) -> DrawResult<crate::Texture> {
        self.check()?;
        let result = self.gpu.create_font_texture(font.coverage());
        self.latch_loss(result)
    }

    /// Re-upload an image into its texture when its revision changed since
    /// the last upload. An unchanged revision is a no-op and allocates
    /// nothing. Edits made through `Image::write_rect` or `Image::edit_rect`
    /// upload only their bounding rectangle when this texture's history
    /// still covers them, and the whole image otherwise. The image must be
    /// the one the texture was created from. A font texture created by
    /// `Renderer::create_font_texture` has no image source and rejects
    /// every update here with `Error::InvalidImage`.
    #[cfg(feature = "textures")]
    pub fn update_texture(&mut self, texture: crate::Texture, image: &crate::Image) -> DrawResult {
        self.check()?;
        let result = self.gpu.update_texture(texture, image);
        self.latch_loss(result)
    }

    /// Free a texture slot. Later textures may reuse the slot, but old
    /// handles stay invalid through the generation counter. After a
    /// failed session this does not touch the backend. Dropping the
    /// renderer releases every texture it still owns.
    #[cfg(feature = "textures")]
    pub fn destroy_texture(&mut self, texture: crate::Texture) -> DrawResult {
        self.check()?;
        let result = self.gpu.destroy_texture(texture);
        self.latch_loss(result)
    }

    /// Present one composition. Any failed submission ends the session,
    /// including errors raised after the backend acquired work, so later
    /// calls return `Error::Presentation` without touching it again. Drop
    /// this renderer and reopen the window to start a new session.
    pub fn present(&mut self, frame: &crate::Composition<'_, N>) -> DrawResult {
        self.check()?;
        let result = self.gpu.render(frame);
        self.failed = result.is_err();
        result
    }
}

/// The scoped borrow keeps the platform dispatch state stable until the GPU drops.
pub fn with_window<const N: usize, T>(
    title: &CStr,
    size: [u16; 2],
    body: impl FnOnce(&mut Window<'_>, &mut Renderer<'_, N>) -> DrawResult<T>,
) -> DrawResult<T> {
    Connection::with_window(title, size, |connection| {
        let mut renderer = Renderer {
            gpu: Gpu::open(connection)?,
            failed: false,
        };
        body(&mut Window(connection), &mut renderer)
    })
}

/// Open a window and drive it from a paint callback until the callback
/// returns [`Control::Exit`], the window closes, or a call fails.
///
/// Each redraw resets the scene, keeping retained geometry, and calls
/// `paint` with the frame state. Unless `paint` returns `Exit`, the scene
/// is presented after the callback returns. `Exit` stops the loop without
/// presenting that call's scene. [`Control::Animate`] requests a frame
/// callback before presentation. [`Control::Wait`] presents and lets the
/// next wait block.
///
/// An error from `paint`, from waiting, or from presentation stops the
/// loop and is returned. Closing the window ends the loop with `Ok(())`.
/// Title and size are checked before connecting. See [`Window::wait`]
/// and the `Error` variants for the failures that opening can return.
pub fn run(
    title: &CStr,
    size: [u16; 2],
    mut paint: impl FnMut(Frame<'_>, &mut Scene) -> DrawResult<Control>,
) -> DrawResult {
    with_window::<3, _>(title, size, |window, renderer| {
        let mut scene = Scene::default();
        #[cfg(feature = "input")]
        let mut events = [InputEvent::PointerLeave; INPUT_QUEUE_CAPACITY];
        while let Event::Redraw {
            size,
            space_pressed,
        } = window.wait()?
        {
            #[cfg(feature = "input")]
            let count = window.drain_input(&mut events);
            let name = renderer.name();
            let frame = Frame {
                size: size.map(|n| n as f32),
                logical_size: window.logical_size().map(|n| n as f32),
                buffer_scale: window.buffer_scale(),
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
            // The frame above borrows the renderer name, so this loop
            // submits through the GPU directly. An error still ends the
            // session here, because it propagates out of with_window.
            renderer.gpu.render(&scene.composition())?;
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::texture_loss;
    use crate::Error;

    #[test]
    fn only_loss_ends_the_session_from_a_texture_operation() {
        assert!(texture_loss(Error::DeviceLost));
        assert!(texture_loss(Error::SurfaceLost));
        for error in [Error::OutOfMemory, Error::Vulkan(-1), Error::Presentation] {
            assert!(!texture_loss(error), "{error:?}");
        }
        #[cfg(feature = "textures")]
        for error in [Error::InvalidImage, Error::InvalidTexture] {
            assert!(!texture_loss(error), "{error:?}");
        }
    }
}
