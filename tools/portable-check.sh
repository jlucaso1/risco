#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
cargo=${CARGO:-cargo}

# Portability gate for the core drawing modules. The library is
# linted for both targets with no `std` feature and warnings denied,
# and a minimal external consumer crate is checked against it, so a
# change that leaks `std` into the core, breaks the public API for
# embedded and wasm callers, or leaves a warning in the no_std
# configuration fails here instead of on their machines. Checks
# compile only. Nothing runs on either target.
features="drawing"
for target in wasm32-unknown-unknown thumbv7em-none-eabihf; do
    "$cargo" clippy --locked --lib --target "$target" \
        --no-default-features --features "$features" -- -D warnings
done

consumer=target/portable-consumer
mkdir -p "$consumer/src"
# A shared cache can put target outside the checkout.
cp rust-toolchain.toml "$consumer/"
root=$(pwd -P | jq -Rs 'rtrimstr("\n")')
cat > "$consumer/Cargo.toml" <<EOF
[package]
name = "risco-portable-consumer"
version = "0.0.0"
edition = "2024"

[dependencies]
risco = { path = $root, default-features = false, features = ["drawing"] }
EOF
cat > "$consumer/src/lib.rs" <<'EOF'
//! Minimal external consumer for the portability gate.
//!
//! It proves the public core API is usable from a `no_std` crate
//! that owns the framebuffer and the renderer. It draws into
//! borrowed memory with a stride, hands packed vertices back to
//! the caller, and builds a mesh, an image, a bitmap font and a
//! vector shape through the public API.
#![no_std]

extern crate alloc;

use alloc::vec::Vec;
use risco::{
    Batch, BitmapFont, DrawResult, Glyph, Image, Mesh, Point, Rect, SurfaceMut, Transform3D,
    Vertex,
};

/// Draw one panel into caller-owned premultiplied RGBA8 memory.
/// `stride` is the byte distance between rows and may exceed the
/// visible row. Padding bytes are never written.
pub fn draw_panel(
    framebuffer: &mut [u8],
    width: u32,
    height: u32,
    stride: usize,
) -> DrawResult {
    let mut surface = SurfaceMut::new(framebuffer, width, height, stride)?;
    surface.clear([9, 16, 33, 255]);
    let mut panel = Batch::default();
    panel
        .canvas()
        .rect(Rect::new(4., 4., 24., 12.), [255, 0, 0, 255])?;
    panel
        .canvas()
        .fill_circle(Point { x: 16., y: 16. }, 6., [255, 255, 255, 255])?;
    surface.draw_batch(&panel);
    Ok(())
}

/// Build triangles for a renderer the caller owns. Vertices are
/// packed 16-byte records, position first, then straight RGBA.
pub fn build_triangles() -> DrawResult<Vec<Vertex>> {
    let mut batch = Batch::default();
    batch
        .canvas()
        .rect(Rect::new(0., 0., 32., 32.), [87, 248, 206, 255])?;
    Ok(batch.vertices().to_vec())
}

/// Append one indexed quad instance to a spare batch.
pub fn append_quad(batch: &mut Batch) -> DrawResult {
    let quad = [
        Vertex::new([0., 0., 0.], [255; 4]),
        Vertex::new([2., 0., 0.], [255; 4]),
        Vertex::new([2., 2., 0.], [255; 4]),
        Vertex::new([0., 2., 0.], [255; 4]),
    ];
    let mesh = Mesh::new(&quad, &[0, 1, 2, 0, 2, 3])?;
    batch.mesh_instance(&mesh, Transform3D::IDENTITY)
}

/// Copy packed straight RGBA bytes into an owned image.
pub fn make_image(width: u32, height: u32, pixels: &[u8]) -> DrawResult<Image> {
    Image::new(width, height, pixels)
}

/// Validate a one-glyph bitmap font table owned by the caller.
pub fn make_font<'a>(glyphs: &'a [Glyph<'a>]) -> DrawResult<BitmapFont<'a>> {
    BitmapFont::new(glyphs, None)
}
EOF

for target in wasm32-unknown-unknown thumbv7em-none-eabihf; do
    (cd "$consumer" && "$cargo" check --target "$target")
done
