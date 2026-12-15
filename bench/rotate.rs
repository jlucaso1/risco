use risco::{RotationY, Vertex};
use std::io::{self, Read, Write};

fn main() -> io::Result<()> {
    let mut input = io::stdin().lock();
    let mut header = [0; 12];
    input.read_exact(&mut header)?;
    let rounds = u32::from_le_bytes(header[..4].try_into().unwrap());
    if !(1..=4096).contains(&rounds) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let rotation = RotationY::from_sin_cos(
        f32::from_le_bytes(header[4..8].try_into().unwrap()),
        f32::from_le_bytes(header[8..].try_into().unwrap()),
    );
    // Match the 64-byte alignment of the standalone IR buffer.
    let mut storage = vec![Vertex::default(); 131072 + 3];
    let offset = storage.as_ptr().align_offset(64);
    if offset > 3 {
        return Err(io::Error::other("cannot align vertex buffer"));
    }
    let vertices = &mut storage[offset..offset + 131072];
    input.read_exact(bytes(vertices))?;
    if input.read(&mut [0])? != 0 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    for _ in 0..rounds {
        rotation.apply(vertices);
    }
    io::stdout().lock().write_all(bytes(vertices))
}

fn bytes(vertices: &mut [Vertex]) -> &mut [u8] {
    // SAFETY: Vertex contains only f32 and u8 with no padding. Every bit pattern is valid.
    unsafe { std::slice::from_raw_parts_mut(vertices.as_mut_ptr().cast(), size_of_val(vertices)) }
}
