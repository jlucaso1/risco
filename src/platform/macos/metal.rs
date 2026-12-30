use super::*;
use crate::platform::shared::Attachments;
use crate::{Composition, Layer};
#[cfg(feature = "textures")]
#[path = "metal/texture.rs"]
mod texture;

type Matrix = [[f32; 4]; 4];
const BGRA8: usize = 80;
const DEPTH: usize = 250;
const IN_FLIGHT: usize = 3;

#[cfg(target_os = "macos")]
#[link(name = "Metal", kind = "framework")]
unsafe extern "C" {
    fn MTLCreateSystemDefaultDevice() -> Id;
}

fn attachment(desc: Id) -> Id {
    let colors = send!(desc,c"colorAttachments";Id);
    send!(colors,c"objectAtIndexedSubscript:",usize=>0;Id)
}
fn pipeline(
    device: Id,
    lib: Id,
    vert: &CStr,
    frag: &CStr,
    attachments: Attachments,
) -> DrawResult<Owned> {
    let desc = Owned::new(send!(alloc(c"MTLRenderPipelineDescriptor"),c"init";Id))?;
    let vs = Owned::new(send!(lib,c"newFunctionWithName:",Id=>string(vert);Id))?;
    let fs = Owned::new(send!(lib,c"newFunctionWithName:",Id=>string(frag);Id))?;
    send!(desc.0,c"setVertexFunction:",Id=>vs.0);
    send!(desc.0,c"setFragmentFunction:",Id=>fs.0);
    let color = attachment(desc.0);
    send!(color,c"setPixelFormat:",usize=>BGRA8);
    flag(color, c"setBlendingEnabled:", true);
    send!(color,c"setSourceRGBBlendFactor:",usize=>4);
    send!(color,c"setDestinationRGBBlendFactor:",usize=>5);
    send!(color,c"setSourceAlphaBlendFactor:",usize=>1);
    send!(color,c"setDestinationAlphaBlendFactor:",usize=>5);
    if attachments.depth() {
        send!(desc.0,c"setDepthAttachmentPixelFormat:",usize=>DEPTH);
    }
    let state = send!(device,c"newRenderPipelineStateWithDescriptor:error:",Id=>desc.0,*mut Id=>std::ptr::null_mut();Id);
    Owned::new(state).map_err(|_| Error::Presentation)
}
fn depth_state(device: Id, test: bool, write: bool) -> DrawResult<Owned> {
    let desc = Owned::new(send!(alloc(c"MTLDepthStencilDescriptor"),c"init";Id))?;
    send!(desc.0,c"setDepthCompareFunction:",usize=>if test {1}else{7});
    flag(desc.0, c"setDepthWriteEnabled:", write);
    Owned::new(send!(device,c"newDepthStencilStateWithDescriptor:",Id=>desc.0;Id))
}

#[derive(Default)]
struct Slot {
    pending: Option<Owned>,
    storage: Option<Owned>,
    capacity: usize,
}
impl Slot {
    fn retire(&mut self) -> DrawResult {
        if let Some(command) = self.pending.take() {
            send!(command.0, c"waitUntilCompleted");
            if send!(command.0,c"status";usize) != 4 {
                let error = send!(command.0,c"error";Id);
                let description = send!(error,c"description";Id);
                if let Some(message) = utf8(description) {
                    eprintln!("Metal submission failed ({message})");
                }
                return Err(Error::DeviceLost);
            }
        }
        Ok(())
    }
    fn prepare(&mut self, device: Id, bytes: usize) -> DrawResult<Id> {
        self.retire()?;
        if self.capacity < bytes {
            let length = bytes
                .checked_next_power_of_two()
                .ok_or(Error::CapacityOverflow)?;
            // StorageModeShared. The CPU never overwrites a slot until its
            // previous submission has completed.
            self.storage = Some(Owned::new(
                send!(device,c"newBufferWithLength:options:",usize=>length,usize=>0;Id),
            )?);
            self.capacity = length;
        }
        Ok(self.storage.as_ref().map_or(NIL, |b| b.0))
    }
}
struct Upload {
    buffer: Id,
    offset: usize,
}
impl Upload {
    fn push<T>(&mut self, items: &[T]) -> DrawResult<usize> {
        let at = self.offset;
        self.offset = advance(at, std::mem::size_of_val(items))?;
        if self.buffer != NIL && !items.is_empty() {
            let ptr = send!(self.buffer,c"contents";*mut u8);
            if ptr.is_null() || self.offset > send!(self.buffer,c"length";usize) {
                return Err(Error::CapacityOverflow);
            }
            // SAFETY: The mapped range was checked against the current
            // retired slot. Source slices are separate immutable draws.
            unsafe {
                std::ptr::copy_nonoverlapping(
                    items.as_ptr().cast::<u8>(),
                    ptr.add(at),
                    std::mem::size_of_val(items),
                );
            }
        }
        Ok(at)
    }
}
fn advance(at: usize, bytes: usize) -> DrawResult<usize> {
    at.checked_add(bytes)
        .and_then(|n| n.checked_add(15))
        .map(|n| n & !15)
        .ok_or(Error::CapacityOverflow)
}

pub(super) enum Target<'a> {
    #[cfg(all(feature = "metal", target_os = "macos"))]
    Window(&'a Connection),
    #[cfg(feature = "metal-host")]
    Host(&'a MetalTarget),
}
impl Target<'_> {
    fn size(&self) -> [i32; 2] {
        match self {
            #[cfg(all(feature = "metal", target_os = "macos"))]
            Self::Window(w) => w.size(),
            #[cfg(feature = "metal-host")]
            Self::Host(h) => h.size.get(),
        }
    }
    fn scale(&self) -> f64 {
        match self {
            #[cfg(all(feature = "metal", target_os = "macos"))]
            Self::Window(w) => f64::from(w.scale.get()),
            #[cfg(feature = "metal-host")]
            Self::Host(h) => h.scale.get(),
        }
    }
}

pub(in crate::platform) enum Submission {
    Submitted,
    #[cfg(all(target_os = "macos", feature = "metal"))]
    Deferred,
}

struct Depth {
    flat: Owned,
    world: Owned,
    backdrop: Owned,
    texture: Option<Owned>,
    #[cfg(feature = "mesh3d")]
    mesh: Owned,
}

pub(in crate::platform) struct Gpu<'a, const N: usize> {
    window: Target<'a>,
    layer: Owned,
    device: Owned,
    queue: Owned,
    plain: Owned,
    depth: Option<Depth>,
    extent: [i32; 2],
    slots: [Slot; IN_FLIGHT],
    #[cfg(all(
        risco_smoke,
        target_os = "macos",
        feature = "metal",
        all(feature = "soft", feature = "mesh3d", feature = "font-atlas")
    ))]
    capture: Option<readback::Capture>,
    current: usize,
    #[cfg(feature = "textures")]
    sampled: Owned,
    #[cfg(feature = "textures")]
    textures: texture::Store,
}

impl<'a, const N: usize> Gpu<'a, N> {
    #[cfg(all(feature = "metal", target_os = "macos"))]
    pub fn open(window: &'a Connection) -> DrawResult<Self> {
        let _pool = Pool::new();
        let layer = Owned::new(send!(alloc(c"CAMetalLayer"),c"init";Id))?;
        let gpu = Self::create(
            Target::Window(window),
            layer,
            window.driver.get() == FrameDriver::Timer,
            Attachments::ColorDepth,
        )?;
        send!(window.view.0,c"setLayer:",Id=>gpu.layer.0);
        flag(window.view.0, c"setWantsLayer:", true);
        if window.driver.get() == FrameDriver::Timer {
            window.driver.set(FrameDriver::Layer);
        }
        Ok(gpu)
    }

    pub(super) fn create(
        window: Target<'a>,
        layer: Owned,
        synchronized: bool,
        attachments: Attachments,
    ) -> DrawResult<Self> {
        let _pool = Pool::new();
        // SAFETY: Metal returns a retained default device or nil.
        let device =
            Owned::new(unsafe { MTLCreateSystemDefaultDevice() }).map_err(|_| Error::NoDevice)?;
        let d = device.0;
        let queue = Owned::new(send!(d,c"newCommandQueue";Id))?;

        send!(layer.0,c"setDevice:",Id=>d);
        send!(layer.0,c"setPixelFormat:",usize=>BGRA8);
        send!(layer.0,c"setMaximumDrawableCount:",usize=>IN_FLIGHT);
        flag(layer.0, c"setDisplaySyncEnabled:", synchronized);
        let source =
            CStr::from_bytes_with_nul(concat!(include_str!("metal/scene.metal"), "\0").as_bytes())
                .unwrap();
        let lib = send!(d,c"newLibraryWithSource:options:error:",Id=>string(source),Id=>NIL,*mut Id=>std::ptr::null_mut();Id);
        let lib = Owned::new(lib).map_err(|_| Error::Presentation)?;
        let gpu = Self {
            window,
            queue,
            layer,
            plain: pipeline(d, lib.0, c"plain", c"solid", attachments)?,
            depth: if attachments.depth() {
                Some(Depth {
                    flat: depth_state(d, false, false)?,
                    world: depth_state(d, true, true)?,
                    backdrop: depth_state(d, true, false)?,
                    texture: None,
                    #[cfg(feature = "mesh3d")]
                    mesh: pipeline(d, lib.0, c"mesh_vertex", c"solid", attachments)?,
                })
            } else {
                None
            },
            extent: [0; 2],
            slots: Default::default(),
            #[cfg(all(
                risco_smoke,
                target_os = "macos",
                feature = "metal",
                all(feature = "soft", feature = "mesh3d", feature = "font-atlas")
            ))]
            capture: None,
            current: 0,
            #[cfg(feature = "textures")]
            sampled: pipeline(d, lib.0, c"textured", c"sample_image", attachments)?,
            #[cfg(feature = "textures")]
            textures: texture::Store::new()?,
            device,
        };
        Ok(gpu)
    }
    pub fn finish(&mut self) -> DrawResult {
        for slot in &mut self.slots {
            slot.retire()?;
        }
        Ok(())
    }

    pub fn renderer(&self) -> &CStr {
        c"metal"
    }
    #[cfg(all(target_os = "macos", feature = "metal", feature = "blend"))]
    pub fn advanced_blend(&self) -> bool {
        false
    }

    #[cfg(feature = "metal-host")]
    pub(super) fn has_depth(&self) -> bool {
        self.depth.is_some()
    }

    fn resize(&mut self, size: [i32; 2]) -> DrawResult {
        send!(self.layer.0,c"setContentsScale:",f64=>self.window.scale());
        if self.extent == size {
            return Ok(());
        }
        if let Some(depth) = &mut self.depth {
            let desc = send!(get(c"MTLTextureDescriptor"),c"texture2DDescriptorWithPixelFormat:width:height:mipmapped:",usize=>DEPTH,usize=>size[0] as usize,usize=>size[1] as usize,ObjBool=>NO;Id);
            send!(desc,c"setStorageMode:",usize=>2);
            send!(desc,c"setUsage:",usize=>4);
            depth.texture = Some(Owned::new(
                send!(self.device.0,c"newTextureWithDescriptor:",Id=>desc;Id),
            )?);
        }
        send!(self.layer.0,c"setDrawableSize:",Size=>dimensions(size));
        self.extent = size;
        Ok(())
    }
    pub fn render(
        &mut self,
        frame: &Composition<'_, N>,
        #[cfg(feature = "vulkan-damage")] _damage: Option<&[crate::DamageRect]>,
    ) -> DrawResult {
        self.submit(frame).map(drop)
    }

    pub(in crate::platform) fn submit(
        &mut self,
        frame: &Composition<'_, N>,
    ) -> DrawResult<Submission> {
        let _pool = Pool::new();
        let size = self.window.size();
        if size.iter().any(|&v| v <= 0) {
            return Err(Error::InvalidWindow);
        }
        #[cfg(feature = "mesh3d")]
        crate::platform::validate_mesh_layers(frame)?;
        let mut count = Upload {
            buffer: NIL,
            offset: 0,
        };
        self.encode(NIL, frame, &mut count)?;
        self.resize(size)?;
        let buffer = self.slots[self.current].prepare(self.device.0, count.offset)?;
        let drawable = send!(self.layer.0,c"nextDrawable";Id);
        if drawable == NIL {
            return match self.window {
                #[cfg(all(target_os = "macos", feature = "metal"))]
                Target::Window(_) if cfg!(risco_smoke) => Err(Error::Presentation),
                #[cfg(all(target_os = "macos", feature = "metal"))]
                Target::Window(window) => Ok(window.defer_frame()),
                #[cfg(feature = "metal-host")]
                Target::Host(_) => Err(Error::DrawableUnavailable),
            };
        }
        let pass = send!(get(c"MTLRenderPassDescriptor"),c"renderPassDescriptor";Id);
        let color = attachment(pass);
        let target = send!(drawable,c"texture";Id);
        send!(color,c"setTexture:",Id=>target);
        send!(color,c"setLoadAction:",usize=>2);
        send!(color,c"setStoreAction:",usize=>1);
        let [r, g, b, a] = crate::color01(frame.clear);
        #[repr(C)]
        struct Clear(f64, f64, f64, f64);
        send!(color,c"setClearColor:",Clear=>Clear(r*a,g*a,b*a,a));
        if let Some(state) = &self.depth {
            let depth = send!(pass,c"depthAttachment";Id);
            send!(depth,c"setTexture:",Id=>state.texture.as_ref().unwrap().0);
            send!(depth,c"setLoadAction:",usize=>2);
            send!(depth,c"setStoreAction:",usize=>0);
            send!(depth,c"setClearDepth:",f64=>1.);
        }
        let command = send!(self.queue.0,c"commandBuffer";Id);
        let encoder = send!(command,c"renderCommandEncoderWithDescriptor:",Id=>pass;Id);
        if encoder == NIL {
            return Err(Error::Presentation);
        }
        let result = self.encode(encoder, frame, &mut Upload { buffer, offset: 0 });
        send!(encoder, c"endEncoding");
        result?;
        #[cfg(all(
            risco_smoke,
            target_os = "macos",
            feature = "metal",
            all(feature = "soft", feature = "mesh3d", feature = "font-atlas")
        ))]
        if let Some(capture) = &self.capture {
            capture.encode(command, target)?;
        }
        send!(command,c"presentDrawable:",Id=>drawable);
        self.slots[self.current].pending = Some(Owned::new(send!(command,c"retain";Id))?);
        send!(command, c"commit");
        self.current = (self.current + 1) % IN_FLIGHT;
        Ok(Submission::Submitted)
    }

    fn encode(&self, encoder: Id, frame: &Composition<'_, N>, upload: &mut Upload) -> DrawResult {
        let [w, h] = self.window.size().map(|v| v as u32);
        let screen = [
            [2. / w as f32, 0., 0., 0.],
            [0., 2. / h as f32, 0., 0.],
            [0., 0., -0.5, 0.],
            [-1., -1., 0.5, 1.],
        ];
        let world = || {
            frame
                .camera
                .validate()
                .map(|_| crate::perspective_matrix(w, h, frame.camera))
        };
        let states = || self.depth.as_ref().ok_or(Error::InvalidGeometry);
        let flat = self.depth.as_ref().map_or(NIL, |d| d.flat.0);
        for layer in &frame.layers {
            let bind = |pipeline: Id, depth: Id, matrix: Matrix, offset: usize, buffer: Id| {
                send!(encoder,c"setRenderPipelineState:",Id=>pipeline);
                if depth != NIL {
                    send!(encoder,c"setDepthStencilState:",Id=>depth);
                }
                send!(encoder,c"setVertexBuffer:offset:atIndex:",Id=>buffer,usize=>offset,usize=>0);
                send!(encoder,c"setVertexBytes:length:atIndex:",*const Matrix=>&matrix,usize=>64,usize=>1);
            };
            let draw = |first: usize, count: usize| send!(encoder,c"drawPrimitives:vertexStart:vertexCount:",usize=>3,usize=>first,usize=>count);
            match *layer {
                Layer::Empty => {}
                #[cfg(feature = "mesh3d")]
                Layer::IndexedWorld(mesh, instances, view) => {
                    if instances.is_empty() || mesh.indices().is_empty() {
                        continue;
                    }
                    let clip = match view {
                        Some(v) => crate::projected_matrix(w, h, v),
                        None => world()?,
                    };
                    let vertices = upload.push(mesh.vertices())?;
                    let indices = upload.push(mesh.indices())?;
                    let models = upload.push(instances)?;
                    if encoder != NIL {
                        let state = states()?;
                        bind(state.mesh.0, state.world.0, clip, vertices, upload.buffer);
                        send!(encoder,c"setVertexBuffer:offset:atIndex:",Id=>upload.buffer,usize=>models,usize=>2);
                        send!(encoder,c"drawIndexedPrimitives:indexCount:indexType:indexBuffer:indexBufferOffset:instanceCount:",usize=>3,usize=>mesh.indices().len(),usize=>1,Id=>upload.buffer,usize=>indices,usize=>instances.len());
                    }
                }
                _ => {
                    if let Some(batch) = layer.batch() {
                        if batch.vertices().is_empty() {
                            continue;
                        }
                        let (clip, depth) = match *layer {
                            Layer::Flat(_) => (screen, flat),
                            Layer::Backdrop(_) => {
                                let mut clip = screen;
                                clip[2] = [0.; 4];
                                clip[3][2] = crate::BACKDROP_DEPTH;
                                (clip, states()?.backdrop.0)
                            }
                            Layer::World(_) => (world()?, states()?.world.0),
                            #[cfg(feature = "mesh3d")]
                            Layer::WorldView(_, view) => {
                                (crate::projected_matrix(w, h, view), states()?.world.0)
                            }
                            _ => unreachable!(),
                        };
                        let offset = upload.push(batch.vertices())?;
                        if encoder != NIL {
                            bind(self.plain.0, depth, clip, offset, upload.buffer);
                            draw(0, batch.vertices().len());
                        }
                    }
                    #[cfg(feature = "textures")]
                    if let Some(batch) = layer.textured() {
                        if batch.vertices().is_empty() {
                            continue;
                        }
                        let (clip, depth) = match *layer {
                            Layer::TexturedFlat(_) => (screen, flat),
                            Layer::TexturedWorld(_) => (world()?, states()?.world.0),
                            #[cfg(feature = "mesh3d")]
                            Layer::TexturedWorldView(_, view) => {
                                (crate::projected_matrix(w, h, view), states()?.world.0)
                            }
                            _ => unreachable!(),
                        };
                        let offset = upload.push(batch.vertices())?;
                        if encoder != NIL {
                            bind(self.sampled.0, depth, clip, offset, upload.buffer);
                        }
                        for chunk in &batch.chunks {
                            let (texture, coverage) = self.textures.get(chunk.texture)?;
                            if encoder == NIL {
                                continue;
                            }
                            send!(encoder,c"setFragmentTexture:atIndex:",Id=>texture,usize=>0);
                            send!(encoder,c"setFragmentBytes:length:atIndex:",*const u32=>&coverage,usize=>4,usize=>0);
                            draw(chunk.first as usize, chunk.count as usize);
                        }
                    }
                }
            }
        }
        Ok(())
    }
}
impl<const N: usize> Drop for Gpu<'_, N> {
    fn drop(&mut self) {
        for slot in &mut self.slots {
            let _ = slot.retire();
        }
        #[cfg(all(target_os = "macos", feature = "metal"))]
        match self.window {
            Target::Window(window) => {
                send!(window.view.0,c"setLayer:",Id=>NIL);
                if window.driver.get() == FrameDriver::Layer {
                    window.driver.set(FrameDriver::Timer);
                }
            }
            #[cfg(feature = "metal-host")]
            Target::Host(_) => {}
        }
    }
}

#[cfg(all(
    risco_smoke,
    target_os = "macos",
    feature = "metal",
    all(feature = "soft", feature = "mesh3d", feature = "font-atlas")
))]
#[path = "metal/readback.rs"]
mod readback;
