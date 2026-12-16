use super::wayland::{Connection, Ptr};
use crate::{Batch, Composition, DrawResult, Error, Layer, Vertex};
use std::{
    cell::Cell,
    ffi::{CStr, c_void},
    ptr::{null, null_mut},
};

#[link(name = "wayland-egl")]
unsafe extern "C" {
    fn wl_egl_window_create(surface: Ptr, width: i32, height: i32) -> Ptr;
    fn wl_egl_window_destroy(window: Ptr);
    fn wl_egl_window_resize(window: Ptr, w: i32, h: i32, dx: i32, dy: i32);
}

#[link(name = "EGL")]
unsafe extern "C" {
    fn eglGetPlatformDisplay(platform: u32, native: Ptr, attribs: *const isize) -> Ptr;
    fn eglInitialize(display: Ptr, major: *mut i32, minor: *mut i32) -> u32;
    fn eglBindAPI(api: u32) -> u32;
    fn eglChooseConfig(
        display: Ptr,
        attrs: *const i32,
        config: *mut Ptr,
        count: i32,
        found: *mut i32,
    ) -> u32;
    fn eglCreateContext(display: Ptr, config: Ptr, share: Ptr, attrs: *const i32) -> Ptr;
    fn eglCreateWindowSurface(display: Ptr, config: Ptr, window: Ptr, attrs: *const i32) -> Ptr;
    fn eglMakeCurrent(display: Ptr, draw: Ptr, read: Ptr, context: Ptr) -> u32;
    fn eglSwapInterval(display: Ptr, interval: i32) -> u32;
    fn eglSwapBuffers(display: Ptr, surface: Ptr) -> u32;
    fn eglGetError() -> i32;
    fn eglDestroySurface(display: Ptr, surface: Ptr) -> u32;
    fn eglDestroyContext(display: Ptr, context: Ptr) -> u32;
    fn eglTerminate(display: Ptr) -> u32;
}

#[link(name = "OpenGL")]
unsafe extern "C" {
    fn glGetString(key: u32) -> *const u8;
    fn glGetError() -> u32;
    fn glViewport(x: i32, y: i32, w: i32, h: i32);
    fn glClearColor(r: f32, g: f32, b: f32, a: f32);
    fn glClear(mask: u32);
    fn glEnable(cap: u32);
    fn glDisable(cap: u32);
    fn glEnableClientState(array: u32);
    fn glVertexPointer(size: i32, kind: u32, stride: i32, ptr: *const c_void);
    fn glColorPointer(size: i32, kind: u32, stride: i32, ptr: *const c_void);
    fn glDrawArrays(mode: u32, first: i32, count: i32);
    fn glMatrixMode(mode: u32);
    fn glLoadIdentity();
    fn glOrtho(l: f64, r: f64, b: f64, t: f64, n: f64, f: f64);
    fn glFrustum(l: f64, r: f64, b: f64, t: f64, n: f64, f: f64);
    fn glTranslatef(x: f32, y: f32, z: f32);
    fn glRotatef(angle: f32, x: f32, y: f32, z: f32);
    fn glBlendFunc(src: u32, dst: u32);
}

const EGL_WAYLAND: u32 = 0x31d8;
const EGL_OPENGL: u32 = 0x30a2;
const EGL_SURFACE_TYPE: i32 = 0x3033;
const EGL_RENDERABLE_TYPE: i32 = 0x3040;
const EGL_DEPTH_SIZE: i32 = 0x3025;
const EGL_NONE: i32 = 0x3038;
const EGL_WINDOW_BIT: i32 = 4;
const EGL_OPENGL_BIT: i32 = 8;
const EGL_RED_SIZE: i32 = 0x3024;
const EGL_GREEN_SIZE: i32 = 0x3023;
const EGL_BLUE_SIZE: i32 = 0x3022;
const VERTEX_ARRAY: u32 = 0x8074;
const COLOR_ARRAY: u32 = 0x8076;
const SRC_ALPHA: u32 = 0x0302;
const ONE_MINUS_SRC_ALPHA: u32 = 0x0303;
const RENDERER: u32 = 0x1f01;
const COLOR_BUFFER_BIT: u32 = 0x4000;
const DEPTH_BUFFER_BIT: u32 = 0x0100;
const FLOAT: u32 = 0x1406;
const UNSIGNED_BYTE: u32 = 0x1401;
const TRIANGLES: u32 = 4;
const EGL_BAD_SURFACE: i32 = 0x300d;
const EGL_CONTEXT_LOST: i32 = 0x300e;
const PROJECTION: u32 = 0x1701;
const MODELVIEW: u32 = 0x1700;
const DEPTH_TEST: u32 = 0x0b71;
const BLEND: u32 = 0x0be2;

pub(super) struct Gpu<'a> {
    connection: &'a Connection,
    display: Ptr,
    window: Ptr,
    context: Ptr,
    surface: Ptr,
    size: Cell<[i32; 2]>,
}

fn egl_failure(code: i32) -> Error {
    match code {
        EGL_CONTEXT_LOST => Error::DeviceLost,
        EGL_BAD_SURFACE => Error::SurfaceLost,
        _ => Error::Presentation,
    }
}

impl<'a> Gpu<'a> {
    pub fn open(connection: &'a Connection) -> DrawResult<Self> {
        let size = connection.size();
        unsafe {
            let display = eglGetPlatformDisplay(EGL_WAYLAND, connection.display, null());
            if display.is_null() || eglInitialize(display, null_mut(), null_mut()) == 0 {
                return Err(Error::EglUnavailable);
            }
            let mut gpu = Self {
                connection,
                display,
                window: null_mut(),
                context: null_mut(),
                surface: null_mut(),
                size: Cell::new(size),
            };
            let attrs = [
                EGL_SURFACE_TYPE,
                EGL_WINDOW_BIT,
                EGL_RENDERABLE_TYPE,
                EGL_OPENGL_BIT,
                EGL_RED_SIZE,
                8,
                EGL_GREEN_SIZE,
                8,
                EGL_BLUE_SIZE,
                8,
                EGL_DEPTH_SIZE,
                16,
                EGL_NONE,
            ];
            let mut config = null_mut();
            let mut found = 0;
            if eglBindAPI(EGL_OPENGL) == 0
                || eglChooseConfig(display, attrs.as_ptr(), &mut config, 1, &mut found) == 0
                || found != 1
            {
                return Err(Error::UnsupportedFormat);
            }
            gpu.window = wl_egl_window_create(connection.surface, size[0], size[1]);
            if gpu.window.is_null() {
                return Err(Error::SurfaceCreation);
            }
            gpu.context = eglCreateContext(display, config, null_mut(), null());
            if gpu.context.is_null() {
                return Err(Error::ContextCreation);
            }
            gpu.surface = eglCreateWindowSurface(display, config, gpu.window, null());
            if gpu.surface.is_null()
                || eglMakeCurrent(display, gpu.surface, gpu.surface, gpu.context) == 0
            {
                return Err(Error::SurfaceCreation);
            }
            // Wayland frame callbacks already pace presentation.
            eglSwapInterval(display, 0);
            glViewport(0, 0, size[0], size[1]);
            orthographic(size[0], size[1]);
            glEnable(BLEND);
            glEnableClientState(VERTEX_ARRAY);
            glEnableClientState(COLOR_ARRAY);
            glBlendFunc(SRC_ALPHA, ONE_MINUS_SRC_ALPHA);
            if glGetError() != 0 {
                return Err(Error::UnsupportedProfile);
            }
            Ok(gpu)
        }
    }

    pub fn renderer(&self) -> &CStr {
        let ptr = unsafe { glGetString(RENDERER) };
        if ptr.is_null() {
            return c"unknown";
        }
        unsafe { CStr::from_ptr(ptr.cast()) }
    }

    pub fn render<const N: usize>(&self, scene: &Composition<'_, N>) -> DrawResult {
        self.draw(scene)?;
        self.present()
    }

    pub fn draw<const N: usize>(&self, scene: &Composition<'_, N>) -> DrawResult {
        let [w, h] = self.connection.size();
        if w <= 0 || h <= 0 {
            return Err(Error::InvalidWindow);
        }
        unsafe {
            if self.size.get() != [w, h] {
                wl_egl_window_resize(self.window, w, h, 0, 0);
                glViewport(0, 0, w, h);
                orthographic(w, h);
                self.size.set([w, h]);
            }
            let [r, g, b, a] = scene.clear.map(|v| v as f32 / 255.);
            glClearColor(r, g, b, a);

            glClear(COLOR_BUFFER_BIT | DEPTH_BUFFER_BIT);
            for &layer in &scene.layers {
                let batch = match layer {
                    Layer::Empty => continue,
                    Layer::Flat(batch) => {
                        submit(batch)?;
                        continue;
                    }
                    Layer::World(batch) if batch.vertices().is_empty() => continue,
                    Layer::World(batch) => batch,
                };
                // Only a nonempty world layer reaches this point. Reject a
                // bad camera before projection and before presentation.
                scene.camera.validate()?;
                glEnable(DEPTH_TEST);
                glDisable(BLEND);
                glLoadIdentity();
                let right = super::half_width(w, h);
                glFrustum(
                    -right,
                    right,
                    -super::HALF_HEIGHT,
                    super::HALF_HEIGHT,
                    super::NEAR,
                    super::FAR,
                );
                glMatrixMode(MODELVIEW);
                glTranslatef(0., 0., -scene.camera.distance);
                glRotatef(scene.camera.pitch_degrees, 1., 0., 0.);
                let result = submit(batch);
                glLoadIdentity();
                orthographic(w, h);
                glEnable(BLEND);
                glDisable(DEPTH_TEST);
                result?;
            }

            if cfg!(debug_assertions) && glGetError() != 0 {
                return Err(Error::DrawFailed);
            }
            Ok(())
        }
    }

    pub fn present(&self) -> DrawResult {
        unsafe {
            if eglSwapBuffers(self.display, self.surface) == 0 {
                return Err(egl_failure(eglGetError()));
            }
        }
        Ok(())
    }
}

// Keep the 2D projection active between frames. Only a resize or a world
// pass changes it. The modelview matrix is identity outside the world pass.
#[inline(never)]
unsafe fn orthographic(w: i32, h: i32) {
    unsafe {
        glMatrixMode(PROJECTION);
        glLoadIdentity();
        glOrtho(0., w as f64, h as f64, 0., -1., 1.);
    }
}

#[inline(never)]
unsafe fn submit(batch: &Batch) -> DrawResult {
    let vertices = batch.vertices();
    if vertices.is_empty() {
        return Ok(());
    }
    let count = i32::try_from(vertices.len()).map_err(|_| Error::CapacityOverflow)?;
    let stride = size_of::<Vertex>() as i32;
    // SAFETY: Both client arrays borrow the same repr(C) slice through glDrawArrays.
    unsafe {
        glVertexPointer(3, FLOAT, stride, vertices.as_ptr().cast());
        glColorPointer(
            4,
            UNSIGNED_BYTE,
            stride,
            vertices
                .as_ptr()
                .byte_add(std::mem::offset_of!(Vertex, color))
                .cast(),
        );
        #[cfg(test)]
        super::checks::draw(count as usize);
        glDrawArrays(TRIANGLES, 0, count);
    }
    Ok(())
}

impl Drop for Gpu<'_> {
    fn drop(&mut self) {
        unsafe {
            eglMakeCurrent(self.display, null_mut(), null_mut(), null_mut());
            if !self.surface.is_null() {
                eglDestroySurface(self.display, self.surface);
            }
            if !self.context.is_null() {
                eglDestroyContext(self.display, self.context);
            }
            if !self.window.is_null() {
                wl_egl_window_destroy(self.window);
            }
            eglTerminate(self.display);
        }
    }
}

#[cfg(test)]
impl Gpu<'_> {
    pub(super) fn render_pixels<const N: usize>(
        &self,
        scene: &Composition<'_, N>,
    ) -> DrawResult<Vec<u8>> {
        #[link(name = "OpenGL")]
        unsafe extern "C" {
            fn glReadPixels(
                x: i32,
                y: i32,
                w: i32,
                h: i32,
                format: u32,
                kind: u32,
                pixels: *mut c_void,
            );
        }
        self.draw(scene)?;
        let [w, h] = self.size.get();
        let mut rgba = vec![0; w as usize * h as usize * 4];
        // RGBA8 rows are multiples of the default four-byte pack alignment.
        unsafe {
            glReadPixels(0, 0, w, h, 0x1908, UNSIGNED_BYTE, rgba.as_mut_ptr().cast());
            assert_eq!(glGetError(), 0);
        }
        self.present()?;
        Ok(rgba)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn egl_failures_map_to_typed_errors() {
        assert_eq!(egl_failure(EGL_CONTEXT_LOST), Error::DeviceLost);
        assert_eq!(egl_failure(EGL_BAD_SURFACE), Error::SurfaceLost);
        assert_eq!(egl_failure(0x3000), Error::Presentation);
        assert_eq!(egl_failure(0), Error::Presentation);
    }
}
