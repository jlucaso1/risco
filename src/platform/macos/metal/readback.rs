//! Compiled only into the instrumented graphics check.
use super::*;

pub(super) struct Capture {
    storage: Owned,
    pitch: usize,
    width: usize,
    len: usize,
}

#[repr(C)]
struct Triple(usize, usize, usize);
impl Capture {
    pub fn new(device: Id, [w, h]: [i32; 2]) -> DrawResult<Self> {
        let width = w as usize;
        let pitch = (width * 4).next_multiple_of(256);
        let len = pitch
            .checked_mul(h as usize)
            .ok_or(Error::CapacityOverflow)?;
        let storage =
            Owned::new(send!(device,c"newBufferWithLength:options:",usize=>len,usize=>0;Id))?;
        Ok(Self {
            storage,
            pitch,
            width,
            len,
        })
    }
    pub fn encode(&self, command: Id, target: Id) -> DrawResult {
        let copy = send!(command,c"blitCommandEncoder";Id);
        if copy == NIL {
            return Err(Error::Presentation);
        }
        send!(copy,c"copyFromTexture:sourceSlice:sourceLevel:sourceOrigin:sourceSize:toBuffer:destinationOffset:destinationBytesPerRow:destinationBytesPerImage:",
            Id=>target,usize=>0,usize=>0,Triple=>Triple(0,0,0),Triple=>Triple(self.width,self.len/self.pitch,1),Id=>self.storage.0,usize=>0,usize=>self.pitch,usize=>self.len);
        send!(copy, c"endEncoding");
        Ok(())
    }
    fn pixels(self) -> DrawResult<Vec<u8>> {
        let ptr = send!(self.storage.0,c"contents";*const u8);
        if ptr.is_null() {
            return Err(Error::Presentation);
        }
        // SAFETY: The shared buffer covers all padded rows and finish
        // has retired the blit before any read through this pointer.
        let mapped = unsafe { std::slice::from_raw_parts(ptr, self.len) };
        let mut rgba = Vec::new();
        for row in mapped.chunks_exact(self.pitch) {
            for &[b, g, r, a] in row[..self.width * 4].as_chunks::<4>().0 {
                rgba.extend_from_slice(&[r, g, b, a]);
            }
        }
        Ok(rgba)
    }
}
impl<const N: usize> Gpu<'_, N> {
    pub(in crate::platform) fn render_pixels(
        &mut self,
        frame: &Composition<'_, N>,
    ) -> DrawResult<Vec<u8>> {
        self.capture = Some(Capture::new(self.device.0, self.window.size())?);
        flag(self.layer.0, c"setFramebufferOnly:", false);
        self.render(
            frame,
            #[cfg(feature = "vulkan-damage")]
            None,
        )?;
        self.finish()?;
        self.capture.take().unwrap().pixels()
    }
}
