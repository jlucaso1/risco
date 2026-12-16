//! Linux EGL context for the shared GL renderer in `mod.rs`.

use super::Connection;
use crate::{DrawResult, Error};
use std::{
    ffi::{CStr, c_void},
    ptr::{null, null_mut},
};

type Ptr = *mut c_void;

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
    fn eglGetCurrentContext() -> Ptr;
    fn eglSwapInterval(display: Ptr, interval: i32) -> u32;
    fn eglSwapBuffers(display: Ptr, surface: Ptr) -> u32;
    fn eglGetError() -> i32;
    fn eglGetProcAddress(name: *const std::ffi::c_char) -> usize;
    fn eglDestroySurface(display: Ptr, surface: Ptr) -> u32;
    fn eglDestroyContext(display: Ptr, context: Ptr) -> u32;
    fn eglTerminate(display: Ptr) -> u32;
}

#[link(name = "OpenGL")]
unsafe extern "C" {
    fn glBlendFuncSeparate(src_rgb: u32, dst_rgb: u32, src_alpha: u32, dst_alpha: u32);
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
const EGL_ALPHA_SIZE: i32 = 0x3021;
const EGL_GREEN_SIZE: i32 = 0x3023;
const EGL_BLUE_SIZE: i32 = 0x3022;
const EGL_BAD_SURFACE: i32 = 0x300d;
const EGL_CONTEXT_LOST: i32 = 0x300e;
const EGL_BAD_CONTEXT: i32 = 0x3006;

const EGL_ATTRS: [i32; 15] = [
    EGL_ALPHA_SIZE,
    8,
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

fn egl_failure(code: i32) -> Error {
    match code {
        EGL_CONTEXT_LOST | EGL_BAD_CONTEXT => Error::DeviceLost,
        EGL_BAD_SURFACE => Error::SurfaceLost,
        _ => Error::Presentation,
    }
}

fn valid_proc(proc: usize) -> bool {
    proc > 3 && proc != usize::MAX
}

pub(super) struct Context {
    display: Ptr,
    window: Ptr,
    surface: Ptr,
    context: Ptr,
}

impl Context {
    pub(super) fn create(connection: &Connection, size: [i32; 2]) -> DrawResult<Self> {
        // SAFETY: Each handle lands in this struct and Drop releases
        // whatever was created on every early return.
        unsafe {
            let mut ctx = Self {
                display: null_mut(),
                window: null_mut(),
                surface: null_mut(),
                context: null_mut(),
            };
            ctx.display = eglGetPlatformDisplay(EGL_WAYLAND, connection.display, null());
            if ctx.display.is_null() || eglInitialize(ctx.display, null_mut(), null_mut()) == 0 {
                return Err(Error::EglUnavailable);
            }
            let mut config = null_mut();
            let mut found = 0;
            if eglBindAPI(EGL_OPENGL) == 0 {
                return Err(Error::UnsupportedFormat);
            }
            if eglChooseConfig(ctx.display, EGL_ATTRS.as_ptr(), &mut config, 1, &mut found) == 0 {
                return Err(Error::UnsupportedFormat);
            }
            if found == 0 {
                let attrs = &EGL_ATTRS[2..];
                if eglChooseConfig(ctx.display, attrs.as_ptr(), &mut config, 1, &mut found) == 0
                    || found != 1
                {
                    return Err(Error::UnsupportedFormat);
                }
            }
            ctx.window = wl_egl_window_create(connection.surface, size[0], size[1]);
            if ctx.window.is_null() {
                return Err(Error::SurfaceCreation);
            }
            ctx.context = eglCreateContext(ctx.display, config, null_mut(), null());
            if ctx.context.is_null() {
                return Err(Error::ContextCreation);
            }
            ctx.surface = eglCreateWindowSurface(ctx.display, config, ctx.window, null());
            if ctx.surface.is_null()
                || eglMakeCurrent(ctx.display, ctx.surface, ctx.surface, ctx.context) == 0
            {
                return Err(Error::SurfaceCreation);
            }
            // Wayland frame callbacks already pace presentation.
            eglSwapInterval(ctx.display, 0);
            Ok(ctx)
        }
    }

    pub(super) fn make_current(&self) -> DrawResult {
        // SAFETY: Handles came from create on this thread.
        unsafe {
            if eglGetCurrentContext() == self.context {
                return Ok(());
            }
            if eglMakeCurrent(self.display, self.surface, self.surface, self.context) == 0 {
                return Err(egl_failure(eglGetError()));
            }
        }
        Ok(())
    }

    pub(super) fn present(&self) -> DrawResult {
        // SAFETY: This context is current after draw on this thread.
        unsafe {
            if eglSwapBuffers(self.display, self.surface) == 0 {
                return Err(egl_failure(eglGetError()));
            }
        }
        Ok(())
    }

    pub(super) fn resize(&self, w: i32, h: i32) -> DrawResult {
        // SAFETY: window came from wl_egl_window_create in create.
        unsafe {
            wl_egl_window_resize(self.window, w, h, 0, 0);
        }
        Ok(())
    }

    pub(super) fn apply_blend(&self, src_rgb: u32, dst_rgb: u32, src_alpha: u32, dst_alpha: u32) {
        // SAFETY: This context is current. The entry point links
        // directly on Linux.
        unsafe {
            glBlendFuncSeparate(src_rgb, dst_rgb, src_alpha, dst_alpha);
        }
    }

    /// Resolve an extension entry point for this context. Returns the
    /// raw address, or None when the driver does not offer it. Call
    /// only while this context is current on the calling thread.
    #[allow(dead_code)]
    pub(super) fn extension(&self, name: &CStr) -> Option<usize> {
        // SAFETY: name is a valid C string from the caller.
        let proc = unsafe { eglGetProcAddress(name.as_ptr()) };
        valid_proc(proc).then_some(proc)
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        // SAFETY: Each handle came from this context on this thread and
        // is released once here.
        unsafe {
            if !self.display.is_null() {
                if !self.context.is_null() && eglGetCurrentContext() == self.context {
                    eglMakeCurrent(self.display, null_mut(), null_mut(), null_mut());
                }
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn egl_failures_map_to_typed_errors() {
        assert_eq!(egl_failure(EGL_CONTEXT_LOST), Error::DeviceLost);
        assert_eq!(egl_failure(EGL_BAD_CONTEXT), Error::DeviceLost);
        assert_eq!(egl_failure(EGL_BAD_SURFACE), Error::SurfaceLost);
        assert_eq!(egl_failure(0x3000), Error::Presentation);
        assert_eq!(egl_failure(0), Error::Presentation);
    }

    #[test]
    fn dropping_alpha_size_keeps_rgb_and_depth_requests() {
        let attrs = &EGL_ATTRS;
        let pair = |attrs: &[i32], key: i32| {
            attrs
                .windows(2)
                .find(|pair| pair[0] == key)
                .map(|pair| pair[1])
        };
        assert_eq!(pair(attrs, EGL_ALPHA_SIZE), Some(8));
        let attrs = &EGL_ATTRS[2..];
        assert_eq!(pair(attrs, EGL_ALPHA_SIZE), None);
        assert_eq!(pair(attrs, EGL_RED_SIZE), Some(8));
        assert_eq!(pair(attrs, EGL_GREEN_SIZE), Some(8));
        assert_eq!(pair(attrs, EGL_BLUE_SIZE), Some(8));
        assert_eq!(pair(attrs, EGL_DEPTH_SIZE), Some(16));
        assert_eq!(pair(attrs, EGL_SURFACE_TYPE), Some(EGL_WINDOW_BIT));
        assert_eq!(pair(attrs, EGL_RENDERABLE_TYPE), Some(EGL_OPENGL_BIT));
        assert!(attrs.contains(&EGL_NONE));
    }

    #[test]
    fn extension_proc_sentinels_are_invalid() {
        assert!(!valid_proc(0));
        assert!(!valid_proc(1));
        assert!(!valid_proc(2));
        assert!(!valid_proc(3));
        assert!(!valid_proc(usize::MAX));
        assert!(valid_proc(0x1000));
    }
}
