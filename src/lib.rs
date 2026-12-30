#![forbid(unsafe_op_in_unsafe_fn)]
#![cfg_attr(feature = "soft", feature(portable_simd))]
#![cfg_attr(
    all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "window"),
    doc = include_str!("../README.md")
)]
#![cfg_attr(
    not(all(
        any(target_os = "linux", target_os = "windows", target_os = "macos"),
        feature = "window"
    )),
    doc = "Retained 2D and 3D drawing batches, with optional native windows \
           and CPU, Vulkan and Metal renderers."
)]
#![cfg_attr(all(not(feature = "std"), not(test)), no_std)]

extern crate alloc;

#[cfg(all(
    any(target_os = "linux", target_os = "windows", target_os = "macos"),
    feature = "window"
))]
mod platform;
#[cfg(all(
    any(target_os = "linux", target_os = "windows", target_os = "macos"),
    feature = "window",
    feature = "soft-present"
))]
pub use platform::CpuFrame;
#[cfg(all(
    any(target_os = "linux", target_os = "windows", target_os = "macos"),
    feature = "wake"
))]
pub use platform::RedrawHandle;
#[cfg(all(any(target_os = "linux", target_os = "windows"), feature = "embed"))]
pub use platform::{BorrowedVulkan, ExternalRenderer, ExternalWindow};
#[cfg(all(
    any(target_os = "linux", target_os = "windows", target_os = "macos"),
    feature = "window"
))]
pub use platform::{
    Control, Decorations, Event, Frame, NativeHandle, Pacing, Renderer, Window, WindowCapabilities,
    WindowOptions, WindowState, run, run_with_options, with_window, with_window_options,
};
#[cfg(all(
    any(target_os = "linux", target_os = "windows", target_os = "macos"),
    feature = "input"
))]
pub use platform::{
    CursorShape, INPUT_QUEUE_CAPACITY, InputEvent, Key, PointerAxis, PointerButton, ResizeEdge,
};
#[cfg(all(
    any(target_os = "linux", target_os = "windows", target_os = "macos"),
    feature = "window",
    any(feature = "soft-present", feature = "vulkan-damage")
))]
pub use platform::{Damage, DamageRect};
#[cfg(all(
    any(target_os = "macos", target_os = "linux", windows),
    feature = "ime"
))]
pub use platform::{EditCommand, TextChunk};
#[cfg(all(
    any(target_os = "macos", target_os = "linux", windows),
    feature = "gestures"
))]
pub use platform::{Gesture, GesturePhase};
#[cfg(all(
    any(target_os = "linux", target_os = "windows", target_os = "macos"),
    feature = "window",
    feature = "soft-present"
))]
pub use platform::{with_cpu_window, with_cpu_window_options};

#[cfg(all(
    any(feature = "metal-host", feature = "vulkan-host"),
    not(feature = "window")
))]
#[path = "platform/portable.rs"]
mod platform;
#[cfg(feature = "vulkan-host")]
pub use platform::{CallingConvention, VulkanRenderer, VulkanTarget};
#[cfg(feature = "metal-host")]
pub use platform::{MetalRenderer, MetalTarget};

use alloc::vec::Vec;
use core::{
    num::{NonZeroU32, NonZeroUsize},
    ops::Range,
};
#[cfg(all(not(feature = "std"), not(test)))]
use float::Float as _;

#[cfg(feature = "tiles")]
mod tiles;
#[cfg(feature = "tiles")]
pub use tiles::{Tile, TileGrid, TileProvider, TileRenderer};
#[cfg(feature = "blend")]
mod blend;
#[cfg(feature = "blend")]
pub use blend::{Blend, BlendMode, composite};
#[cfg(feature = "color-space")]
mod color_space;
#[cfg(all(feature = "color-space", feature = "paint"))]
pub use color_space::ConvertedPaint;
#[cfg(feature = "color-space")]
pub use color_space::{
    AnyTaggedColor, ColorSpace, ColorSpaceTag, ConvertColor, DisplayP3, Identity, Linear, Srgb,
    TaggedColor,
};
#[cfg(all(feature = "color-space", feature = "blend"))]
pub use color_space::{ConvertedBlend, composite_converted};
mod canvas;
pub use canvas::{
    Canvas, Clipped, Mark, Point, Rect, RectId, RectRun, Size, Transform2D, Transformed,
};
#[cfg(feature = "mesh3d")]
mod mesh;
#[cfg(feature = "mesh3d")]
pub use mesh::{Mesh, Transform3D};
#[cfg(feature = "text")]
mod text;
#[cfg(feature = "text")]
pub use text::{BitmapFont, Glyph};
#[cfg(feature = "text-layout")]
mod layout;
#[cfg(feature = "text-layout")]
pub use layout::{Graphemes, graphemes};
#[cfg(feature = "font-provider")]
mod font_provider;
#[cfg(feature = "font-provider")]
pub use font_provider::{
    FontAtlas, FontMetrics, FontProvider, GlyphId, GlyphMetrics, ProviderGlyph,
};
mod error;
pub use error::Error;
mod float;
mod offscreen;
#[cfg(feature = "mask")]
pub use offscreen::AlphaMask;
#[cfg(feature = "soft")]
pub use offscreen::SoftState;
#[cfg(feature = "pixel")]
pub use offscreen::{
    Bgra8, Bgra8Straight, DrawState, Pixel, Rgba8, Rgba8Straight, Rgba16, Rgba32F, Surface,
};
pub use offscreen::{Offscreen, PixelFormat, SurfaceMut};
#[cfg(feature = "image")]
mod image;
#[cfg(any(feature = "paint", feature = "vector"))]
mod paint;
#[cfg(feature = "soft")]
mod soft;
#[cfg(feature = "soft-executor")]
pub use soft::SoftExecutor;
#[cfg(feature = "textures")]
mod texture;
#[cfg(feature = "vector")]
mod vector;
#[cfg(feature = "textures")]
pub use canvas::TextureCanvas;
#[cfg(feature = "image")]
pub use image::{Image, ImageRect};
#[cfg(feature = "external-image")]
mod external_image;
#[cfg(feature = "external-image")]
pub use external_image::{ExternalFormat, ExternalImage, ImageLease};
#[cfg(feature = "image-decode")]
mod image_decode;
#[cfg(feature = "image-decode")]
pub use image_decode::{
    DecodeLimits, ImageDecoder, ImageFormat, ImageInfo, decode_image, decode_image_with,
    probe_image,
};
#[cfg(feature = "paint")]
pub use paint::{GradientStop, LinearGradient, RadialGradient};
#[cfg(feature = "paint")]
pub use paint::{Paint, PaintFilter, Solid, TexturePaint};
#[cfg(feature = "textures")]
pub use texture::{Texture, TexturedBatch, TexturedVertex};
#[cfg(all(
    any(target_os = "linux", target_os = "windows", target_os = "macos"),
    feature = "vector-font"
))]
mod vector_font;
#[cfg(all(
    any(target_os = "linux", target_os = "windows", target_os = "macos"),
    feature = "vector-font"
))]
pub use vector_font::{
    CacheStats, DynGlyphInfo, DynamicFont, FontBudget, FontCoverage, GlyphPlacement,
    GlyphPlacements, ShapedGlyph, VectorFont, VectorGlyphInfo,
};

#[cfg(test)]
pub(crate) struct TestRng(u64);

#[cfg(test)]
impl TestRng {
    pub(crate) fn new(seed: u64) -> Self {
        Self(seed)
    }

    pub(crate) fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 32
    }

    pub(crate) fn below(&mut self, bound: usize) -> usize {
        (self.next() >> 1) as usize % bound
    }

    pub(crate) fn pick<'a, T>(&mut self, xs: &'a [T]) -> &'a T {
        &xs[self.below(xs.len())]
    }

    pub(crate) fn finite(&mut self) -> f32 {
        loop {
            let value = f32::from_bits(self.next() as u32);
            if value.is_finite() {
                return value;
            }
        }
    }

    pub(crate) fn int_in(&mut self, lo: i32, hi: i32) -> i32 {
        lo + self.below((hi - lo) as usize) as i32
    }
}

/// Result type returned by drawing, window and renderer calls.
pub type DrawResult<T = ()> = Result<T, Error>;

/// Straight RGBA bytes for vertices, clear colors, texels and tints.
///
/// Risco composites into premultiplied storage. Use [`Offscreen::write_straight`]
/// to convert a rendered image back to this format before uploading it.
pub type Color = [u8; 4];

/// Premultiply one straight color into unit float channels.
#[cfg(any(
    feature = "vulkan-host",
    all(any(target_os = "linux", target_os = "windows"), feature = "window")
))]
pub(crate) fn premultiplied(color: Color) -> [f32; 4] {
    let alpha = f32::from(color[3]) / 255.;
    [
        f32::from(color[0]) / 255. * alpha,
        f32::from(color[1]) / 255. * alpha,
        f32::from(color[2]) / 255. * alpha,
        alpha,
    ]
}

/// Convert stored premultiplied bytes back to straight bytes. Alpha
/// zero has no straight color to recover and becomes `[0, 0, 0, 0]`.
pub(crate) fn straight_bytes(color: Color) -> Color {
    let alpha = u16::from(color[3]);
    if alpha == 255 {
        return color;
    }
    if alpha == 0 {
        return [0, 0, 0, 0];
    }
    core::array::from_fn(|channel| {
        if channel == 3 {
            color[3]
        } else {
            ((u16::from(color[channel]) * 255 + alpha / 2) / alpha).min(255) as u8
        }
    })
}

/// Straight f64 channels of one color, widened from the f32
/// division by 255 the scalar paths apply to packed bytes, so a
/// stored byte reconstructs bit for bit.
pub(crate) fn color01(color: Color) -> [f64; 4] {
    core::array::from_fn(|i| f64::from(f32::from(color[i]) / 255.))
}

/// Every vertex alpha is 255. Interpolated fragment alpha is then
/// exactly one, where source-over writes the source unchanged.
#[cfg(any(
    feature = "vulkan-host",
    all(feature = "window", not(target_os = "macos"))
))]
#[inline]
pub(crate) fn vertices_opaque(vertices: &[Vertex]) -> bool {
    vertices.iter().all(|vertex| vertex.color[3] == 255)
}

/// Premultiply one straight color into stored RGBA8 bytes.
pub(crate) fn premultiplied_bytes(color: Color) -> Color {
    let alpha = u16::from(color[3]);
    core::array::from_fn(|channel| {
        if channel == 3 {
            color[3]
        } else {
            ((u16::from(color[channel]) * alpha + 127) / 255) as u8
        }
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
#[repr(C)]
/// One drawing vertex. The layout stays 16 bytes with position first.
pub struct Vertex {
    /// Coordinates in the unit of the layer that draws the batch. Flat layers
    /// use pixels with +Y down. World layers use camera units with +Y up.
    pub position: [f32; 3],
    /// RGBA bytes in red, green, blue and alpha order.
    pub color: Color,
}

const _: () = {
    assert!(size_of::<Vertex>() == 16);
    assert!(core::mem::offset_of!(Vertex, color) == 12);
    let journal = if cfg!(any(
        feature = "vulkan-host",
        all(
            any(target_os = "linux", target_os = "windows"),
            feature = "window"
        )
    )) {
        32
    } else {
        0
    };
    let scratch = if cfg!(feature = "mesh3d") {
        size_of::<Vec<Vertex>>()
    } else {
        0
    };
    let blend = if cfg!(feature = "blend") { 1 } else { 0 };
    // The vertex cap is a plain u32 plus its set flag, so the
    // blend byte packs into the same tail padding and a batch
    // keeps one size with or without the blend feature. The
    // trailing usize is the alignment slack that rounding the
    // packed fields up to the Vec alignment can add.
    let batch = size_of::<Vec<Vertex>>()
        + size_of::<usize>()
        + size_of::<Option<NonZeroU32>>()
        + size_of::<u32>()
        + size_of::<u32>()
        + 1
        + journal
        + scratch
        + blend
        + size_of::<usize>();
    assert!(size_of::<Batch>() <= batch);
    assert!(size_of::<Scene>() <= batch * 3 + 16);
};

impl Vertex {
    /// Build a vertex from a position and an RGBA color.
    pub const fn new(position: [f32; 3], color: Color) -> Self {
        Self { position, color }
    }
}

#[derive(Clone, Copy)]
/// Rotation around the Y axis. It stores a sine and cosine pair and
/// rotates only the X and Z coordinates of each vertex.
pub struct RotationY {
    sin: f32,
    cos: f32,
}

impl RotationY {
    /// Build a rotation from an angle in radians. The angle must be finite.
    #[inline]
    pub fn radians(angle: f32) -> Self {
        let (sin, cos) = angle.sin_cos();
        Self { sin, cos }
    }

    /// Build a rotation from an angle in degrees. The angle must be finite.
    /// Camera pitch uses degrees, so this matches that unit.
    #[inline]
    pub fn degrees(angle: f32) -> Self {
        Self::radians(angle.to_radians())
    }

    /// Pass a finite unit pair. A different magnitude scales the XZ plane.
    pub const fn from_sin_cos(sin: f32, cos: f32) -> Self {
        Self { sin, cos }
    }

    #[inline]
    /// Rotate the X and Z fields of each vertex in place. Y and color stay unchanged.
    pub fn apply(self, vertices: &mut [Vertex]) {
        // The detection macro exists only in std, so the AVX path
        // needs the std feature. Without it x86_64 uses the scalar
        // loop below, with identical results.
        #[cfg(all(target_arch = "x86_64", feature = "std"))]
        let vertices = if vertices.len() >= 4 && is_x86_feature_detected!("avx") {
            let (groups, tail) = vertices.as_chunks_mut::<4>();
            // SAFETY: AVX support includes OS register state and was checked above.
            unsafe {
                rotate_groups(groups, self.sin, self.cos);
            }
            tail
        } else {
            vertices
        };
        for v in vertices {
            let [x, _, z] = v.position;
            v.position[0] = self.cos * x + self.sin * z;
            v.position[2] = self.cos * z - self.sin * x;
        }
    }
}

#[cfg(all(target_arch = "x86_64", feature = "std"))]
#[target_feature(enable = "avx")]
unsafe fn rotate_groups(groups: &mut [[Vertex; 4]], sin: f32, cos: f32) {
    use std::arch::x86_64::*;
    let s = _mm256_set_ps(-sin, sin, -sin, sin, -sin, sin, -sin, sin);
    let c = _mm256_set1_ps(cos);
    // SAFETY: Each group is 64 contiguous bytes. Only the interleaved x,z
    // lanes enter arithmetic, so even RGBA patterns encoding NaNs survive.
    for group in groups {
        let ptr = group.as_mut_ptr().cast::<f32>();
        unsafe {
            let a = _mm256_loadu_ps(ptr);
            let b = _mm256_loadu_ps(ptr.add(8));
            let xz = _mm256_shuffle_ps::<0x88>(a, b);
            let yc = _mm256_shuffle_ps::<0xdd>(a, b);
            let zx = _mm256_permute_ps::<0xb1>(xz);
            let r = _mm256_add_ps(_mm256_mul_ps(c, xz), _mm256_mul_ps(s, zx));
            _mm256_storeu_ps(ptr, _mm256_unpacklo_ps(r, yc));
            _mm256_storeu_ps(ptr.add(8), _mm256_unpackhi_ps(r, yc));
        }
    }
}

/// Owned vertex storage for one layer. Append calls copy geometry into the
/// batch. Clearing keeps the allocation for reuse.
#[derive(Default)]
pub struct Batch {
    vertices: Vec<Vertex>,
    #[cfg(feature = "mesh3d")]
    scratch: Vec<Vertex>,
    retained: Option<NonZeroU32>,
    #[cfg(any(
        feature = "vulkan-host",
        all(any(target_os = "linux", target_os = "windows"), feature = "window")
    ))]
    upload: platform::RetainedUpload,
    key: Option<NonZeroUsize>,
    tracked: u32,
    // The vertex cap, meaningful only while `vertex_limit_set`
    // holds; unset means no cap beyond the ceiling growth
    // already enforced. A plain u32 plus the flag packs where
    // an `Option<u32>` spent eight bytes, leaving room for the
    // blend byte below in the same tail padding.
    vertex_limit: u32,
    vertex_limit_set: bool,
    // Blend mode for the whole batch. Only present with the
    // `blend` feature, and packed into the tail padding, so
    // the batch size is the same with or without it.
    #[cfg(feature = "blend")]
    blend_mode: BlendMode,
}

pub(crate) fn reserve_exact<T>(values: &mut Vec<T>, count: usize) -> DrawResult {
    values
        .try_reserve_exact(count)
        .map_err(|_| Error::OutOfMemory)
}

#[cfg(any(feature = "image", feature = "mesh3d"))]
pub(crate) fn try_vec_from_slice<T: Copy>(source: &[T]) -> DrawResult<Vec<T>> {
    let mut values = Vec::new();
    reserve_exact(&mut values, source.len())?;
    values.extend_from_slice(source);
    Ok(values)
}

pub(crate) fn try_vec_filled<T: Clone>(count: usize, value: T) -> DrawResult<Vec<T>> {
    let mut values = Vec::new();
    reserve_exact(&mut values, count)?;
    values.resize(count, value);
    Ok(values)
}

pub(crate) fn checked_rgba_bytes(width: u32, height: u32) -> Option<usize> {
    (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
}

#[cfg(any(
    feature = "textures",
    all(
        feature = "mesh3d",
        any(
            feature = "vulkan-host",
            all(feature = "window", not(target_os = "macos")),
            test
        )
    )
))]
pub(crate) fn mint_id(counter: &core::sync::atomic::AtomicU64) -> DrawResult<u64> {
    use core::sync::atomic::Ordering;
    counter
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
        .ok()
        .filter(|&n| n != 0)
        .ok_or(Error::CapacityOverflow)
}

#[cold]
fn grow_vertices_capped<T>(
    vertices: &mut Vec<T>,
    additional: usize,
    max_capacity: usize,
) -> DrawResult {
    let len = vertices.len();
    let required = len.checked_add(additional).ok_or(Error::CapacityOverflow)?;
    // Round the required count on resize so a small change cannot double
    // an arbitrary initial allocation.
    let capacity = vertices.capacity();
    if required > max_capacity {
        return Err(Error::CapacityOverflow);
    }
    let target = if capacity == 0 {
        required
    } else {
        required
            .checked_next_power_of_two()
            .ok_or(Error::CapacityOverflow)?
            .min((capacity * 2).max(required))
    };
    reserve_exact(vertices, target.min(max_capacity) - len)
}

impl Batch {
    // Only append operations may run here. Truncating through the public API
    // would invalidate live handles and retention even on an empty suffix.
    fn try_append<T>(&mut self, emit: impl FnOnce(&mut Self) -> DrawResult<T>) -> DrawResult<T> {
        let start = self.vertices.len();
        let result = emit(self);
        if result.is_err() {
            self.vertices.truncate(start);
        }
        result
    }

    /// Ensures that at least this many more triangles fit without reallocating.
    /// Each quad or rectangle takes two triangles. Clearing the batch keeps the storage.
    /// A vertex limit set with [`Batch::set_vertex_limit`] bounds the
    /// reservation too, so reserving past the limit fails the same way
    /// appending past it does.
    pub fn reserve_triangles(&mut self, additional: usize) -> DrawResult {
        let additional = additional.saturating_mul(3);
        if additional == 0 {
            return Ok(());
        }
        self.grow_for(additional)
    }

    /// The vertex cap set with [`Batch::set_vertex_limit`], or `None`
    /// when the batch has no cap past the usual `u32` ceiling.
    pub fn vertex_limit(&self) -> Option<usize> {
        self.vertex_limit_set.then_some(self.vertex_limit as usize)
    }

    /// Blend mode this batch draws with. The default is
    /// [`BlendMode::SourceOver`]. Requires the `blend` feature.
    #[cfg(feature = "blend")]
    pub fn blend_mode(&self) -> BlendMode {
        self.blend_mode
    }

    /// Set the blend mode for every triangle in this batch.
    /// Requires the `blend` feature.
    ///
    /// The mode is batch state, not vertex state: changing it
    /// uploads nothing and the next draw uses the new mode, so a
    /// retained batch can switch modes between frames. A
    /// non-source-over mode draws flat and backdrop layers on the
    /// CPU targets through the scalar rasterizer. CPU world
    /// layers reject it with [`Error::UnsupportedBlend`] before
    /// drawing, and so does the Vulkan renderer unless the
    /// `blend-gpu` feature is enabled and the device offers
    /// coherent advanced blending, where flat, backdrop and
    /// world layers all draw in the mode. Clearing the batch
    /// keeps the mode, like the vertex limit.
    #[cfg(feature = "blend")]
    pub fn set_blend_mode(&mut self, mode: BlendMode) {
        self.blend_mode = mode;
    }

    /// Cap how many vertices this batch may hold.
    ///
    /// The default is no cap past the `u32` ceiling growth already
    /// enforces. Targets with a fixed memory budget can set a cap so
    /// that drawing past it fails with [`Error::CapacityOverflow`]
    /// and leaves the batch unchanged instead of growing without
    /// bound. Plain appends, mesh instances and
    /// [`Batch::reserve_triangles`] all honor the cap, and growth
    /// allocation never passes it. Setting a cap below the current
    /// vertex count frees nothing. The storage stays allocated for
    /// reuse, and appends fail while the count is at or past the cap
    /// until the batch is truncated or cleared below it. `None`
    /// removes the cap. A cap above `u32::MAX` returns
    /// [`Error::CapacityOverflow`] and changes nothing. The reusable
    /// mesh scratch buffer is sized by the mesh being drawn and is
    /// not counted against the cap.
    pub fn set_vertex_limit(&mut self, limit: Option<usize>) -> DrawResult {
        match limit {
            Some(limit) => {
                self.vertex_limit = u32::try_from(limit).map_err(|_| Error::CapacityOverflow)?;
                self.vertex_limit_set = true;
            }
            None => self.vertex_limit_set = false,
        }
        Ok(())
    }

    #[cold]
    fn check_vertex_limit(&self, additional: usize) -> DrawResult {
        let required = self
            .vertices
            .len()
            .checked_add(additional)
            .ok_or(Error::CapacityOverflow)?;
        // An unset cap is the u32 ceiling itself, so callers
        // may check unconditionally.
        let limit = if self.vertex_limit_set {
            self.vertex_limit
        } else {
            u32::MAX
        };
        if required > limit as usize {
            return Err(Error::CapacityOverflow);
        }
        Ok(())
    }

    fn grow_for(&mut self, additional: usize) -> DrawResult {
        if self.vertex_limit_set {
            self.check_vertex_limit(additional)?;
        }
        if additional > self.vertices.capacity() - self.vertices.len() {
            let max = if self.vertex_limit_set {
                self.vertex_limit as usize
            } else {
                u32::MAX as usize
            };
            grow_vertices_capped(&mut self.vertices, additional, max)?;
        }
        Ok(())
    }

    /// Keep the current geometry through frame resets. Appending or
    /// shortening above tracked geometry makes the batch transient until
    /// the next `retain`, which then uploads only the changed suffix: the
    /// prefix kept its key, and every prefix edit since was journaled.
    /// Clearing, or shortening through tracked geometry, drops the key
    /// and the next `retain` uploads the whole batch again.
    pub fn retain(&mut self) {
        if let Some(len) = u32::try_from(self.vertices.len())
            .ok()
            .and_then(NonZeroU32::new)
            && self.retained != Some(len)
        {
            let previous = self.retained.replace(len);
            #[cfg(not(any(
                feature = "vulkan-host",
                all(any(target_os = "linux", target_os = "windows"), feature = "window")
            )))]
            let _ = previous;
            #[cfg(any(
                feature = "vulkan-host",
                all(any(target_os = "linux", target_os = "windows"), feature = "window")
            ))]
            match previous {
                Some(old) if self.key.is_some() => {
                    // Truncation already journaled its suffix. Journaling
                    // the length delta covers appends past the old end.
                    let (old, new) = (old.get() as usize, len.get() as usize);
                    self.upload.mark(old.min(new)..old.max(new));
                }
                _ => {
                    // A missing key after exhaustion forces a full copy
                    // on each draw.
                    let fresh = self.key.is_none();
                    let _ = self.ensure_key();
                    self.upload.reset(fresh);
                }
            }
        }
    }

    /// Identity of the retained contents for opacity caching: the
    /// unique batch key, the upload journal version and the vertex
    /// count. Present only while the batch is retained at its
    /// retained length, when every content change has journaled a
    /// version bump. At the version ceiling the stamp disappears so
    /// callers rescan instead of trusting a saturated counter.
    #[cfg(any(
        feature = "vulkan-host",
        all(any(target_os = "linux", target_os = "windows"), feature = "window")
    ))]
    pub(crate) fn retain_stamp(&self) -> Option<(NonZeroUsize, u32, u32)> {
        let version = self.upload.version_now();
        if self.retained() && version != u32::MAX {
            let len = u32::try_from(self.vertices.len()).ok()?;
            Some((self.key?, version, len))
        } else {
            None
        }
    }

    #[inline]
    fn retained(&self) -> bool {
        self.retained
            .is_some_and(|len| len.get() as usize == self.vertices.len())
    }

    /// Append one triangle. Positions are stored as given.
    pub fn triangle(&mut self, points: [Vertex; 3]) -> DrawResult {
        self.append(&points)
    }

    /// Appends complete triangles in order. The batch owns the copy.
    /// Positions are stored as given.
    #[inline]
    pub fn triangles(&mut self, triangles: &[[Vertex; 3]]) -> DrawResult {
        self.append(triangles.as_flattened())
    }

    fn append(&mut self, vertices: &[Vertex]) -> DrawResult {
        self.grow_for(vertices.len())?;
        self.vertices.extend_from_slice(vertices);
        Ok(())
    }

    /// Append a quad as two triangles in `a, b, c, a, c, d` order.
    /// Positions are stored as given.
    pub fn quad(&mut self, [a, b, c, d]: [Vertex; 4]) -> DrawResult {
        self.append(&[a, b, c, a, c, d])
    }

    /// Append an axis-aligned rectangle. Coordinates use the layer unit the
    /// batch will be submitted with. The raw call stores values as given,
    /// including negative sizes and non-finite coordinates, with the same
    /// behavior in debug and release builds. `Canvas::rect` validates
    /// before delegating here. Zero width or height draws a degenerate
    /// rectangle, which progress bars rely on.
    pub fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, color: Color) -> DrawResult {
        let corner = |x, y| Vertex::new([x, y, 0.], color);
        self.quad([
            corner(x, y),
            corner(x + w, y),
            corner(x + w, y + h),
            corner(x, y + h),
        ])
    }

    /// Append an axis-aligned rectangle painted by sampling `paint`
    /// at its four corners. Raw like [`Batch::rect`]: values are
    /// stored as given, including negative sizes and non-finite
    /// coordinates, and the paint is sampled at the corners as
    /// written. `Canvas::rect_paint` validates before delegating to
    /// the checked path. Subdivide with
    /// `Canvas::rect_paint_grid` when the paint varies piecewise or
    /// nonlinearly across the rectangle.
    #[cfg(feature = "paint")]
    pub fn rect_paint<P: Paint + ?Sized>(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        paint: &P,
    ) -> DrawResult {
        let corner = |x, y| Vertex::new([x, y, 0.], paint.sample(Point { x, y }));
        self.quad([
            corner(x, y),
            corner(x + w, y),
            corner(x + w, y + h),
            corner(x, y + h),
        ])
    }

    /// Append one indexed mesh instance transformed by `transform`.
    /// Triangles keep index order. A non-finite transform returns
    /// [`Error::InvalidGeometry`] and appends nothing.
    #[cfg(feature = "mesh3d")]
    pub fn mesh_instance(&mut self, mesh: &Mesh, transform: Transform3D) -> DrawResult {
        self.mesh_instances(mesh, core::slice::from_ref(&transform))
    }

    /// Append indexed mesh instances in slice order, expanding each
    /// snapshot into the plain triangle soup the renderer draws.
    /// Every transform is checked before space is reserved, so a
    /// rejected call leaves the batch unchanged. Growth happens at
    /// most once, before the first vertex is written.
    #[cfg(feature = "mesh3d")]
    pub fn mesh_instances(&mut self, mesh: &Mesh, instances: &[Transform3D]) -> DrawResult {
        for transform in instances {
            transform.validate()?;
        }
        let additional = mesh::checked_expansion(instances.len(), mesh.indices().len())?;
        let vertices = mesh.vertices();
        let indices = mesh.indices();
        let hoist = indices.len() > vertices.len();
        if additional == 0 {
            return Ok(());
        }
        if self.vertex_limit_set {
            self.check_vertex_limit(additional)?;
        }
        if hoist && self.scratch.len() < vertices.len() {
            let additional = vertices.len() - self.scratch.len();
            reserve_exact(&mut self.scratch, additional)?;
        }
        self.grow_for(additional)?;
        if !hoist {
            for transform in instances {
                self.vertices.extend(indices.iter().map(|&index| {
                    let source = vertices[index as usize];
                    Vertex {
                        position: transform.transform_point(source.position),
                        color: source.color,
                    }
                }));
            }
            return Ok(());
        }
        self.scratch.resize(vertices.len(), Vertex::default());
        for transform in instances {
            for (dst, source) in self.scratch.iter_mut().zip(vertices) {
                *dst = Vertex {
                    position: transform.transform_point(source.position),
                    color: source.color,
                };
            }
            self.vertices
                .extend(indices.iter().map(|&index| self.scratch[index as usize]));
        }
        Ok(())
    }

    /// Borrow all vertices in the order they were appended or left by edits.
    pub fn vertices(&self) -> &[Vertex] {
        &self.vertices
    }

    /// Mutably borrow a vertex range. Narrow ranges reduce Vulkan upload traffic.
    /// An invalid range returns None without changing the upload span.
    #[inline]
    pub fn edit(&mut self, range: Range<usize>) -> Option<&mut [Vertex]> {
        let slice = self.vertices.get_mut(range.clone())?;
        #[cfg(any(
            feature = "vulkan-host",
            all(any(target_os = "linux", target_os = "windows"), feature = "window")
        ))]
        if self.retained.is_some() {
            self.upload.mark(range);
        }
        Some(slice)
    }

    #[inline]
    /// Borrow all vertices for in-place edits.
    pub fn vertices_mut(&mut self) -> &mut [Vertex] {
        self.edit(0..self.vertices.len())
            .expect("full vertex range")
    }

    /// Discard triangles beyond the requested length. Shortening above
    /// tracked geometry keeps the prefix and its handles; refilling and
    /// retaining uploads only the new suffix. Removing a mark or tracked
    /// rectangle invalidates all handles for this batch.
    pub fn truncate_triangles(&mut self, count: usize) {
        let len = count.saturating_mul(3);
        if len < self.vertices.len() || len == 0 {
            if len == 0 || len < self.tracked as usize {
                self.key = None;
                self.tracked = 0;
                self.retained = None;
            } else if let Some(old) = self.retained {
                // Journal the discarded suffix now, while its start is
                // known. The range may run past a shorter refill; the
                // upload copy clamps it to the retained length.
                #[cfg(any(
                    feature = "vulkan-host",
                    all(any(target_os = "linux", target_os = "windows"), feature = "window")
                ))]
                self.upload.mark(len..old.get() as usize);
                #[cfg(not(any(
                    feature = "vulkan-host",
                    all(any(target_os = "linux", target_os = "windows"), feature = "window")
                )))]
                let _ = old;
            }
            self.vertices.truncate(len);
        }
    }

    /// Remove every vertex and invalidate marks and tracked rectangles from
    /// this batch. The storage stays allocated for reuse.
    pub fn clear(&mut self) {
        self.truncate_triangles(0);
    }
}

/// Camera for world layers. The camera looks toward negative Z from a
/// positive distance on the Z axis. Fields stay public for direct setup.
/// Use [`Camera::new`] or call [`Camera::validate`] after changing a field
/// when the values come from input or saved state. Presenting a composition
/// with a nonempty world layer also validates when presented.
#[derive(Debug, Clone, Copy)]
pub struct Camera {
    /// Distance from the world origin in world units. Must be finite and
    /// greater than zero. Larger values than the far plane clip the scene.
    pub distance: f32,
    /// Pitch around the X axis in degrees. Must be finite. Values past a
    /// full turn wrap through the sine and cosine when projected.
    pub pitch_degrees: f32,
}

impl Default for Camera {
    fn default() -> Self {
        Self {
            distance: 6.,
            pitch_degrees: 0.,
        }
    }
}

impl Camera {
    /// Build a camera and reject values the projection cannot use.
    /// Returns [`Error::InvalidCamera`] and builds nothing on bad input.
    pub fn new(distance: f32, pitch_degrees: f32) -> DrawResult<Self> {
        let camera = Self {
            distance,
            pitch_degrees,
        };
        camera.validate()?;
        Ok(camera)
    }

    /// The view transform for these fields. The fields keep their
    /// current meaning, so existing camera literals stay valid.
    /// Richer rigs (yaw, roll, pan, look-at targets) build their own
    /// [`Transform3D`] and pass it through `Layer::WorldView`.
    #[cfg(feature = "mesh3d")]
    pub fn view(&self) -> Transform3D {
        Transform3D::translation([0., 0., -self.distance])
            * Transform3D::rotation_x(self.pitch_degrees.to_radians())
    }

    /// Check values set through the public fields or read from storage.
    pub fn validate(&self) -> DrawResult {
        if self.distance.is_finite() && self.distance > 0. && self.pitch_degrees.is_finite() {
            Ok(())
        } else {
            Err(Error::InvalidCamera)
        }
    }
}

/// Near plane of the shared camera projection.
#[cfg(any(
    feature = "metal-host",
    feature = "vulkan-host",
    all(feature = "window", not(target_os = "macos")),
    feature = "metal",
    feature = "soft"
))]
pub(crate) const NEAR: f64 = 1.;
/// Far plane of the shared camera projection.
#[cfg(any(
    feature = "metal-host",
    feature = "vulkan-host",
    all(feature = "window", not(target_os = "macos")),
    feature = "metal",
    feature = "soft"
))]
pub(crate) const FAR: f64 = 64.;
/// Half-height of the shared camera projection at unit distance.
#[cfg(any(
    feature = "metal-host",
    feature = "vulkan-host",
    all(feature = "window", not(target_os = "macos")),
    feature = "metal",
    feature = "soft"
))]
pub(crate) const HALF_HEIGHT: f64 = 0.5;
/// Backdrop depth test value shared by the Vulkan pipelines and
/// the soft CPU renderer. One D16 step below the depth clear
/// value, so it passes where nothing wrote depth and fails
/// behind any world fragment closer than the far plane.
#[cfg(any(
    feature = "metal-host",
    feature = "vulkan-host",
    all(feature = "window", not(target_os = "macos")),
    feature = "metal",
    feature = "soft",
    all(feature = "pixel", feature = "window")
))]
pub(crate) const BACKDROP_DEPTH: f32 = 65534. / 65535.;

#[cfg(any(
    feature = "metal-host",
    feature = "vulkan-host",
    all(feature = "window", not(target_os = "macos")),
    feature = "metal",
    feature = "soft"
))]
fn half_width(width: u32, height: u32) -> f64 {
    HALF_HEIGHT * f64::from(width) / f64::from(height)
}

/// Column-major camera projection shared by the Vulkan pipelines
/// and the soft CPU renderer, so both targets project with the
/// same math. Near 1 and far 64. The Y axis flips for the Vulkan
/// framebuffer convention the pipelines use.
#[cfg(any(
    feature = "metal-host",
    feature = "vulkan-host",
    all(feature = "window", not(target_os = "macos")),
    feature = "metal",
    feature = "soft"
))]
pub(crate) fn perspective_matrix(width: u32, height: u32, camera: Camera) -> [[f32; 4]; 4] {
    let (s, c) = camera.pitch_degrees.to_radians().sin_cos();
    let d = camera.distance;
    let z = (FAR / (FAR - NEAR)) as f32;
    let y = (NEAR / HALF_HEIGHT) as f32;
    [
        [(NEAR / half_width(width, height)) as f32, 0., 0., 0.],
        [0., -y * c, -s * z, -s],
        [0., y * s, -c * z, -c],
        [0., 0., (d - NEAR as f32) * z, d],
    ]
}

/// Projection times an explicit view transform, shared as above.
/// Under `mesh3d` this equals `perspective_matrix` for
/// `camera.view()`, which the Vulkan tests pin.
#[cfg(all(
    feature = "mesh3d",
    any(
        feature = "metal-host",
        feature = "vulkan-host",
        all(feature = "window", not(target_os = "macos")),
        feature = "metal",
        feature = "soft"
    )
))]
pub(crate) fn projected_matrix(width: u32, height: u32, view: &Transform3D) -> [[f32; 4]; 4] {
    let z = (FAR / (FAR - NEAR)) as f32;
    let y = (NEAR / HALF_HEIGHT) as f32;
    let projection: [[f32; 4]; 4] = [
        [(NEAR / half_width(width, height)) as f32, 0., 0., 0.],
        [0., -y, 0., 0.],
        [0., 0., -z, -1.],
        [0., 0., -(NEAR as f32) * z, 0.],
    ];
    multiply_matrix(&projection, &view.columns())
}

/// Column-major matrix product `a * b`, shared as above.
#[cfg(all(
    feature = "mesh3d",
    any(
        feature = "metal-host",
        feature = "vulkan-host",
        all(feature = "window", not(target_os = "macos")),
        feature = "metal",
        feature = "soft"
    )
))]
#[inline]
pub(crate) fn multiply_matrix(a: &[[f32; 4]; 4], b: &[[f32; 4]; 4]) -> [[f32; 4]; 4] {
    core::array::from_fn(|col| {
        core::array::from_fn(|row| (0..4).map(|k| a[k][row] * b[col][k]).sum())
    })
}

/// Layers share the frame's color and depth attachments and render in array order.
/// A batch stores plain coordinates. The layer decides their unit. Flat
/// layers use pixels with positive Y down. World layers use camera units
/// with positive Y up and depth testing against the shared camera. World
/// fragments test and write depth even at alpha zero, so an invisible
/// world triangle still occludes fragments behind it that arrive later.
/// A world draw whose vertices all have alpha 255 may skip blending,
/// where source-over is the identity; the pixels are the same either way.
/// A backdrop layer tests depth at the far plane and writes none, so
/// placing it after opaque world layers fills only the pixels they
/// left uncovered instead of shading a background under all of them.
#[derive(Clone, Copy, Default)]
pub enum Layer<'a> {
    #[default]
    /// Draw nothing in this slot. The slot keeps later layers in place.
    Empty,
    /// Draw the batch in pixel space with +Y down.
    Flat(&'a Batch),
    /// Draw the batch in pixel space with +Y down, like `Flat`, but
    /// depth-test every fragment at the far plane and write no depth.
    /// Vertex Z is ignored. Placed after opaque world layers, the
    /// backdrop fills only pixels no earlier depth-writing layer
    /// covered; world geometry exactly at the far plane does not
    /// occlude it. A translucent world layer drawn before the
    /// backdrop still writes depth and occludes it, so draw the
    /// backdrop first when translucent world geometry should blend
    /// over it. Blending matches `Flat`.
    Backdrop(&'a Batch),
    /// Draw the batch in camera space with +Y up and depth testing on.
    World(&'a Batch),
    /// Pixel-space textured layer. Blending and depth state match `Flat`.
    #[cfg(feature = "textures")]
    TexturedFlat(&'a TexturedBatch),
    /// World-space textured layer. Depth test and write match `World`.
    #[cfg(feature = "textures")]
    TexturedWorld(&'a TexturedBatch),
    /// World layer drawn with an explicit view transform instead of
    /// the composition camera. The projection matches `World`.
    #[cfg(feature = "mesh3d")]
    WorldView(&'a Batch, &'a Transform3D),
    /// Textured world layer drawn with an explicit view transform
    /// instead of the composition camera, like `WorldView` for plain
    /// batches. Depth test and write match `TexturedWorld`. A
    /// non-finite view returns `InvalidCamera` at present time. The
    /// matrix is pushed on every draw, so a changing view records
    /// again each frame while the batch itself can stay retained.
    #[cfg(all(feature = "textures", feature = "mesh3d"))]
    TexturedWorldView(&'a TexturedBatch, &'a Transform3D),
    /// Checked indexed mesh repeated for each transform in
    /// world space. `None` uses the composition camera view. `Some`
    /// supplies an explicit view like `WorldView`, so indexed
    /// geometry can share a rig with plain batches in one frame.
    /// The renderer groups large slices into one indexed GPU draw
    /// when supported. An empty instance slice or index list
    /// draws nothing. Instances keep slice order.
    #[cfg(feature = "mesh3d")]
    IndexedWorld(&'a Mesh, &'a [Transform3D], Option<&'a Transform3D>),
}

#[cfg(any(
    feature = "metal-host",
    feature = "vulkan-host",
    all(feature = "window", any(not(target_os = "macos"), feature = "blend")),
    feature = "metal",
    feature = "soft"
))]
impl<'a> Layer<'a> {
    fn batch(self) -> Option<&'a Batch> {
        match self {
            Self::Flat(b) | Self::Backdrop(b) | Self::World(b) => Some(b),
            #[cfg(feature = "mesh3d")]
            Self::WorldView(b, _) => Some(b),
            Self::Empty => None,
            #[cfg(feature = "textures")]
            Self::TexturedFlat(_) | Self::TexturedWorld(_) => None,
            #[cfg(all(feature = "textures", feature = "mesh3d"))]
            Self::TexturedWorldView(_, _) => None,
            #[cfg(feature = "mesh3d")]
            Self::IndexedWorld(_, _, _) => None,
        }
    }
}

#[cfg(any(
    feature = "vulkan-host",
    all(target_os = "macos", feature = "metal"),
    feature = "metal-host",
    all(any(target_os = "linux", target_os = "windows"), feature = "window")
))]
impl<'a> Layer<'a> {
    #[cfg(feature = "textures")]
    fn textured(self) -> Option<&'a TexturedBatch> {
        match self {
            Self::TexturedFlat(b) | Self::TexturedWorld(b) => Some(b),
            Self::Empty | Self::Flat(_) | Self::Backdrop(_) | Self::World(_) => None,
            #[cfg(feature = "mesh3d")]
            Self::WorldView(_, _) | Self::IndexedWorld(_, _, _) => None,
            #[cfg(all(feature = "textures", feature = "mesh3d"))]
            Self::TexturedWorldView(b, _) => Some(b),
        }
    }
}

/// The explicit view of a view-carrying layer, with whether its batch
/// would draw. Plain and textured payloads share this one axis, so
/// validation, space mapping and custom-record detection stay a single
/// predicate instead of one match arm per payload. Recording itself
/// stays split by payload, where the differences are real.
#[cfg(feature = "mesh3d")]
impl<'a> Layer<'a> {
    fn explicit_view(self) -> Option<(&'a Transform3D, bool)> {
        match self {
            Self::WorldView(batch, view) => Some((view, !batch.vertices().is_empty())),
            #[cfg(feature = "textures")]
            Self::TexturedWorldView(batch, view) => Some((view, !batch.vertices().is_empty())),
            _ => None,
        }
    }
}

/// A borrowed draw list. Empty slots allow the active layer count to vary.
pub struct Composition<'a, const N: usize> {
    /// Color used to clear the target before any layer draws.
    pub clear: Color,
    /// Camera used by world and textured world layers.
    pub camera: Camera,
    /// Layers in draw order. Empty slots draw nothing.
    pub layers: [Layer<'a>; N],
}

impl<'a> Composition<'a, 1> {
    /// Borrow one batch as a single pixel-space layer over a clear color.
    pub fn flat(batch: &'a Batch, clear: Color) -> Self {
        Self {
            clear,
            camera: Camera::default(),
            layers: [Layer::Flat(batch)],
        }
    }
}

#[derive(Default)]
/// Reusable batches presented as a flat, world and flat layer stack.
pub struct Scene {
    /// Camera used by the world batch.
    pub camera: Camera,
    /// Color used to clear the target before the batches draw.
    pub clear: Color,
    /// Pixel-space batch drawn first.
    pub background: Batch,
    /// Camera-space batch drawn between background and overlay.
    pub world: Batch,
    /// Pixel-space batch drawn last.
    pub overlay: Batch,
}

impl Scene {
    /// Borrow the overlay for pixel-space drawing.
    pub fn canvas(&mut self) -> Canvas<'_> {
        self.overlay.canvas()
    }

    /// Borrow the batches as flat, world and flat layers in draw order.
    pub fn composition(&self) -> Composition<'_, 3> {
        Composition {
            clear: self.clear,
            camera: self.camera,
            layers: [
                Layer::Flat(&self.background),
                Layer::World(&self.world),
                Layer::Flat(&self.overlay),
            ],
        }
    }

    /// Clear transient batches and keep the camera, clear color and retained geometry.
    pub fn reset(&mut self) {
        for layer in [&mut self.background, &mut self.world, &mut self.overlay] {
            if layer.retained.is_none() && layer.key.is_none() {
                layer.vertices.clear();
            } else if !layer.retained() {
                layer.clear();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flat_composition_borrows_the_batch_and_keeps_the_clear_color() {
        let batch = Batch::default();
        let clear = [9, 37, 60, 190];
        let frame = Composition::flat(&batch, clear);
        assert_eq!(frame.clear, clear);
        assert!(matches!(frame.layers, [Layer::Flat(b)] if core::ptr::eq(b, &batch)));
    }

    #[test]
    fn quarter_turn_preserves_height_and_color() {
        let mut v = [Vertex::new([1., 4., 2.], [1, 2, 3, 4])];
        RotationY::radians(std::f32::consts::FRAC_PI_2).apply(&mut v);
        let [x, y, z] = v[0].position;
        assert!((x - 2.).abs() < 1e-6 && (z + 1.).abs() < 1e-6);
        assert_eq!(y, 4.);
        assert_eq!(v[0].color, [1, 2, 3, 4]);
        RotationY::radians(0.).apply(&mut []);

        let mut v = [Vertex::new([1., 4., 2.], [1, 2, 3, 4])];
        RotationY::degrees(90.).apply(&mut v);
        let [x, y, z] = v[0].position;
        assert!(x > 1.9 && (z + 1.).abs() < 1e-6 && y == 4.);
        assert_eq!(v[0].color, [1, 2, 3, 4]);
    }

    #[test]
    fn camera_construction_rejects_unprojectable_values() {
        assert_eq!(Camera::new(6., 18.).unwrap().validate(), Ok(()));
        assert!(
            Camera::new(100., 0.).is_ok(),
            "past the far plane still projects"
        );
        for camera in [
            Camera::new(0., 0.),
            Camera::new(-6., 0.),
            Camera::new(f32::NAN, 0.),
            Camera::new(f32::INFINITY, 0.),
            Camera::new(6., f32::NAN),
            Camera::new(6., f32::INFINITY),
        ] {
            assert_eq!(camera.unwrap_err(), Error::InvalidCamera);
        }
        let mut camera = Camera {
            distance: -1.,
            pitch_degrees: 0.,
        };
        assert_eq!(camera.validate(), Err(Error::InvalidCamera));
        camera.distance = 6.;
        camera.pitch_degrees = f32::NAN;
        assert_eq!(camera.validate(), Err(Error::InvalidCamera));
    }

    #[test]
    fn scalar_and_batched_rotations_match() {
        for n in 0..=65 {
            let mut batch: Vec<_> = (0..n)
                .map(|i| Vertex::new([i as f32 - 3., -0., 2.5], [i, 254, 255, 255]))
                .collect();
            let mut expected = batch.clone();
            let rot = RotationY::from_sin_cos(0.6, 0.8);
            for v in &mut expected {
                rot.apply(std::slice::from_mut(v));
            }
            rot.apply(&mut batch);
            for (a, b) in batch.iter().zip(expected) {
                assert_eq!(a.position.map(f32::to_bits), b.position.map(f32::to_bits));
                assert_eq!(a.color, b.color);
            }
        }
    }

    #[test]
    fn reserved_space_includes_existing_vertices_and_both_halves_of_a_quad() {
        let mut batch = Batch::default();
        let first = [Vertex::default(); 3];
        batch.triangle(first).unwrap();
        batch.reserve_triangles(8).unwrap();
        let ptr = batch.vertices().as_ptr();
        for i in 0..4 {
            batch.rect(i as f32, 2., -2., 4., [i, 3, 5, 7]).unwrap();
        }
        assert_eq!(batch.vertices().as_ptr(), ptr);
        assert_eq!(&batch.vertices()[..3], &first);
        assert_eq!(batch.vertices().len(), 27);
        let quad = &batch.vertices()[3..9];
        let expected = [
            [0., 2., 0.],
            [-2., 2., 0.],
            [-2., 6., 0.],
            [0., 2., 0.],
            [-2., 6., 0.],
            [0., 6., 0.],
        ];
        assert_eq!(quad, expected.map(|p| Vertex::new(p, [0, 3, 5, 7])));
    }

    #[test]
    fn vertex_limit_blocks_growth_without_touching_the_batch() {
        let mut batch = Batch::default();
        assert_eq!(batch.vertex_limit(), None);
        batch.rect(0., 0., 1., 1., [255; 4]).unwrap();
        batch.set_vertex_limit(Some(12)).unwrap();
        assert_eq!(batch.vertex_limit(), Some(12));
        batch.rect(0., 0., 1., 1., [255; 4]).unwrap();
        assert_eq!(batch.vertices().len(), 12);
        assert!(batch.vertices.capacity() <= 12);
        let before = batch.vertices().to_vec();
        let over = Error::CapacityOverflow;
        assert_eq!(batch.rect(0., 0., 1., 1., [255; 4]), Err(over));
        assert_eq!(batch.triangle([Vertex::default(); 3]), Err(over));
        assert_eq!(batch.triangles(&[[Vertex::default(); 3]]), Err(over));
        assert_eq!(batch.reserve_triangles(1), Err(over));
        assert_eq!(
            batch.canvas().rect(Rect::new(0., 0., 1., 1.), [255; 4]),
            Err(over)
        );
        assert_eq!(batch.vertices(), before.as_slice());
        batch.reserve_triangles(0).unwrap();
        // Clearing keeps the cap and frees the headroom under it.
        batch.clear();
        assert_eq!(batch.vertex_limit(), Some(12));
        batch.rect(0., 0., 1., 1., [255; 4]).unwrap();
        // A cap below the current count blocks appends until the
        // batch drops back under it.
        batch.set_vertex_limit(Some(3)).unwrap();
        assert_eq!(batch.triangle([Vertex::default(); 3]), Err(over));
        batch.truncate_triangles(1);
        assert_eq!(batch.triangle([Vertex::default(); 3]), Err(over));
        batch.truncate_triangles(0);
        batch.triangle([Vertex::default(); 3]).unwrap();
        // Removing the cap restores unbounded growth.
        batch.set_vertex_limit(None).unwrap();
        assert_eq!(batch.vertex_limit(), None);
        batch.rect(0., 0., 1., 1., [255; 4]).unwrap();
        // An explicit cap at the ceiling stays distinct from no cap.
        batch.set_vertex_limit(Some(u32::MAX as usize)).unwrap();
        assert_eq!(batch.vertex_limit(), Some(u32::MAX as usize));
        batch.set_vertex_limit(None).unwrap();
        assert_eq!(batch.vertex_limit(), None);
        // A zero cap holds nothing.
        batch.clear();
        batch.set_vertex_limit(Some(0)).unwrap();
        assert_eq!(batch.vertex_limit(), Some(0));
        assert_eq!(batch.rect(0., 0., 1., 1., [255; 4]), Err(over));
        assert!(batch.vertices().is_empty());
        #[cfg(target_pointer_width = "64")]
        {
            assert_eq!(
                batch.set_vertex_limit(Some(usize::MAX)),
                Err(Error::CapacityOverflow)
            );
            assert_eq!(batch.vertex_limit(), Some(0));
        }
    }

    #[test]
    fn bulk_submission_preserves_order_and_does_not_modify_the_template() {
        let vertex = |x| Vertex::new([x, 0., 1.], [255; 4]);
        let faces = [
            [vertex(1.), vertex(2.), vertex(3.)],
            [vertex(4.), vertex(5.), vertex(6.)],
        ];
        let mut batch = Batch::default();
        batch.reserve_triangles(3).unwrap();
        let ptr = batch.vertices().as_ptr();
        batch.triangle(faces[1]).unwrap();
        batch.triangles(&[]).unwrap();
        batch.triangles(&faces).unwrap();
        assert_eq!(ptr, batch.vertices().as_ptr());
        assert_eq!(&batch.vertices()[..3], &faces[1]);
        assert_eq!(&batch.vertices()[3..], faces.as_flattened());
        batch.vertices_mut()[3].position[0] = 7.;
        assert_eq!(faces[0][0], vertex(1.));
    }

    #[test]
    fn retention_survives_edits_but_not_structural_changes() {
        let mut scene = Scene::default();
        scene.overlay.rect(0., 0., 10., 12., [255; 4]).unwrap();
        scene.overlay.retain();
        scene.overlay.triangles(&[]).unwrap();
        scene.overlay.edit(1..2).unwrap()[0].color = [0; 4];
        scene.reset();
        assert_eq!(scene.overlay.vertices()[1].color, [0; 4]);
        scene.overlay.vertices_mut()[0].position[2] = 2.;
        scene.reset();
        assert_eq!(scene.overlay.vertices()[0].position[2], 2.);
        scene.overlay.triangle([Vertex::default(); 3]).unwrap();
        assert_eq!(scene.overlay.vertices().len(), 9);
        scene.reset();
        assert!(scene.overlay.vertices().is_empty());
        scene.overlay.retain();
        scene.overlay.clear();
        assert!(scene.overlay.retained.is_none());
    }

    #[test]
    fn shortening_above_tracked_geometry_keeps_the_prefix_retained() {
        let mut b = Batch::default();
        b.rect(0., 0., 1., 1., [255; 4]).unwrap();
        b.retain();
        b.truncate_triangles(usize::MAX);
        assert!(b.retained());
        b.truncate_triangles(1);
        assert_eq!(b.vertices().len(), 3);
        assert!(!b.retained(), "shortened batch is transient");
        b.triangle([Vertex::default(); 3]).unwrap();
        assert!(b.retained(), "same-length refill revives the prefix");
        // Clearing still drops retention for good.
        b.clear();
        assert!(b.retained.is_none());
        b.rect(0., 0., 1., 1., [255; 4]).unwrap();
        assert!(!b.retained());
    }

    #[test]
    fn invalid_edits_and_reservations_leave_the_batch_intact() {
        let mut batch = Batch::default();
        batch.triangle([Vertex::default(); 3]).unwrap();
        batch.retain();
        let ptr = batch.vertices().as_ptr();
        for range in [0..4, 1..usize::MAX, Range { start: 2, end: 1 }] {
            assert!(batch.edit(range).is_none());
        }
        assert_eq!(batch.edit(3..3).unwrap().len(), 0);
        for n in [usize::MAX, usize::MAX / 3, usize::MAX / 32] {
            assert!(batch.reserve_triangles(n).is_err());
        }
        assert_eq!(batch.vertices(), &[Vertex::default(); 3]);
        assert_eq!(ptr, batch.vertices().as_ptr());
        assert!(batch.retained());
    }

    #[test]
    fn rotation_matches_scalar_for_random_bit_patterns() {
        // Sin and cos stay finite. Positions and colors carry any bits.
        let mut rng = TestRng::new(0x5eed_1234);
        for case in 0..400 {
            let n = rng.below(18);
            let verts: Vec<Vertex> = (0..n)
                .map(|_| {
                    Vertex::new(
                        [
                            f32::from_bits(rng.next() as u32),
                            f32::from_bits(rng.next() as u32),
                            f32::from_bits(rng.next() as u32),
                        ],
                        core::array::from_fn(|_| rng.next() as u8),
                    )
                })
                .collect();
            let rot = RotationY::from_sin_cos(rng.finite(), rng.finite());
            let mut batch = verts.clone();
            let mut expected = verts;
            for v in &mut expected {
                rot.apply(std::slice::from_mut(v));
            }
            rot.apply(&mut batch);
            for (i, (a, b)) in batch.iter().zip(expected.iter()).enumerate() {
                // NaN payloads may differ between packed and scalar ops.
                assert_eq!(
                    a.position[1].to_bits(),
                    b.position[1].to_bits(),
                    "case {case} vertex {i}"
                );
                for component in [0, 2] {
                    let (x, y) = (a.position[component], b.position[component]);
                    if x.is_nan() || y.is_nan() {
                        assert!(
                            x.is_nan() && y.is_nan(),
                            "case {case} vertex {i} component {component}: {x:?} vs {y:?}"
                        );
                    } else {
                        assert_eq!(
                            x.to_bits(),
                            y.to_bits(),
                            "case {case} vertex {i} component {component}"
                        );
                    }
                }
                assert_eq!(a.color, b.color, "case {case} vertex {i}");
            }
        }
    }

    #[test]
    fn batch_random_sequences_match_a_vertex_model() {
        let mut rng = TestRng::new(0xba7c4);
        for _ in 0..150 {
            let mut batch = Batch::default();
            let mut model: Vec<Vertex> = Vec::new();
            let mut retained_len: Option<usize> = None;
            for _ in 0..50 {
                match rng.below(9) {
                    0 => {
                        let tri = [Vertex::new(
                            [rng.finite(), rng.finite(), rng.finite()],
                            [rng.next() as u8; 4],
                        ); 3];
                        batch.triangle(tri).unwrap();
                        model.extend_from_slice(&tri);
                    }
                    1 => {
                        let p: [Vertex; 4] = core::array::from_fn(|_| {
                            Vertex::new([rng.finite(), rng.finite(), 1.], [9; 4])
                        });
                        batch.quad(p).unwrap();
                        model.extend_from_slice(&[p[0], p[1], p[2], p[0], p[2], p[3]]);
                    }
                    2 => {
                        let (x, y, w, h) = (
                            rng.below(7) as f32 - 3.,
                            rng.below(7) as f32 - 3.,
                            rng.below(5) as f32 - 2.,
                            rng.below(5) as f32 - 2.,
                        );
                        batch.rect(x, y, w, h, [1, 2, 3, 4]).unwrap();
                        let c = |x, y| Vertex::new([x, y, 0.], [1, 2, 3, 4]);
                        model.extend_from_slice(&[
                            c(x, y),
                            c(x + w, y),
                            c(x + w, y + h),
                            c(x, y),
                            c(x + w, y + h),
                            c(x, y + h),
                        ]);
                    }
                    3 => {
                        batch.retain();
                        if !model.is_empty() {
                            retained_len = Some(model.len());
                        }
                    }
                    4 => {
                        let kept = rng.below(model.len() / 3 + 2);
                        batch.truncate_triangles(kept);
                        if kept == 0 {
                            retained_len = None;
                        }
                        model.truncate(kept * 3);
                    }
                    5 => {
                        batch.clear();
                        retained_len = None;
                        model.clear();
                    }
                    6 => {
                        let before = model.clone();
                        let ptr = batch.vertices().as_ptr();
                        assert!(batch.reserve_triangles(usize::MAX).is_err());
                        assert_eq!(batch.vertices(), before.as_slice());
                        assert_eq!(batch.vertices().as_ptr(), ptr);
                    }
                    7 => {
                        let start = rng.below(model.len() + 2);
                        let end = start + rng.below(3);
                        let before = model.clone();
                        match batch.edit(start..end) {
                            Some(slice) => {
                                assert!(start <= model.len() && end <= model.len());
                                for v in slice.iter_mut() {
                                    v.color[0] = 77;
                                    v.position[1] = -0.;
                                }
                                for (slot, orig) in
                                    model[start..end].iter_mut().zip(before[start..end].iter())
                                {
                                    slot.color = [77, orig.color[1], orig.color[2], orig.color[3]];
                                    slot.position[1] = -0.;
                                }
                            }
                            None => assert!(start > model.len() || end > model.len()),
                        }
                    }
                    _ => {
                        batch.triangles(&[]).unwrap();
                    }
                }
                assert_eq!(batch.vertices(), model.as_slice());
                assert_eq!(batch.vertices().len() % 3, 0);
                assert_eq!(
                    batch.retained(),
                    retained_len == Some(model.len()) && !model.is_empty()
                );
            }
        }
    }

    #[test]
    fn clearing_a_frame_retains_storage() {
        let mut scene = Scene::default();
        scene.overlay.rect(1., 2., 3., 4., [255; 4]).unwrap();
        let vertices = scene.overlay.vertices();
        assert_eq!(vertices.len(), 6);
        assert_eq!(vertices[2].position, [4., 6., 0.]);
        let ptr = vertices.as_ptr();
        scene.reset();
        assert!(scene.overlay.vertices().is_empty());
        assert_eq!(ptr, scene.overlay.vertices().as_ptr());
    }
}

// Keep the guide examples under rustdoc without duplicating the full
// reference manual on the crate landing page.
#[cfg(all(
    doctest,
    feature = "window",
    any(target_os = "linux", windows, target_os = "macos")
))]
#[doc = include_str!("../docs/drawing.md")]
#[doc = include_str!("../docs/windows.md")]
#[doc = include_str!("../docs/text.md")]
#[doc = include_str!("../docs/platforms.md")]
mod guide_examples {}
