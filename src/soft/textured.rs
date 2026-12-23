//! Textured triangles for the soft renderer.
//!
//! The texture store lives in [`SoftState`](crate::SoftState): one
//! owned pixel copy per live handle, mirroring the GPU slots. A
//! composition validates every chunk handle before the clear, then
//! each textured triangle rasterizes here on the calling thread.
//! Textured layers do not dispatch to the worker pool, so their
//! pixels cannot depend on the strip count, and nothing in this
//! module allocates after the store copies below warmup.
//!
//! Sampling matches the Vulkan sampler state: linear filtering
//! with clamp to edge, no mipmaps. Texel centers sit at
//! `(i + 0.5) / size`, so `u` maps to `u * size - 0.5` in texel
//! space and clamps to the edge texels outside. Filtering runs on
//! straight texel values, then the interpolated tint multiplies
//! every channel, alpha included, and the product composites
//! source-over the destination in its storage format, converting
//! at the store exactly as the scalar flat and world fragments
//! do. Flat UVs interpolate affinely in screen space.
//! World UVs and tints interpolate perspective-correct through
//! inverse w, and depth interpolates affinely in NDC, matching the
//! plain world path. A triangle with a non-finite position or UV
//! draws nothing, and a world triangle with any vertex at or
//! behind the camera plane draws nothing, as plain world does.

use crate::offscreen::{
    PixelFormat, Target, blend_over_stored_straight, clamp_ceil_u32, clamp_floor_u32, edge_xy,
    top_left_xy, weights_at,
};
use crate::{DrawResult, Error, Texture, TexturedBatch, TexturedVertex};

use super::target::blend_src_over;
use alloc::vec::Vec;

/// Source-over one straight textured fragment over a stored
/// pixel, converting by the target storage format the way the
/// scalar world pixel does. Premultiplied storage blends in
/// logical RGBA order and converts back on store. Straight
/// storage enters the blend unmodified, so a fully transparent
/// fragment leaves its bytes alone.
fn blend_textured(pixel: &mut [u8; 4], src: [f64; 4], format: PixelFormat) {
    match format {
        PixelFormat::Rgba8Premultiplied => blend_src_over(pixel, src),
        PixelFormat::Bgra8Premultiplied => {
            let mut logical = format.load_premultiplied(*pixel);
            blend_src_over(&mut logical, src);
            *pixel = format.store_premultiplied(logical);
        }
        PixelFormat::Rgba8Straight | PixelFormat::Bgra8Straight => {
            blend_over_stored_straight(pixel, src, format.swap_rb());
        }
    }
}

/// What a soft texture slot holds. Image slots track their source
/// image. Coverage slots hold a built-in font page and never
/// update. Provider slots hold a generic coverage page the caller
/// replaces whole. Coverage and provider pixels sample the same
/// way; only the update rules differ.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SoftTextureKind {
    Image,
    #[cfg(any(feature = "vector-font", test))]
    Coverage,
    #[cfg(feature = "font-atlas")]
    Provider,
}

/// One soft texture slot. `pixels` holds straight RGBA bytes, or
/// one coverage byte per texel for a font slot, which samples as
/// white with coverage in alpha. `image_id` is zero for font slots,
/// which no image update can claim.
pub(crate) struct SoftTexture {
    pub(crate) generation: u32,
    pub(crate) alive: bool,
    pub(crate) image_id: u64,
    pub(crate) revision: u64,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) kind: SoftTextureKind,
    pub(crate) pixels: Vec<u8>,
}

/// Resolve one handle against a store, under the store session.
/// Mirrors the GPU slot rules: wrong session, dead slot and stale
/// generation all read as [`Error::InvalidTexture`].
pub(crate) fn resolve_texture(
    textures: &[SoftTexture],
    session: u64,
    texture: Texture,
) -> DrawResult<&SoftTexture> {
    if session == 0 || texture.session != session {
        return Err(Error::InvalidTexture);
    }
    textures
        .get(texture.slot as usize)
        .filter(|slot| slot.alive && slot.generation == texture.generation)
        .ok_or(Error::InvalidTexture)
}

fn axis(coord: f64, size: u32) -> (usize, usize, f64) {
    if size <= 1 || !coord.is_finite() {
        return (0, 0, 0.);
    }
    let scaled = (coord * f64::from(size) - 0.5).clamp(0., f64::from(size - 1));
    let low = scaled.floor() as usize;
    let high = (low + 1).min(size as usize - 1);
    (low, high, scaled - low as f64)
}

impl SoftTexture {
    fn texel(&self, x: usize, y: usize) -> [f64; 4] {
        // Multiplication by the rounded reciprocal differs from
        // division by 255 by under one ulp, far inside the
        // one-step byte tolerance of the blend rounding.
        const RECIPROCAL_255: f64 = 1. / 255.;
        if self.kind != SoftTextureKind::Image {
            let coverage = self.pixels[y * self.width as usize + x];
            [1., 1., 1., f64::from(coverage) * RECIPROCAL_255]
        } else {
            let start = (y * self.width as usize + x) * 4;
            core::array::from_fn(|c| f64::from(self.pixels[start + c]) * RECIPROCAL_255)
        }
    }

    /// Straight filtered texel at normalized coordinates, in
    /// `[0, 1]` channels. Coordinates outside the unit square clamp
    /// to the edge texels, as the Vulkan sampler does.
    pub(crate) fn sample(&self, u: f64, v: f64) -> [f64; 4] {
        let (x0, x1, fx) = axis(u, self.width);
        let (y0, y1, fy) = axis(v, self.height);
        let t00 = self.texel(x0, y0);
        let t10 = self.texel(x1, y0);
        let t01 = self.texel(x0, y1);
        let t11 = self.texel(x1, y1);
        let mut out = [0.; 4];
        for c in 0..4 {
            let top = t00[c] * (1. - fx) + t10[c] * fx;
            let bottom = t01[c] * (1. - fx) + t11[c] * fx;
            out[c] = top * (1. - fy) + bottom * fy;
        }
        out
    }
}

/// One flat textured vertex in rasterizer units: tint as f64
/// fractions of the packed bytes, UV widened to f64.
#[derive(Clone, Copy)]
struct TexNode {
    x: f64,
    y: f64,
    z: f64,
    tint: [f64; 4],
    uv: [f64; 2],
}

/// All three nodes of one triangle, or `None` when any vertex
/// fails the finite check [`tex_node`] applies.
fn tex_nodes(tri: &[TexturedVertex; 3]) -> Option<[TexNode; 3]> {
    let mut nodes = [TexNode {
        x: 0.,
        y: 0.,
        z: 0.,
        tint: [0.; 4],
        uv: [0.; 2],
    }; 3];
    for (node, vertex) in nodes.iter_mut().zip(tri.iter()) {
        *node = tex_node(vertex)?;
    }
    Some(nodes)
}

fn tex_node(vertex: &TexturedVertex) -> Option<TexNode> {
    if !vertex.position.iter().all(|v| v.is_finite()) || !vertex.uv.iter().all(|v| v.is_finite()) {
        return None;
    }
    Some(TexNode {
        x: f64::from(vertex.position[0]),
        y: f64::from(vertex.position[1]),
        z: f64::from(vertex.position[2]),
        tint: crate::color01(vertex.color),
        uv: [f64::from(vertex.uv[0]), f64::from(vertex.uv[1])],
    })
}

fn lerp_node(a: TexNode, b: TexNode, t: f64) -> TexNode {
    TexNode {
        x: a.x + (b.x - a.x) * t,
        y: a.y + (b.y - a.y) * t,
        z: a.z + (b.z - a.z) * t,
        tint: core::array::from_fn(|c| a.tint[c] + (b.tint[c] - a.tint[c]) * t),
        uv: [
            a.uv[0] + (b.uv[0] - a.uv[0]) * t,
            a.uv[1] + (b.uv[1] - a.uv[1]) * t,
        ],
    }
}

/// Clip a polygon against one Z plane, keeping the side the flat
/// scalar path keeps. Returns the kept vertex count in `out`.
fn clip_z(input: &[TexNode], plane: f64, above: bool, out: &mut [TexNode; 8]) -> usize {
    let distance = |node: &TexNode| {
        if above {
            node.z - plane
        } else {
            plane - node.z
        }
    };
    let mut count = 0;
    for i in 0..input.len() {
        let current = input[i];
        let previous = input[(i + input.len() - 1) % input.len()];
        let (dc, dp) = (distance(&current), distance(&previous));
        if dc >= 0. {
            if dp < 0. {
                out[count] = lerp_node(previous, current, dp / (dp - dc));
                count += 1;
            }
            out[count] = current;
            count += 1;
        } else if dp >= 0. {
            out[count] = lerp_node(previous, current, dp / (dp - dc));
            count += 1;
        }
    }
    count
}

impl Target<'_> {
    /// Every chunk handle in the batch must resolve in this
    /// target store. Runs before the composition clear, so a bad
    /// handle leaves the target untouched, as on the GPU.
    pub(crate) fn validate_textures(&self, batch: &TexturedBatch) -> DrawResult {
        for chunk in &batch.chunks {
            resolve_texture(self.textures, self.texture_session, chunk.texture)?;
        }
        Ok(())
    }

    pub(crate) fn draw_textured_flat(&mut self, batch: &TexturedBatch) {
        let textures = self.textures;
        for chunk in &batch.chunks {
            let Some(texture) = resolve_texture(textures, self.texture_session, chunk.texture).ok()
            else {
                continue;
            };
            let first = chunk.first as usize;
            let last = first + chunk.count as usize;
            let Some(vertices) = batch.vertices().get(first..last) else {
                continue;
            };
            for tri in vertices.as_chunks::<3>().0 {
                self.draw_textured_flat_triangle(tri, texture);
            }
        }
    }

    fn draw_textured_flat_triangle(&mut self, tri: &[TexturedVertex; 3], texture: &SoftTexture) {
        let Some(nodes) = tex_nodes(tri) else {
            return;
        };
        let min_z = nodes.iter().map(|n| n.z).fold(f64::INFINITY, f64::min);
        let max_z = nodes.iter().map(|n| n.z).fold(f64::NEG_INFINITY, f64::max);
        if max_z < -1. || min_z > 1. {
            return;
        }
        if min_z >= -1. && max_z <= 1. {
            self.rasterize_flat_textured(&nodes, texture);
            return;
        }
        let mut first = [
            nodes[0], nodes[1], nodes[2], nodes[0], nodes[0], nodes[0], nodes[0], nodes[0],
        ];
        let mut second = first;
        if min_z < -1. && max_z > 1. {
            let kept = clip_z(&first[..3], -1., true, &mut second);
            let count = clip_z(&second[..kept], 1., false, &mut first);
            self.rasterize_flat_polygon(&first[..count], texture);
        } else if min_z < -1. {
            let kept = clip_z(&first[..3], -1., true, &mut second);
            self.rasterize_flat_polygon(&second[..kept], texture);
        } else {
            let kept = clip_z(&first[..3], 1., false, &mut second);
            self.rasterize_flat_polygon(&second[..kept], texture);
        }
    }

    fn rasterize_flat_polygon(&mut self, polygon: &[TexNode], texture: &SoftTexture) {
        for i in 1..polygon.len().saturating_sub(1) {
            self.rasterize_flat_textured(&[polygon[0], polygon[i], polygon[i + 1]], texture);
        }
    }

    fn rasterize_flat_textured(&mut self, tri: &[TexNode; 3], texture: &SoftTexture) {
        let signed = edge_xy(tri[0].x, tri[0].y, tri[1].x, tri[1].y, tri[2].x, tri[2].y);
        if signed == 0. {
            return;
        }
        let nodes = if signed < 0. {
            [tri[0], tri[2], tri[1]]
        } else {
            *tri
        };
        let area = signed.abs();
        let inv_area = 1. / area;
        let xs = [nodes[0].x, nodes[1].x, nodes[2].x];
        let ys = [nodes[0].y, nodes[1].y, nodes[2].y];
        let top_left = [
            top_left_xy(xs[1], ys[1], xs[2], ys[2]),
            top_left_xy(xs[2], ys[2], xs[0], ys[0]),
            top_left_xy(xs[0], ys[0], xs[1], ys[1]),
        ];
        let x_start = clamp_floor_u32(xs.iter().copied().fold(f64::INFINITY, f64::min), self.width);
        let x_end = clamp_ceil_u32(
            xs.iter().copied().fold(f64::NEG_INFINITY, f64::max),
            self.width,
        );
        let y_start = clamp_floor_u32(
            ys.iter().copied().fold(f64::INFINITY, f64::min),
            self.height,
        )
        .max(self.strip_top);
        let y_end = clamp_ceil_u32(
            ys.iter().copied().fold(f64::NEG_INFINITY, f64::max),
            self.height,
        )
        .min(self.strip_bottom);
        for y in y_start..y_end {
            for x in x_start..x_end {
                let w = weights_at(xs, ys, f64::from(x) + 0.5, f64::from(y) + 0.5);
                let mut covered = true;
                for i in 0..3 {
                    if !(w[i] > 0. || (w[i] == 0. && top_left[i])) {
                        covered = false;
                        break;
                    }
                }
                if !covered {
                    continue;
                }
                let mut uv = [0.; 2];
                let mut tint = [0.; 4];
                for i in 0..3 {
                    let lambda = w[i] * inv_area;
                    uv[0] += lambda * nodes[i].uv[0];
                    uv[1] += lambda * nodes[i].uv[1];
                    for c in 0..4 {
                        tint[c] += lambda * nodes[i].tint[c];
                    }
                }
                let texel = texture.sample(uv[0], uv[1]);
                let src = core::array::from_fn(|c| texel[c] * tint[c]);
                let index = (y - self.y_offset) as usize * self.stride + x as usize * 4;
                let pixel = &mut self.pixels[index..index + 4].as_chunks_mut::<4>().0[0];
                blend_textured(pixel, src, self.format);
            }
        }
    }

    pub(crate) fn draw_textured_world(&mut self, batch: &TexturedBatch, proj: &super::Projection) {
        let matrix = super::projection_matrix(proj, self.width, self.height);
        let textures = self.textures;
        for chunk in &batch.chunks {
            let Some(texture) = resolve_texture(textures, self.texture_session, chunk.texture).ok()
            else {
                continue;
            };
            let first = chunk.first as usize;
            let last = first + chunk.count as usize;
            let Some(vertices) = batch.vertices().get(first..last) else {
                continue;
            };
            for tri in vertices.as_chunks::<3>().0 {
                self.draw_textured_world_triangle(tri, texture, &matrix);
            }
        }
    }

    fn draw_textured_world_triangle(
        &mut self,
        tri: &[TexturedVertex; 3],
        texture: &SoftTexture,
        matrix: &[[f32; 4]; 4],
    ) {
        let mut screen = [[0.; 2]; 3];
        let mut inv_w = [0.; 3];
        let mut depth = [0.; 3];
        let mut uv = [[0.; 2]; 3];
        let mut tint = [[0.; 4]; 3];
        for i in 0..3 {
            if !tri[i].uv.iter().all(|v| v.is_finite()) {
                return;
            }
            let Some(projected) =
                super::project_with_matrix(matrix, self.width, self.height, tri[i].position)
            else {
                return;
            };
            screen[i] = projected.screen;
            inv_w[i] = projected.inv_w;
            depth[i] = projected.depth;
            uv[i] = [f64::from(tri[i].uv[0]), f64::from(tri[i].uv[1])];
            tint[i] = crate::color01(tri[i].color);
        }
        let signed = edge_xy(
            screen[0][0],
            screen[0][1],
            screen[1][0],
            screen[1][1],
            screen[2][0],
            screen[2][1],
        );
        if signed == 0. {
            return;
        }
        let order = if signed < 0. { [0, 2, 1] } else { [0, 1, 2] };
        let reorder =
            |values: &[[f64; 2]; 3]| [values[order[0]], values[order[1]], values[order[2]]];
        let screen = reorder(&screen);
        let uv = reorder(&uv);
        let inv_w = [inv_w[order[0]], inv_w[order[1]], inv_w[order[2]]];
        let depth = [depth[order[0]], depth[order[1]], depth[order[2]]];
        let tint = [tint[order[0]], tint[order[1]], tint[order[2]]];
        let area = signed.abs();
        let inv_area = 1. / area;
        let xs = [screen[0][0], screen[1][0], screen[2][0]];
        let ys = [screen[0][1], screen[1][1], screen[2][1]];
        let top_left = [
            top_left_xy(xs[1], ys[1], xs[2], ys[2]),
            top_left_xy(xs[2], ys[2], xs[0], ys[0]),
            top_left_xy(xs[0], ys[0], xs[1], ys[1]),
        ];
        let x_start = clamp_floor_u32(xs.iter().copied().fold(f64::INFINITY, f64::min), self.width);
        let x_end = clamp_ceil_u32(
            xs.iter().copied().fold(f64::NEG_INFINITY, f64::max),
            self.width,
        );
        let y_start = clamp_floor_u32(
            ys.iter().copied().fold(f64::INFINITY, f64::min),
            self.height,
        )
        .max(self.strip_top);
        let y_end = clamp_ceil_u32(
            ys.iter().copied().fold(f64::NEG_INFINITY, f64::max),
            self.height,
        )
        .min(self.strip_bottom);
        for y in y_start..y_end {
            for x in x_start..x_end {
                let w = weights_at(xs, ys, f64::from(x) + 0.5, f64::from(y) + 0.5);
                let mut covered = true;
                for i in 0..3 {
                    if !(w[i] > 0. || (w[i] == 0. && top_left[i])) {
                        covered = false;
                        break;
                    }
                }
                if !covered {
                    continue;
                }
                let mut iw = 0.;
                let mut uvw = [0.; 2];
                let mut tintw = [0.; 4];
                let mut zw = 0.;
                for i in 0..3 {
                    let lambda = w[i] * inv_area;
                    iw += lambda * inv_w[i];
                    uvw[0] += lambda * uv[i][0] * inv_w[i];
                    uvw[1] += lambda * uv[i][1] * inv_w[i];
                    for c in 0..4 {
                        tintw[c] += lambda * tint[i][c] * inv_w[i];
                    }
                    zw += lambda * depth[i];
                }
                if !(iw.is_finite() && iw > 0.) || !(0. ..=1.).contains(&zw) {
                    continue;
                }
                let depth32 = zw as f32;
                let depth_index = (y - self.y_offset) as usize * self.width as usize + x as usize;
                if depth32 >= self.depth[depth_index] {
                    continue;
                }
                let sample = texture.sample(uvw[0] / iw, uvw[1] / iw);
                let mut src = [0.; 4];
                for c in 0..4 {
                    src[c] = sample[c] * (tintw[c] / iw);
                }
                let index = (y - self.y_offset) as usize * self.stride + x as usize * 4;
                let pixel = &mut self.pixels[index..index + 4].as_chunks_mut::<4>().0[0];
                blend_textured(pixel, src, self.format);
                self.depth[depth_index] = depth32;
                if depth32 < self.depth_min {
                    self.depth_min = depth32;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rgba(width: u32, height: u32, pixels: &[u8]) -> SoftTexture {
        SoftTexture {
            generation: 0,
            alive: true,
            image_id: 1,
            revision: 0,
            width,
            height,
            kind: SoftTextureKind::Image,
            pixels: pixels.to_vec(),
        }
    }

    #[test]
    fn sample_hits_texel_centers_and_clamps_outside() {
        let tex = rgba(2, 1, &[0, 0, 0, 255, 255, 255, 255, 255]);
        assert_eq!(tex.sample(0.25, 0.5), [0., 0., 0., 1.]);
        assert_eq!(tex.sample(0.75, 0.5), [1., 1., 1., 1.]);
        assert_eq!(tex.sample(-3., 9.), [0., 0., 0., 1.]);
        assert_eq!(tex.sample(4., -2.), [1., 1., 1., 1.]);
        // Midpoint between the two centers is the exact average.
        assert_eq!(tex.sample(0.5, 0.5), [0.5, 0.5, 0.5, 1.]);
    }

    #[test]
    fn sample_one_by_one_is_that_texel_everywhere() {
        let tex = rgba(1, 1, &[200, 100, 50, 128]);
        let want = [200. / 255., 100. / 255., 50. / 255., 128. / 255.];
        for uv in [[0., 0.], [0.5, 0.5], [1., 1.], [-2., 3.]] {
            assert_eq!(tex.sample(uv[0], uv[1]), want, "{uv:?}");
        }
    }

    #[test]
    fn coverage_samples_as_white_with_coverage_alpha() {
        let tex = SoftTexture {
            generation: 0,
            alive: true,
            image_id: 0,
            revision: 0,
            width: 2,
            height: 1,
            kind: SoftTextureKind::Coverage,
            pixels: vec![0, 255],
        };
        assert_eq!(tex.sample(0.25, 0.5), [1., 1., 1., 0.]);
        assert_eq!(tex.sample(0.75, 0.5), [1., 1., 1., 1.]);
        assert_eq!(tex.sample(0.5, 0.5), [1., 1., 1., 0.5]);
    }

    #[test]
    fn resolve_rejects_stale_dead_and_foreign_handles() {
        let textures = vec![rgba(1, 1, &[0; 4])];
        let good = Texture::new(7, 0, 0);
        assert!(resolve_texture(&textures, 7, good).is_ok());
        assert_eq!(
            resolve_texture(&textures, 7, Texture::new(7, 0, 1)).err(),
            Some(Error::InvalidTexture)
        );
        assert_eq!(
            resolve_texture(&textures, 7, Texture::new(8, 0, 0)).err(),
            Some(Error::InvalidTexture)
        );
        assert_eq!(
            resolve_texture(&textures, 0, good).err(),
            Some(Error::InvalidTexture)
        );
        assert_eq!(
            resolve_texture(&textures, 7, Texture::new(7, 9, 0)).err(),
            Some(Error::InvalidTexture)
        );
    }
}
