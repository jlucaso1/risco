//! Windows WGL context for the shared GL renderer in `mod.rs`.

use super::Connection;
use crate::{DrawResult, Error};
use std::{
    ffi::{CStr, c_void},
    ptr::null_mut,
};

#[link(name = "gdi32")]
unsafe extern "system" {
    fn SwapBuffers(hdc: *mut c_void) -> i32;
    fn DescribePixelFormat(
        hdc: *mut c_void,
        format: i32,
        size: u32,
        pfd: *mut PixelFormatDescriptor,
    ) -> i32;
    fn SetPixelFormat(hdc: *mut c_void, format: i32, pfd: *const PixelFormatDescriptor) -> i32;
}

#[link(name = "user32")]
unsafe extern "system" {
    fn GetDC(hwnd: *mut c_void) -> *mut c_void;
    fn ReleaseDC(hwnd: *mut c_void, hdc: *mut c_void) -> i32;
}

#[link(name = "opengl32")]
unsafe extern "system" {
    fn wglCreateContext(hdc: *mut c_void) -> *mut c_void;
    fn wglDeleteContext(context: *mut c_void) -> i32;
    fn wglMakeCurrent(hdc: *mut c_void, context: *mut c_void) -> i32;
    fn wglGetCurrentContext() -> *mut c_void;
    fn wglGetProcAddress(name: *const std::ffi::c_char) -> usize;
}

#[repr(C)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
struct PixelFormatDescriptor {
    n_size: u16,
    n_version: u16,
    dw_flags: u32,
    i_pixel_type: u8,
    c_color_bits: u8,
    c_red_bits: u8,
    c_red_shift: u8,
    c_green_bits: u8,
    c_green_shift: u8,
    c_blue_bits: u8,
    c_blue_shift: u8,
    c_alpha_bits: u8,
    c_alpha_shift: u8,
    c_accum_bits: u8,
    c_accum_red_bits: u8,
    c_accum_green_bits: u8,
    c_accum_blue_bits: u8,
    c_accum_alpha_bits: u8,
    c_depth_bits: u8,
    c_stencil_bits: u8,
    c_aux_buffers: u8,
    i_layer_type: u8,
    b_reserved: u8,
    dw_layer_mask: u32,
    dw_visible_mask: u32,
    dw_damage_mask: u32,
}
const _: () = {
    assert!(size_of::<PixelFormatDescriptor>() == 40);
    assert!(std::mem::offset_of!(PixelFormatDescriptor, dw_flags) == 4);
    assert!(std::mem::offset_of!(PixelFormatDescriptor, c_alpha_bits) == 16);
    assert!(std::mem::offset_of!(PixelFormatDescriptor, c_depth_bits) == 23);
    assert!(std::mem::offset_of!(PixelFormatDescriptor, dw_layer_mask) == 28);
};

type BlendFuncSeparate = unsafe extern "system" fn(u32, u32, u32, u32);

fn valid_extension_proc(proc: usize) -> bool {
    // wglGetProcAddress returns null on failure. Some drivers return
    // the small integers 1, 2 and 3 instead, which are not code, and
    // usize::MAX is the remaining documented error sentinel.
    proc > 3 && proc != usize::MAX
}

const PFD_DRAW_TO_WINDOW: u32 = 0x0000_0004;
const PFD_SUPPORT_OPENGL: u32 = 0x0000_0020;
const PFD_DOUBLEBUFFER: u32 = 0x0000_0001;

/// Rank one described format. The first element marks formats that
/// meet every requirement this renderer makes, RGBA8 with depth of
/// at least 16. Double buffering and channel depths break later ties.
fn format_rank(pfd: &PixelFormatDescriptor) -> (u32, u32, u32, u32) {
    let rgb8 = u32::from(pfd.c_red_bits >= 8 && pfd.c_green_bits >= 8 && pfd.c_blue_bits >= 8);
    let hard = u32::from(rgb8 == 1 && pfd.c_alpha_bits >= 8 && pfd.c_depth_bits >= 16);
    let double = u32::from(pfd.dw_flags & PFD_DOUBLEBUFFER != 0);
    let bits = u32::from(pfd.c_alpha_bits) + u32::from(pfd.c_depth_bits);
    (hard, double, rgb8, bits)
}

/// Pick the best pixel format the driver actually offers on this DC.
/// `ChoosePixelFormat` only scores closeness to a template and may
/// silently drop the alpha channel this renderer blends into, so
/// enumerate with `DescribePixelFormat` and prefer RGBA8, depth at
/// least 16 and double buffering explicitly. Returns the format
/// index and its described descriptor for `SetPixelFormat`.
fn select_pixel_format(hdc: *mut c_void) -> Option<(i32, PixelFormatDescriptor)> {
    // SAFETY: The descriptor storage is valid owned memory. Writing
    // zeroed numeric fields, then letting the driver overwrite them,
    // is the documented DescribePixelFormat usage.
    unsafe {
        let size = size_of::<PixelFormatDescriptor>() as u32;
        let count = DescribePixelFormat(hdc, 0, size, null_mut());
        let mut best_rank = None;
        let mut best = None;
        for format in 1..=count {
            let mut pfd: PixelFormatDescriptor = std::mem::zeroed();
            if DescribePixelFormat(hdc, format, size, &mut pfd) == 0 {
                continue;
            }
            let needed = PFD_DRAW_TO_WINDOW | PFD_SUPPORT_OPENGL | PFD_DOUBLEBUFFER;
            if pfd.dw_flags & needed != needed || pfd.i_pixel_type != 0 || pfd.c_depth_bits < 16 {
                continue;
            }
            let rank = format_rank(&pfd);
            if best_rank.is_none_or(|held| rank > held) {
                best_rank = Some(rank);
                best = Some((format, pfd));
            }
        }
        best
    }
}

pub(super) struct Context {
    hdc: *mut c_void,
    context: *mut c_void,
    blend_separate: Option<BlendFuncSeparate>,
    hwnd: *mut c_void,
}

impl Context {
    pub(super) fn create(connection: &Connection, _size: [i32; 2]) -> DrawResult<Self> {
        // SAFETY: Each handle lands in this struct and Drop releases
        // whatever was created on every early return.
        unsafe {
            let mut ctx = Self {
                hdc: null_mut(),
                context: null_mut(),
                blend_separate: None,
                hwnd: connection.hwnd,
            };
            ctx.hdc = GetDC(connection.hwnd);
            if ctx.hdc.is_null() {
                return Err(Error::SurfaceCreation);
            }
            let (format, pfd) = select_pixel_format(ctx.hdc).ok_or(Error::UnsupportedFormat)?;
            if SetPixelFormat(ctx.hdc, format, &pfd) == 0 {
                return Err(Error::UnsupportedFormat);
            }
            ctx.context = wglCreateContext(ctx.hdc);
            if ctx.context.is_null() {
                return Err(Error::ContextCreation);
            }
            if wglMakeCurrent(ctx.hdc, ctx.context) == 0 {
                return Err(Error::SurfaceCreation);
            }
            let proc = ctx
                .extension(c"glBlendFuncSeparate")
                .ok_or(Error::UnsupportedProfile)?;
            // SAFETY: extension() rejected every invalid sentinel, and
            // the name is the documented glBlendFuncSeparate entry
            // point for this driver.
            ctx.blend_separate = Some(std::mem::transmute::<usize, BlendFuncSeparate>(proc));
            Ok(ctx)
        }
    }

    pub(super) fn make_current(&self) -> DrawResult {
        // SAFETY: The private context belongs to this thread.
        if unsafe { wglGetCurrentContext() } == self.context {
            return Ok(());
        }
        self.bind()
    }

    fn bind(&self) -> DrawResult {
        // SAFETY: The window and DC outlive the rendering context.
        if unsafe { wglMakeCurrent(self.hdc, self.context) } == 0 {
            return Err(Error::Presentation);
        }
        Ok(())
    }

    pub(super) fn present(&self) -> DrawResult {
        // SAFETY: This context is current after draw on this thread.
        unsafe {
            if SwapBuffers(self.hdc) == 0 {
                return Err(Error::Presentation);
            }
        }
        Ok(())
    }

    pub(super) fn resize(&self, _w: i32, _h: i32) -> DrawResult {
        // Wine synchronizes its GLX drawable size during wglMakeCurrent.
        self.bind()
    }

    pub(super) fn apply_blend(&self, src_rgb: u32, dst_rgb: u32, src_alpha: u32, dst_alpha: u32) {
        if let Some(blend) = self.blend_separate {
            // SAFETY: This context is current, and the pointer was
            // validated against every sentinel in create.
            unsafe {
                blend(src_rgb, dst_rgb, src_alpha, dst_alpha);
            }
        }
    }

    /// Resolve an extension entry point for this context. Returns the
    /// raw address, or None when the driver does not offer it or
    /// answers with an invalid sentinel. Call only while this context
    /// is current on the calling thread, as `wglGetProcAddress`
    /// requires. Instancing support builds on this getter.
    pub(super) fn extension(&self, name: &CStr) -> Option<usize> {
        debug_assert!(
            unsafe { wglGetCurrentContext() } == self.context,
            "extension lookup needs this context current"
        );
        // SAFETY: name is a valid C string from the caller.
        let proc = unsafe { wglGetProcAddress(name.as_ptr()) };
        valid_extension_proc(proc).then_some(proc)
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        // SAFETY: Each handle came from this context on this thread and
        // is released once here.
        unsafe {
            if !self.context.is_null() {
                if wglGetCurrentContext() == self.context {
                    wglMakeCurrent(null_mut(), null_mut());
                }
                wglDeleteContext(self.context);
            }
            if !self.hdc.is_null() {
                ReleaseDC(self.hwnd, self.hdc);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pixel_format_layout_matches_the_windows_abi() {
        assert_eq!(size_of::<PixelFormatDescriptor>(), 40);
        assert_eq!(align_of::<PixelFormatDescriptor>(), 4);
    }

    #[test]
    fn alpha_less_formats_rank_below_rgba8_depth16() {
        // SAFETY: All fields are plain numbers.
        let mut plain: PixelFormatDescriptor = unsafe { std::mem::zeroed() };
        plain.dw_flags = PFD_DRAW_TO_WINDOW | PFD_SUPPORT_OPENGL | PFD_DOUBLEBUFFER;
        plain.c_red_bits = 8;
        plain.c_green_bits = 8;
        plain.c_blue_bits = 8;
        plain.c_depth_bits = 24;
        // Score the reference format loosely. An alpha channel at
        // depth 16 must outrank the alpha-less format above.
        let mut rgba8 = plain;
        rgba8.c_alpha_bits = 8;
        rgba8.c_depth_bits = 16;
        assert!(format_rank(&rgba8) > format_rank(&plain));
        let mut shallow = rgba8;
        shallow.c_depth_bits = 0;
        assert!(format_rank(&rgba8) > format_rank(&shallow));
        let mut single = rgba8;
        single.dw_flags &= !PFD_DOUBLEBUFFER;
        assert!(format_rank(&rgba8) > format_rank(&single));
    }

    #[test]
    fn extension_proc_sentinels_are_invalid() {
        assert!(!valid_extension_proc(0));
        assert!(!valid_extension_proc(1));
        assert!(!valid_extension_proc(2));
        assert!(!valid_extension_proc(3));
        assert!(!valid_extension_proc(usize::MAX));
        assert!(valid_extension_proc(0x1000));
    }
}
