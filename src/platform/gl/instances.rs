//! Indexed world layers reuse a context-local VAO and the most recent mesh.
use super::{Context, FLOAT, TRIANGLES, UNSIGNED_BYTE, UNSIGNED_INT, glGetError, glGetString};
use crate::{DrawResult, Error, Mesh, Transform3D, Vertex};
use std::{
    cell::{Cell, OnceCell},
    ffi::{CStr, c_void},
    ptr::null,
};

const VERSION: u32 = 0x1f02;
const EXTENSIONS: u32 = 0x1f03;
const VERTEX_PROGRAM: u32 = 0x8620;
const PROGRAM_FORMAT_ASCII: u32 = 0x8875;
const ARRAY: u32 = 0x8892;
const ELEMENTS: u32 = 0x8893;
const STATIC_DRAW: u32 = 0x88e4;
const STREAM_DRAW: u32 = 0x88e0;

// A compatibility vertex program keeps the fixed fragment stage and
// avoids initializing a GLSL compiler on the first dense layer. Compute
// projection * (view * model) column by column before applying position.
// Reassociating the products changes coverage at triangle edges.
const PROGRAM: &str = include_str!("instances.vp");

// WGL only exports OpenGL 1.1 directly. Addresses resolved on one context
// cannot be assumed to belong to the next one.
macro_rules! functions {
    ($($field:ident: $name:literal ($($arg:ty),*) $(-> $ret:ty)?;)+) => {
        struct Gl {
            $($field: unsafe extern "system" fn($($arg),*) $(-> $ret)?,)+
        }

        impl Gl {
            unsafe fn load(ctx: &Context) -> Option<Self> {
                Some(Self {
                    // SAFETY: Each symbol is paired with its GL signature. The
                    // owning context rejects invalid addresses before conversion.
                    $($field: unsafe {
                        type Entry = unsafe extern "system" fn($($arg),*) $(-> $ret)?;
                        std::mem::transmute::<usize, Entry>(ctx.extension($name)?)
                    },)+
                })
            }
        }
    }
}

functions! {
    gen_programs:c"glGenProgramsARB"(i32,*mut u32);
    bind_program:c"glBindProgramARB"(u32,u32);
    program_string:c"glProgramStringARB"(u32,u32,i32,*const c_void);
    gen_buffers:c"glGenBuffers"(i32,*mut u32);
    bind_buffer:c"glBindBuffer"(u32,u32);
    buffer_data:c"glBufferData"(u32,isize,*const c_void,u32);
    gen_arrays:c"glGenVertexArrays"(i32,*mut u32);
    bind_array:c"glBindVertexArray"(u32);
    enable:c"glEnableVertexAttribArray"(u32);
    pointer:c"glVertexAttribPointer"(u32,i32,u32,u8,i32,*const c_void);
    divisor:c"glVertexAttribDivisor"(u32,u32);
    draw:c"glDrawElementsInstanced"(u32,i32,u32,*const c_void,i32);
}

struct Pipeline {
    gl: Gl,
    program: u32,
    vao: u32,
    buffers: [u32; 3],
    mesh: Cell<u64>,
}

#[derive(Default)]
pub(super) struct Instances(OnceCell<Option<Pipeline>>);

// Test builds only. RISCO_GL_INSTANCING_MODE picks the path a dense
// group must take in GPU validation. Unset and "auto" keep the
// backend choice. "required" fails when the accelerated pipeline is
// unavailable. "legacy" forces the per-instance path. Any other
// value fails closed. The variable is read once, when the pipeline
// is first initialized, and the OnceCell caches the outcome.
#[cfg(test)]
const MODE_ENV: &str = "RISCO_GL_INSTANCING_MODE";

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TestMode {
    Auto,
    Required,
    Legacy,
    Invalid,
}

#[cfg(test)]
fn mode_from(value: Option<&std::ffi::OsStr>) -> TestMode {
    use std::ffi::OsStr;
    match value {
        None => TestMode::Auto,
        Some(v) if v == OsStr::new("auto") => TestMode::Auto,
        Some(v) if v == OsStr::new("required") => TestMode::Required,
        Some(v) if v == OsStr::new("legacy") => TestMode::Legacy,
        Some(_) => TestMode::Invalid,
    }
}

fn failure(code: u32) -> Error {
    match code {
        0x0505 => Error::OutOfMemory,
        _ => super::gl_failure(code),
    }
}

fn check() -> DrawResult {
    // SAFETY: Called only while the renderer owns the current context.
    match unsafe { glGetError() } {
        0 => Ok(()),
        code => Err(failure(code)),
    }
}

fn supports(version: &CStr, extensions: &CStr) -> bool {
    let mut parts = version.to_bytes().split(|b| *b == b'.' || *b == b' ');
    let mut number = || std::str::from_utf8(parts.next()?).ok()?.parse::<u32>().ok();
    let (Some(major), Some(minor)) = (number(), number()) else {
        return false;
    };
    (major, minor) >= (3, 3)
        && extensions
            .to_bytes()
            .split(|&b| b == b' ')
            .any(|ext| ext == b"GL_ARB_vertex_program")
}

impl Pipeline {
    unsafe fn create(ctx: &Context) -> DrawResult<Option<Self>> {
        // SAFETY: All handles belong to the current private context. The
        // attribute pointers are byte offsets in their bound buffers. The
        // context releases the program, VAO and buffers on teardown.
        unsafe {
            let version = glGetString(VERSION);
            let extensions = glGetString(EXTENSIONS);
            if version.is_null() || extensions.is_null() {
                check()?;
                return Ok(None);
            }
            if !supports(
                CStr::from_ptr(version.cast()),
                CStr::from_ptr(extensions.cast()),
            ) {
                return Ok(None);
            }
            let Some(gl) = Gl::load(ctx) else {
                return Ok(None);
            };
            let mut program = 0;
            (gl.gen_programs)(1, &mut program);
            check()?;
            if program == 0 {
                return Ok(None);
            }
            (gl.bind_program)(VERTEX_PROGRAM, program);
            (gl.program_string)(
                VERTEX_PROGRAM,
                PROGRAM_FORMAT_ASCII,
                PROGRAM.len() as i32,
                PROGRAM.as_ptr().cast(),
            );
            (gl.bind_program)(VERTEX_PROGRAM, 0);
            // ARB reports a rejected program as INVALID_OPERATION.
            match glGetError() {
                0 => {}
                0x0502 => return Ok(None),
                code => return Err(failure(code)),
            }
            let mut vao = 0;
            let mut buffers = [0; 3];
            (gl.gen_arrays)(1, &mut vao);
            (gl.gen_buffers)(3, buffers.as_mut_ptr());
            check()?;
            if vao == 0 || buffers.contains(&0) {
                return Err(Error::DrawFailed);
            }
            (gl.bind_array)(vao);
            (gl.bind_buffer)(ARRAY, buffers[0]);
            let stride = size_of::<Vertex>() as i32;
            (gl.pointer)(0, 3, FLOAT, 0, stride, null());
            (gl.pointer)(
                1,
                4,
                UNSIGNED_BYTE,
                1,
                stride,
                std::mem::offset_of!(Vertex, color) as *const c_void,
            );
            (gl.bind_buffer)(ELEMENTS, buffers[1]);
            (gl.bind_buffer)(ARRAY, buffers[2]);
            for i in 0..4 {
                let offset = i as usize * size_of::<[f32; 4]>();
                (gl.pointer)(
                    i + 2,
                    4,
                    FLOAT,
                    0,
                    size_of::<Transform3D>() as i32,
                    offset as *const c_void,
                );
                (gl.divisor)(i + 2, 1);
            }
            for i in 0..6 {
                (gl.enable)(i);
            }
            (gl.bind_array)(0);
            (gl.bind_buffer)(ARRAY, 0);
            check()?;
            Ok(Some(Self {
                gl,
                program,
                vao,
                buffers,
                mesh: Cell::new(0),
            }))
        }
    }

    unsafe fn submit(&self, mesh: &Mesh, models: &[Transform3D]) -> DrawResult {
        let count = i32::try_from(models.len()).map_err(|_| Error::CapacityOverflow)?;
        let gl = &self.gl;
        // SAFETY: Mesh validates every index and bounds the count by i32::MAX.
        // The driver copies each live slice before returning. The matrix layout
        // is transparent over four columns, one record per instance.
        unsafe {
            (gl.bind_array)(self.vao);
            if self.mesh.get() != mesh.id() {
                (gl.bind_buffer)(ARRAY, self.buffers[0]);
                (gl.buffer_data)(
                    ARRAY,
                    size_of_val(mesh.vertices()) as isize,
                    mesh.vertices().as_ptr().cast(),
                    STATIC_DRAW,
                );
                (gl.buffer_data)(
                    ELEMENTS,
                    size_of_val(mesh.indices()) as isize,
                    mesh.indices().as_ptr().cast(),
                    STATIC_DRAW,
                );
            }
            (gl.bind_buffer)(ARRAY, self.buffers[2]);
            (gl.buffer_data)(
                ARRAY,
                size_of_val(models) as isize,
                models.as_ptr().cast(),
                STREAM_DRAW,
            );
            (gl.bind_program)(VERTEX_PROGRAM, self.program);
            super::glEnable(VERTEX_PROGRAM);
            let result = check().and_then(|()| {
                self.mesh.set(mesh.id());
                #[cfg(test)]
                super::super::checks::draw(mesh.indices().len() * models.len());
                (gl.draw)(
                    TRIANGLES,
                    mesh.indices().len() as i32,
                    UNSIGNED_INT,
                    null(),
                    count,
                );
                check()
            });
            super::glDisable(VERTEX_PROGRAM);
            (gl.bind_program)(VERTEX_PROGRAM, 0);
            (gl.bind_array)(0);
            (gl.bind_buffer)(ARRAY, 0);
            result
        }
    }
}

impl Instances {
    /// The supplied context must be current and own this cache.
    pub(super) unsafe fn draw(
        &self,
        ctx: &Context,
        mesh: &Mesh,
        models: &[Transform3D],
    ) -> DrawResult {
        if models.len() >= 32 {
            if self.0.get().is_none() {
                // SAFETY: The renderer made this window's context current.
                #[cfg(not(test))]
                let _ = self.0.set(unsafe { Pipeline::create(ctx) }?);
                #[cfg(test)]
                {
                    let mode = mode_from(std::env::var_os(MODE_ENV).as_deref());
                    match mode {
                        TestMode::Legacy => {
                            let _ = self.0.set(None);
                        }
                        TestMode::Invalid => {
                            let _ = self.0.set(None);
                            return Err(Error::UnsupportedProfile);
                        }
                        TestMode::Auto | TestMode::Required => {
                            let created = unsafe { Pipeline::create(ctx) }?;
                            let missing = created.is_none();
                            let _ = self.0.set(created);
                            if missing && mode == TestMode::Required {
                                return Err(Error::UnsupportedProfile);
                            }
                        }
                    }
                }
            }
            if let Some(Some(pipeline)) = self.0.get() {
                return unsafe { pipeline.submit(mesh, models) };
            }
        }
        unsafe { super::submit_indexed(mesh, models) }
    }

    #[cfg(test)]
    pub(super) fn active(&self) -> bool {
        matches!(self.0.get(), Some(Some(_)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn instanced_attributes_and_vertex_program_are_both_required() {
        let extensions = c"GL_ARB_point_sprite GL_ARB_vertex_program GL_ARB_vertex_shader";
        assert!(supports(c"4.6 (Compatibility Profile) Mesa", extensions));
        assert!(supports(c"3.3.0", extensions));
        assert!(!supports(c"3.2", extensions));
        assert!(!supports(c"OpenGL ES 3.1", extensions));
        assert!(!supports(c"4.6", c"GL_ARB_vertex_program_extra"));
    }

    fn value(s: &str) -> Option<&std::ffi::OsStr> {
        Some(std::ffi::OsStr::new(s))
    }

    #[test]
    fn test_modes_parse_deterministically() {
        assert_eq!(mode_from(None), TestMode::Auto);
        assert_eq!(mode_from(value("auto")), TestMode::Auto);
        assert_eq!(mode_from(value("required")), TestMode::Required);
        assert_eq!(mode_from(value("legacy")), TestMode::Legacy);
        assert_eq!(mode_from(value("yes")), TestMode::Invalid);
        assert_eq!(mode_from(value("1")), TestMode::Invalid);
    }
}
