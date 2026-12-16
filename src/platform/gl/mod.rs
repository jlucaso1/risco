//! Shared OpenGL drawing over EGL on Linux and WGL on Windows.

#[cfg(target_os = "linux")]
mod egl;
#[cfg(feature = "instancing")]
mod instances;
#[cfg(target_os = "linux")]
use egl::Context;
#[cfg(target_os = "windows")]
mod wgl;
use super::Connection;
use crate::{Batch, Composition, DrawResult, Error, Layer, Vertex};
#[cfg(feature = "textures")]
use crate::{Image, ImageRect, Texture, TexturedBatch, TexturedVertex, texture::UploadPlan};
use std::{
    cell::Cell,
    ffi::{CStr, c_void},
};
#[cfg(target_os = "windows")]
use wgl::Context;

#[cfg_attr(target_os = "linux", link(name = "OpenGL"))]
#[cfg_attr(target_os = "windows", link(name = "opengl32"))]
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
    #[cfg(feature = "mesh3d")]
    fn glDrawElements(mode: u32, count: i32, kind: u32, indices: *const c_void);
    #[cfg(feature = "mesh3d")]
    fn glMultMatrixf(matrix: *const f32);
    #[cfg(feature = "mesh3d")]
    fn glPushMatrix();
    #[cfg(feature = "mesh3d")]
    fn glPopMatrix();
    fn glMatrixMode(mode: u32);
    fn glLoadIdentity();
    fn glOrtho(l: f64, r: f64, b: f64, t: f64, n: f64, f: f64);
    fn glFrustum(l: f64, r: f64, b: f64, t: f64, n: f64, f: f64);
    fn glTranslatef(x: f32, y: f32, z: f32);
    fn glRotatef(angle: f32, x: f32, y: f32, z: f32);
    #[cfg(feature = "textures")]
    fn glDisableClientState(array: u32);
    #[cfg(feature = "textures")]
    fn glGenTextures(count: i32, textures: *mut u32);
    #[cfg(feature = "textures")]
    fn glDeleteTextures(count: i32, textures: *const u32);
    #[cfg(feature = "textures")]
    fn glBindTexture(target: u32, texture: u32);
    #[cfg(feature = "textures")]
    fn glTexImage2D(
        target: u32,
        level: i32,
        internal_format: i32,
        width: i32,
        height: i32,
        border: i32,
        format: u32,
        kind: u32,
        pixels: *const c_void,
    );
    #[cfg(feature = "textures")]
    fn glTexSubImage2D(
        target: u32,
        level: i32,
        xoffset: i32,
        yoffset: i32,
        width: i32,
        height: i32,
        format: u32,
        kind: u32,
        pixels: *const c_void,
    );
    #[cfg(feature = "textures")]
    fn glTexParameteri(target: u32, name: u32, param: i32);
    #[cfg(feature = "textures")]
    fn glPixelStorei(name: u32, param: i32);
    #[cfg(feature = "textures")]
    fn glTexCoordPointer(size: i32, kind: u32, stride: i32, ptr: *const c_void);
    #[cfg(feature = "textures")]
    fn glGetIntegerv(name: u32, params: *mut i32);
}

const VERTEX_ARRAY: u32 = 0x8074;
const COLOR_ARRAY: u32 = 0x8076;
const ONE: u32 = 1;
const SRC_ALPHA: u32 = 0x0302;
const ONE_MINUS_SRC_ALPHA: u32 = 0x0303;
const RENDERER: u32 = 0x1f01;
const COLOR_BUFFER_BIT: u32 = 0x4000;
const DEPTH_BUFFER_BIT: u32 = 0x0100;
const FLOAT: u32 = 0x1406;
const UNSIGNED_BYTE: u32 = 0x1401;
#[cfg(feature = "mesh3d")]
const UNSIGNED_INT: u32 = 0x1405;
const TRIANGLES: u32 = 4;
#[cfg(any(feature = "textures", feature = "instancing", test, debug_assertions))]
const GL_CONTEXT_LOST: u32 = 0x0507;
const PROJECTION: u32 = 0x1701;
const MODELVIEW: u32 = 0x1700;
const DEPTH_TEST: u32 = 0x0b71;
const BLEND: u32 = 0x0be2;
#[cfg(feature = "textures")]
const RGBA: u32 = 0x1908;
#[cfg(feature = "textures")]
const RGBA8: i32 = 0x8058;
#[cfg(feature = "textures")]
const TEXTURE_2D: u32 = 0x0de1;
#[cfg(feature = "textures")]
const TEXCOORD_ARRAY: u32 = 0x8078;
#[cfg(feature = "textures")]
const TEXTURE_MIN_FILTER: u32 = 0x2801;
#[cfg(feature = "textures")]
const TEXTURE_MAG_FILTER: u32 = 0x2800;
#[cfg(feature = "textures")]
const TEXTURE_WRAP_S: u32 = 0x2802;
#[cfg(feature = "textures")]
const TEXTURE_WRAP_T: u32 = 0x2803;
#[cfg(feature = "textures")]
const LINEAR_FILTER: i32 = 0x2601;
#[cfg(feature = "textures")]
const CLAMP_TO_EDGE: i32 = 0x812f;
#[cfg(feature = "textures")]
const UNPACK_ALIGNMENT: u32 = 0x0cf5;
#[cfg(feature = "textures")]
const UNPACK_ROW_LENGTH: u32 = 0x0cf2;
#[cfg(feature = "textures")]
const MAX_TEXTURE_SIZE: u32 = 0x0d33;
// Legacy alpha formats from the system gl.h. Under the default
// GL_MODULATE environment an alpha texture keeps the primary color
// and modulates alpha by its texel alpha, so a font tint supplies
// the color and the texel supplies coverage. No environment state
// changes are needed.
#[cfg(all(feature = "textures", feature = "vector-font"))]
const ALPHA8: i32 = 0x803c;
#[cfg(all(feature = "textures", feature = "vector-font"))]
const ALPHA_FORMAT: u32 = 0x1906;
// GL errors that mean genuinely unsupported, as opposed to lost or
// out of memory, which must surface instead of falling back.
#[cfg(all(feature = "textures", feature = "vector-font"))]
const GL_INVALID_ENUM: u32 = 0x0500;
#[cfg(all(feature = "textures", feature = "vector-font"))]
const GL_INVALID_VALUE: u32 = 0x0501;

#[cfg(feature = "textures")]
struct GlTexture {
    // Real images take ids from 1 up, so zero marks a font slot with
    // no image source. Updates against it fail the id check.
    generation: u32,
    image_id: u64,
    revision: u64,
    name: u32,
    alive: bool,
}

enum View {
    Camera(crate::Camera),
    #[cfg(feature = "mesh3d")]
    Explicit(crate::Transform3D),
}

pub(super) struct Gpu<'a> {
    connection: &'a Connection,
    ctx: Context,
    #[cfg(feature = "instancing")]
    instances: instances::Instances,
    size: Cell<[i32; 2]>,
    #[cfg(test)]
    fail_next: Cell<Option<Error>>,
    #[cfg(feature = "textures")]
    session: u64,
    #[cfg(feature = "textures")]
    textures: Vec<GlTexture>,
    #[cfg(feature = "textures")]
    max_texture: i32,
}

#[cfg(any(feature = "textures", feature = "instancing", test, debug_assertions))]
fn gl_failure(code: u32) -> Error {
    if code == GL_CONTEXT_LOST {
        Error::DeviceLost
    } else {
        Error::DrawFailed
    }
}

impl<'a> Gpu<'a> {
    pub fn open(connection: &'a Connection) -> DrawResult<Self> {
        #[cfg(feature = "textures")]
        let session = crate::texture::next_id()?;
        let size = connection.size();
        let ctx = Context::create(connection, size)?;
        #[cfg(feature = "textures")]
        let max_texture = {
            let mut limit = 0;
            // SAFETY: The new context is current and the output is one integer.
            unsafe { glGetIntegerv(MAX_TEXTURE_SIZE, &mut limit) };
            limit
        };
        let gpu = Self {
            connection,
            ctx,
            #[cfg(feature = "instancing")]
            instances: instances::Instances::default(),
            size: Cell::new(size),
            #[cfg(test)]
            fail_next: Cell::new(None),
            #[cfg(feature = "textures")]
            session,
            #[cfg(feature = "textures")]
            textures: Vec::new(),
            #[cfg(feature = "textures")]
            max_texture,
        };
        // SAFETY: create made this context current on this thread.
        unsafe {
            glViewport(0, 0, size[0], size[1]);
            orthographic(size[0], size[1]);
            glEnable(BLEND);
            glEnableClientState(VERTEX_ARRAY);
            glEnableClientState(COLOR_ARRAY);
            // Source-over into premultiplied storage. Color scales
            // the straight source by its alpha, while alpha adds the
            // source alpha to the surviving destination share.
            gpu.ctx
                .apply_blend(SRC_ALPHA, ONE_MINUS_SRC_ALPHA, ONE, ONE_MINUS_SRC_ALPHA);
            if glGetError() != 0 {
                return Err(Error::UnsupportedProfile);
            }
            Ok(gpu)
        }
    }

    // Test-only one-shot loss. Every backend entry point that needs the
    // context funnels through make_current, so one hook covers drawing,
    // presentation and texture uploads without shipping-code branches.
    #[cfg(test)]
    pub(super) fn fail_next(&self, error: Error) {
        self.fail_next.set(Some(error));
    }

    // A nested window can leave another context current on this thread.
    fn make_current(&self) -> DrawResult {
        #[cfg(test)]
        if let Some(error) = self.fail_next.take() {
            return Err(error);
        }
        self.ctx.make_current()
    }

    #[cfg(all(test, feature = "instancing"))]
    pub(super) fn instancing_active(&self) -> bool {
        self.instances.active()
    }

    pub fn renderer(&self) -> &CStr {
        if self.make_current().is_err() {
            return c"unknown";
        }
        // GL owns the renderer string for the lifetime of this context.
        let ptr = unsafe { glGetString(RENDERER) };
        if ptr.is_null() {
            c"unknown"
        } else {
            unsafe { CStr::from_ptr(ptr.cast()) }
        }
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
        self.make_current()?;
        unsafe {
            if self.size.get() != [w, h] {
                self.ctx.resize(w, h)?;
                glViewport(0, 0, w, h);
                orthographic(w, h);
                self.size.set([w, h]);
            }
            #[cfg(feature = "textures")]
            self.validate(scene)?;
            #[cfg(feature = "mesh3d")]
            super::validate_mesh_layers(scene)?;
            let [r, g, b, a] = crate::premultiplied(scene.clear);
            glClearColor(r, g, b, a);

            glClear(COLOR_BUFFER_BIT | DEPTH_BUFFER_BIT);
            for &layer in &scene.layers {
                match layer {
                    Layer::Empty => {}
                    Layer::Flat(batch) => submit(batch)?,
                    #[cfg(feature = "textures")]
                    Layer::TexturedFlat(batch) => self.submit_textured(batch)?,
                    Layer::World(batch) if !batch.vertices().is_empty() => {
                        self.world_pass(View::Camera(scene.camera), w, h, |_| submit(batch))?
                    }
                    #[cfg(feature = "mesh3d")]
                    Layer::WorldView(batch, view) if !batch.vertices().is_empty() => {
                        self.world_pass(View::Explicit(*view), w, h, |_| submit(batch))?
                    }
                    #[cfg(feature = "mesh3d")]
                    Layer::IndexedWorld(mesh, instances, view)
                        if !instances.is_empty() && !mesh.indices().is_empty() =>
                    {
                        let view = view
                            .copied()
                            .map_or(View::Camera(scene.camera), View::Explicit);
                        self.world_pass(view, w, h, |_| {
                            #[cfg(feature = "instancing")]
                            {
                                self.instances.draw(&self.ctx, mesh, instances)
                            }
                            #[cfg(not(feature = "instancing"))]
                            {
                                submit_indexed(mesh, instances)
                            }
                        })?
                    }
                    #[cfg(feature = "textures")]
                    Layer::TexturedWorld(batch) if !batch.vertices().is_empty() => self
                        .world_pass(View::Camera(scene.camera), w, h, |gpu| {
                            gpu.submit_textured(batch)
                        })?,
                    Layer::World(_) => {}
                    #[cfg(feature = "mesh3d")]
                    Layer::WorldView(_, _) => {}
                    #[cfg(feature = "mesh3d")]
                    Layer::IndexedWorld(_, _, _) => {}
                    #[cfg(feature = "textures")]
                    Layer::TexturedWorld(_) => {}
                }
            }

            #[cfg(debug_assertions)]
            {
                let gl_error = glGetError();
                if gl_error != 0 {
                    return Err(gl_failure(gl_error));
                }
            }
            Ok(())
        }
    }

    pub fn present(&self) -> DrawResult {
        self.ctx.present()
    }

    fn world_pass(
        &self,
        view: View,
        w: i32,
        h: i32,
        draw: impl FnOnce(&Self) -> DrawResult,
    ) -> DrawResult {
        match view {
            View::Camera(camera) => camera.validate()?,
            #[cfg(feature = "mesh3d")]
            View::Explicit(_) => {}
        }
        // SAFETY: The context is current. The world state is fully
        // restored before the draw result propagates.
        unsafe {
            // Blending stays on so world fragments premultiply into
            // the same storage as flat layers. Depth decides which
            // fragments reach the blend.
            glEnable(DEPTH_TEST);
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
            match view {
                #[cfg(feature = "mesh3d")]
                View::Explicit(matrix) => glMultMatrixf(matrix.to_array().as_ptr()),
                View::Camera(camera) => {
                    glTranslatef(0., 0., -camera.distance);
                    glRotatef(camera.pitch_degrees, 1., 0., 0.);
                }
            }
            let result = draw(self);
            glLoadIdentity();
            orthographic(w, h);
            glDisable(DEPTH_TEST);
            result
        }
    }

    #[cfg(feature = "textures")]
    fn slot_ref(&self, texture: Texture) -> DrawResult<&GlTexture> {
        if texture.session() != self.session {
            return Err(Error::InvalidTexture);
        }
        self.textures
            .get(texture.slot() as usize)
            .filter(|slot| slot.alive && slot.generation == texture.generation())
            .ok_or(Error::InvalidTexture)
    }

    #[cfg(feature = "textures")]
    fn validate<const N: usize>(&self, scene: &Composition<'_, N>) -> DrawResult {
        for layer in &scene.layers {
            if let Layer::TexturedFlat(batch) | Layer::TexturedWorld(batch) = layer {
                for chunk in batch.chunks() {
                    self.slot_ref(chunk.texture)?;
                }
            }
        }
        Ok(())
    }

    // Find a dead slot to reuse, reserving room for a fresh one when
    // none is free. The slot is only filled by install_texture after
    // the upload succeeds.
    #[cfg(feature = "textures")]
    fn free_slot(&mut self) -> DrawResult<Option<usize>> {
        let slot = self
            .textures
            .iter()
            .position(|s| !s.alive && s.generation != u32::MAX);
        if slot.is_none() {
            self.textures
                .try_reserve(1)
                .map_err(|_| Error::OutOfMemory)?;
        }
        Ok(slot)
    }

    // Generate one texture name with linear filtering and clamp to
    // edge, leaving nothing bound.
    #[cfg(feature = "textures")]
    fn gen_texture(&self) -> DrawResult<u32> {
        self.make_current()?;
        let mut name = 0u32;
        // SAFETY: The context is current on this thread, `name` outlives
        // the call, and nothing else binds between gen and delete.
        unsafe {
            glGenTextures(1, &mut name);
            if name == 0 {
                return Err(gl_failure(glGetError()));
            }
            glBindTexture(TEXTURE_2D, name);
            glTexParameteri(TEXTURE_2D, TEXTURE_MIN_FILTER, LINEAR_FILTER);
            glTexParameteri(TEXTURE_2D, TEXTURE_MAG_FILTER, LINEAR_FILTER);
            glTexParameteri(TEXTURE_2D, TEXTURE_WRAP_S, CLAMP_TO_EDGE);
            glTexParameteri(TEXTURE_2D, TEXTURE_WRAP_T, CLAMP_TO_EDGE);
            glBindTexture(TEXTURE_2D, 0);
        }
        Ok(name)
    }

    #[cfg(feature = "textures")]
    fn install_texture(
        &mut self,
        slot: Option<usize>,
        name: u32,
        image_id: u64,
        revision: u64,
    ) -> DrawResult<Texture> {
        let (index, generation) = match slot {
            Some(index) => {
                let slot = &mut self.textures[index];
                slot.generation += 1;
                slot.image_id = image_id;
                slot.revision = revision;
                slot.name = name;
                slot.alive = true;
                (index, slot.generation)
            }
            None => {
                self.textures.push(GlTexture {
                    generation: 0,
                    image_id,
                    revision,
                    name,
                    alive: true,
                });
                (self.textures.len() - 1, 0)
            }
        };
        Ok(Texture::new(
            self.session,
            u32::try_from(index).map_err(|_| Error::CapacityOverflow)?,
            generation,
        ))
    }

    #[cfg(feature = "textures")]
    fn delete_texture(&self, name: u32) {
        // SAFETY: The name came from glGenTextures on this context and
        // is deleted once, on the creation failure path.
        unsafe {
            glDeleteTextures(1, &name);
        }
    }

    #[cfg(feature = "textures")]
    pub(super) fn create_texture(&mut self, image: &Image) -> DrawResult<Texture> {
        check_texture_size(image, self.max_texture)?;
        let slot = self.free_slot()?;
        let name = self.gen_texture()?;
        if let Err(error) = upload_texture(name, image) {
            self.delete_texture(name);
            return Err(error);
        }
        self.install_texture(slot, name, image.id(), image.revision())
    }

    #[cfg(all(feature = "textures", feature = "vector-font"))]
    pub(super) fn create_font_texture(
        &mut self,
        coverage: &crate::FontCoverage,
    ) -> DrawResult<Texture> {
        match (
            i32::try_from(coverage.width()),
            i32::try_from(coverage.height()),
        ) {
            (Ok(w), Ok(h))
                if self.max_texture >= 1 && w <= self.max_texture && h <= self.max_texture => {}
            _ => return Err(Error::InvalidImage),
        }
        let slot = self.free_slot()?;
        let name = self.gen_texture()?;
        if let Err(error) = upload_coverage(name, coverage) {
            self.delete_texture(name);
            return Err(error);
        }
        // Image id zero marks the slot as a font with no image source.
        self.install_texture(slot, name, 0, 0)
    }

    #[cfg(feature = "textures")]
    pub(super) fn update_texture(&mut self, texture: Texture, image: &Image) -> DrawResult {
        let (name, revision) = {
            let slot = self.slot_ref(texture)?;
            if slot.image_id != image.id() {
                return Err(Error::InvalidImage);
            }
            (slot.name, slot.revision)
        };
        // The plan is decided before touching the context, so an unchanged
        // texture stays a no-op even when the context is lost.
        let plan = image.upload_plan(revision);
        match plan {
            UploadPlan::Unchanged => return Ok(()),
            UploadPlan::Partial(rect) => {
                self.make_current()?;
                upload_partial(name, image, rect)?;
            }
            UploadPlan::Full => {
                self.make_current()?;
                upload_texture(name, image)?;
            }
        }
        self.textures[texture.slot() as usize].revision = image.revision();
        Ok(())
    }

    #[cfg(feature = "textures")]
    pub(super) fn destroy_texture(&mut self, texture: Texture) -> DrawResult {
        let name = self.slot_ref(texture)?.name;
        // A failed make_current propagates without mutating the slot. The
        // Renderer latches loss errors, and dropping the GPU releases the
        // name with its context.
        self.make_current()?;
        // SAFETY: The name came from glGenTextures on this context and is
        // deleted exactly once because the slot flips to dead below.
        unsafe {
            glDeleteTextures(1, &name);
        }
        let slot = &mut self.textures[texture.slot() as usize];
        slot.alive = false;
        slot.name = 0;
        Ok(())
    }

    #[cfg(feature = "textures")]
    fn submit_textured(&self, batch: &TexturedBatch) -> DrawResult {
        let vertices = batch.vertices();
        if vertices.is_empty() {
            return Ok(());
        }
        let stride = size_of::<TexturedVertex>() as i32;
        // SAFETY: All client arrays borrow the same repr(C) slice through
        // glDrawArrays. Texture names were validated before the clear.
        unsafe {
            glVertexPointer(3, FLOAT, stride, vertices.as_ptr().cast());
            glColorPointer(
                4,
                UNSIGNED_BYTE,
                stride,
                vertices
                    .as_ptr()
                    .byte_add(std::mem::offset_of!(TexturedVertex, color))
                    .cast(),
            );
            glEnable(TEXTURE_2D);
            glEnableClientState(TEXCOORD_ARRAY);
            // All three arrays start at vertex zero. glDrawArrays applies
            // the chunk's first vertex exactly once, to every array.
            glTexCoordPointer(
                2,
                FLOAT,
                stride,
                vertices
                    .as_ptr()
                    .byte_add(std::mem::offset_of!(TexturedVertex, uv))
                    .cast(),
            );
            let mut result = Ok(());
            for chunk in batch.chunks() {
                let (slot, first, count) = match (
                    self.slot_ref(chunk.texture),
                    i32::try_from(chunk.first),
                    i32::try_from(chunk.count),
                ) {
                    (Ok(slot), Ok(first), Ok(count)) => (slot, first, count),
                    (Err(error), _, _) => {
                        result = Err(error);
                        break;
                    }
                    _ => {
                        result = Err(Error::CapacityOverflow);
                        break;
                    }
                };
                glBindTexture(TEXTURE_2D, slot.name);
                #[cfg(test)]
                super::checks::draw(chunk.count as usize);
                glDrawArrays(TRIANGLES, first, count);
            }
            glBindTexture(TEXTURE_2D, 0);
            glDisableClientState(TEXCOORD_ARRAY);
            glDisable(TEXTURE_2D);
            result
        }
    }
}

#[cfg(feature = "textures")]
fn check_texture_size(image: &Image, max: i32) -> DrawResult {
    match (i32::try_from(image.width()), i32::try_from(image.height())) {
        (Ok(w), Ok(h)) if max >= 1 && w <= max && h <= max => Ok(()),
        _ => Err(Error::InvalidImage),
    }
}

/// Upload coverage as a legacy alpha8 texture under the default
/// GL_MODULATE environment. The compatibility profile this backend
/// requires (fixed function vertex arrays are core to every draw
/// here) keeps the primary color for alpha textures and modulates
/// alpha by the texel, so the tint supplies the color. Only an
/// invalid enum or value counts as genuinely unsupported and takes
/// the expanded RGBA fallback. Context loss and out of memory surface
/// at once. Every path unbinds before returning, allocation included.
#[cfg(all(feature = "textures", feature = "vector-font"))]
fn upload_coverage(name: u32, coverage: &crate::FontCoverage) -> DrawResult {
    let width = coverage.width() as i32;
    let height = coverage.height() as i32;
    // SAFETY: The context is current on this thread and every source
    // stays valid through its glTexImage2D call. Redefining the bound
    // texture with the fallback upload is defined by OpenGL.
    unsafe {
        glBindTexture(TEXTURE_2D, name);
        glPixelStorei(UNPACK_ALIGNMENT, 1);
        glTexImage2D(
            TEXTURE_2D,
            0,
            ALPHA8,
            width,
            height,
            0,
            ALPHA_FORMAT,
            UNSIGNED_BYTE,
            coverage.pixels().as_ptr().cast(),
        );
        let gl_error = glGetError();
        if gl_error == 0 {
            #[cfg(test)]
            super::checks::texture_upload(coverage.pixels().len());
            glBindTexture(TEXTURE_2D, 0);
            return Ok(());
        }
        if gl_error != GL_INVALID_ENUM && gl_error != GL_INVALID_VALUE {
            glBindTexture(TEXTURE_2D, 0);
            return Err(gl_failure(gl_error));
        }
        let rgba = match crate::vector_font::coverage_to_rgba(coverage.pixels()) {
            Ok(rgba) => rgba,
            Err(error) => {
                glBindTexture(TEXTURE_2D, 0);
                return Err(error);
            }
        };
        #[cfg(test)]
        super::checks::texture_upload(rgba.len());
        glTexImage2D(
            TEXTURE_2D,
            0,
            RGBA8,
            width,
            height,
            0,
            RGBA,
            UNSIGNED_BYTE,
            rgba.as_ptr().cast(),
        );
        let gl_error = glGetError();
        glBindTexture(TEXTURE_2D, 0);
        if gl_error != 0 {
            return Err(gl_failure(gl_error));
        }
    }
    Ok(())
}

#[cfg(feature = "textures")]
fn upload_texture(name: u32, image: &Image) -> DrawResult {
    // SAFETY: The context is current on this thread and the image bytes
    // stay valid through glTexImage2D. Redefining a bound texture is
    // defined by OpenGL even with draws still queued.
    unsafe {
        glBindTexture(TEXTURE_2D, name);
        glPixelStorei(UNPACK_ALIGNMENT, 1);
        upload(image);
        let gl_error = glGetError();
        glBindTexture(TEXTURE_2D, 0);
        if gl_error != 0 {
            return Err(gl_failure(gl_error));
        }
    }
    Ok(())
}

#[cfg(feature = "textures")]
fn upload_partial(name: u32, image: &Image, rect: ImageRect) -> DrawResult {
    #[cfg(test)]
    super::checks::texture_upload(rect.width as usize * rect.height as usize * 4);
    let offset = ((rect.y as usize * image.width() as usize) + rect.x as usize) * 4;
    // SAFETY: The context is current and the image bytes stay valid through
    // glTexSubImage2D. The rect was validated against the image size, its
    // dimensions fit i32 because create_texture checked them against
    // MAX_TEXTURE_SIZE, and UNPACK_ROW_LENGTH gives the source row stride.
    // Row length resets to zero before any later upload can observe it.
    unsafe {
        glBindTexture(TEXTURE_2D, name);
        glPixelStorei(UNPACK_ALIGNMENT, 1);
        glPixelStorei(UNPACK_ROW_LENGTH, image.width() as i32);
        glTexSubImage2D(
            TEXTURE_2D,
            0,
            rect.x as i32,
            rect.y as i32,
            rect.width as i32,
            rect.height as i32,
            RGBA,
            UNSIGNED_BYTE,
            image.pixels().as_ptr().add(offset).cast(),
        );
        glPixelStorei(UNPACK_ROW_LENGTH, 0);
        let gl_error = glGetError();
        glBindTexture(TEXTURE_2D, 0);
        if gl_error != 0 {
            return Err(gl_failure(gl_error));
        }
    }
    Ok(())
}

#[cfg(feature = "textures")]
unsafe fn upload(image: &Image) {
    #[cfg(test)]
    super::checks::texture_upload(image.pixels().len());
    // SAFETY: Image guarantees width * height * 4 bytes, nonzero dimensions.
    // Row zero is uploaded first, so v=0 samples the top image row on both
    // backends. Tight rows need alignment 1, set by the caller.
    unsafe {
        glTexImage2D(
            TEXTURE_2D,
            0,
            RGBA8,
            image.width() as i32,
            i32::try_from(image.height()).unwrap_or(i32::MAX),
            0,
            RGBA,
            UNSIGNED_BYTE,
            image.pixels().as_ptr().cast(),
        );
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

#[cfg(feature = "mesh3d")]
#[inline(never)]
unsafe fn submit_indexed(mesh: &crate::Mesh, instances: &[crate::Transform3D]) -> DrawResult {
    let vertices = mesh.vertices();
    let indices = mesh.indices();
    let count = i32::try_from(indices.len()).map_err(|_| Error::CapacityOverflow)?;
    let stride = size_of::<Vertex>() as i32;
    // SAFETY: Both client arrays and the index array borrow checked
    // mesh storage through this call. Every instance transform was
    // validated before the clear, and the matrix stack returns to
    // its entry depth after each instance.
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
        for instance in instances {
            let matrix = instance.to_array();
            glPushMatrix();
            glMultMatrixf(matrix.as_ptr());
            #[cfg(test)]
            super::checks::draw(indices.len());
            glDrawElements(TRIANGLES, count, UNSIGNED_INT, indices.as_ptr().cast());
            glPopMatrix();
        }
    }
    Ok(())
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

#[cfg(test)]
impl Gpu<'_> {
    pub(super) fn render_pixels<const N: usize>(
        &self,
        scene: &Composition<'_, N>,
    ) -> DrawResult<Vec<u8>> {
        #[cfg_attr(target_os = "linux", link(name = "OpenGL"))]
        #[cfg_attr(target_os = "windows", link(name = "opengl32"))]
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
    fn gl_context_loss_maps_to_device_lost() {
        assert_eq!(gl_failure(GL_CONTEXT_LOST), Error::DeviceLost);
        assert_eq!(gl_failure(0x0502), Error::DrawFailed);
        assert_eq!(gl_failure(0), Error::DrawFailed);
    }
}
