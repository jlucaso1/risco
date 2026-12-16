//! Indexed world layers reuse a context-local VAO and the most recent mesh.
use super::{Context, FLOAT, TRIANGLES, UNSIGNED_BYTE, UNSIGNED_INT, glGetError, glGetString};
use crate::{DrawResult, Error, Mesh, Transform3D, Vertex};
use std::{
    cell::{Cell, OnceCell},
    ffi::{CStr, c_void},
    ptr::null,
};

const VERSION: u32 = 0x1f02;
const VERTEX_SHADER: u32 = 0x8b31;
const FRAGMENT_SHADER: u32 = 0x8b30;
const COMPILE_STATUS: u32 = 0x8b81;
const LINK_STATUS: u32 = 0x8b82;
const ARRAY: u32 = 0x8892;
const ELEMENTS: u32 = 0x8893;
const STATIC_DRAW: u32 = 0x88e4;
const STREAM_DRAW: u32 = 0x88e0;

// Match the fixed-function evaluation order. Reassociating the products
// changes coverage at edges of small triangles.
const VERTEX: &CStr = c"#version 400 compatibility
layout(location=0) in vec3 position;
layout(location=1) in vec4 rgba;
layout(location=2) in mat4 model;
out vec4 color;
void main() {
    precise mat4 mv = gl_ModelViewMatrix * model;
    precise mat4 mvp = gl_ProjectionMatrix * mv;
    precise vec4 result = mvp * vec4(position, 1.0);
    gl_Position = result;
    color = rgba;
}
";
const FRAGMENT: &CStr = c"#version 400 compatibility
in vec4 color;
out vec4 result;
void main() { result = color; }
";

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
    create_shader:c"glCreateShader"(u32)->u32;
    source:c"glShaderSource"(u32,i32,*const *const std::ffi::c_char,*const i32);
    compile:c"glCompileShader"(u32);
    shader_status:c"glGetShaderiv"(u32,u32,*mut i32);
    delete_shader:c"glDeleteShader"(u32);
    create_program:c"glCreateProgram"()->u32;
    attach:c"glAttachShader"(u32,u32);
    link:c"glLinkProgram"(u32);
    program_status:c"glGetProgramiv"(u32,u32,*mut i32);
    use_program:c"glUseProgram"(u32);
    delete_program:c"glDeleteProgram"(u32);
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

fn check() -> DrawResult {
    // SAFETY: Called only while the renderer owns the current context.
    match unsafe { glGetError() } {
        0 => Ok(()),
        0x0505 => Err(Error::OutOfMemory),
        code => Err(super::gl_failure(code)),
    }
}

impl Gl {
    unsafe fn program(&self) -> DrawResult<u32> {
        // SAFETY: The context is current, both source strings are static,
        // and attached shaders live until program deletion after linking.
        unsafe {
            let program = (self.create_program)();
            if program == 0 {
                check()?;
                return Err(Error::UnsupportedProfile);
            }
            for (kind, source) in [(VERTEX_SHADER, VERTEX), (FRAGMENT_SHADER, FRAGMENT)] {
                let shader = (self.create_shader)(kind);
                if shader == 0 {
                    (self.delete_program)(program);
                    check()?;
                    return Err(Error::UnsupportedProfile);
                }
                (self.source)(shader, 1, &source.as_ptr(), null());
                (self.compile)(shader);
                let mut ok = 0;
                (self.shader_status)(shader, COMPILE_STATUS, &mut ok);
                if ok != 0 {
                    (self.attach)(program, shader);
                }
                (self.delete_shader)(shader);
                if ok == 0 {
                    (self.delete_program)(program);
                    check()?;
                    return Err(Error::UnsupportedProfile);
                }
            }
            (self.link)(program);
            let mut ok = 0;
            (self.program_status)(program, LINK_STATUS, &mut ok);
            if ok == 0 {
                (self.delete_program)(program);
                check()?;
                return Err(Error::UnsupportedProfile);
            }
            Ok(program)
        }
    }
}

fn supports(version: &CStr) -> bool {
    version
        .to_bytes()
        .split(|&c| c == b'.')
        .next()
        .and_then(|v| std::str::from_utf8(v).ok()?.parse::<u32>().ok())
        .is_some_and(|major| major >= 4)
}

impl Pipeline {
    unsafe fn create(ctx: &Context) -> DrawResult<Option<Self>> {
        // SAFETY: All handles belong to the current private context. The
        // attribute pointers are byte offsets in their bound buffers. The
        // context releases the program, VAO and buffers on teardown.
        unsafe {
            let version = glGetString(VERSION);
            if version.is_null() {
                check()?;
                return Ok(None);
            }
            if !supports(CStr::from_ptr(version.cast())) {
                return Ok(None);
            }
            let Some(gl) = Gl::load(ctx) else {
                return Ok(None);
            };
            let program = gl.program()?;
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
            (gl.use_program)(self.program);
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
            (gl.use_program)(0);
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
                let _ = self.0.set(unsafe { Pipeline::create(ctx) }?);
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
    fn precise_matrices_require_gl_four() {
        assert!(supports(c"4.6 (Compatibility Profile) Mesa"));
        assert!(supports(c"4.0"));
        assert!(!supports(c"3.3"));
        assert!(!supports(c"OpenGL ES 3.1"));
    }
}
