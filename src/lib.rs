#![forbid(unsafe_op_in_unsafe_fn)]

#[cfg(all(target_os = "linux", feature = "wayland"))]
mod linux;
#[cfg(all(target_os = "linux", feature = "wayland"))]
pub use linux::{Control, Frame, run};

pub type Color = [u8; 4];

#[derive(Clone, Copy, Debug, PartialEq, Default)]
#[repr(C)]
pub struct Vertex {
    pub position: [f32; 3],
    pub color: Color,
}

const _: () = assert!(size_of::<Vertex>() == 16);

impl Vertex {
    pub const fn new(position: [f32; 3], color: Color) -> Self {
        Self { position, color }
    }
}

#[derive(Clone, Copy)]
pub struct RotationY {
    sin: f32,
    cos: f32,
}

impl RotationY {
    pub fn radians(angle: f32) -> Self {
        let (sin, cos) = angle.sin_cos();
        Self { sin, cos }
    }

    pub const fn from_sin_cos(sin: f32, cos: f32) -> Self {
        Self { sin, cos }
    }

    pub fn apply(self, vertices: &mut [Vertex]) {
        #[cfg(target_arch = "x86_64")]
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

#[cfg(target_arch = "x86_64")]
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

#[derive(Default)]
pub struct Batch {
    vertices: Vec<Vertex>,
}

impl Batch {
    /// Ensures that at least this many more triangles fit without reallocating.
    /// Each quad or rectangle takes two triangles. Clearing the batch keeps the storage.
    pub fn reserve_triangles(&mut self, additional: usize) {
        let free = self.vertices.capacity() - self.vertices.len();
        if additional > free / 3 {
            self.grow(additional);
        }
    }

    #[cold]
    fn grow(&mut self, additional: usize) {
        let len = self.vertices.len();
        let required = additional
            .checked_mul(3)
            .and_then(|n| len.checked_add(n))
            .expect("vertex capacity overflow");
        // Use the known initial size, then grow geometrically from the required
        // count so a small resize cannot double an arbitrary initial allocation.
        let target = if self.vertices.capacity() == 0 {
            required
        } else {
            required
                .checked_next_power_of_two()
                .expect("vertex capacity overflow")
        };
        self.vertices.reserve_exact(target - len);
    }

    pub fn triangle(&mut self, points: [Vertex; 3]) {
        self.vertices.extend_from_slice(&points);
    }

    pub fn quad(&mut self, [a, b, c, d]: [Vertex; 4]) {
        self.vertices.extend_from_slice(&[a, b, c, a, c, d]);
    }

    pub fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, color: Color) {
        let corner = |x, y| Vertex::new([x, y, 0.], color);
        self.quad([
            corner(x, y),
            corner(x + w, y),
            corner(x + w, y + h),
            corner(x, y + h),
        ]);
    }

    pub fn vertices(&self) -> &[Vertex] {
        &self.vertices
    }

    pub fn vertices_mut(&mut self) -> &mut [Vertex] {
        &mut self.vertices
    }

    pub fn clear(&mut self) {
        self.vertices.clear();
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Camera {
    pub distance: f32,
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

#[derive(Default)]
pub struct Scene {
    pub camera: Camera,
    pub clear: Color,
    pub background: Batch,
    pub world: Batch,
    pub overlay: Batch,
}

impl Scene {
    pub fn reset(&mut self) {
        self.background.clear();
        self.world.clear();
        self.overlay.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quarter_turn_preserves_height_and_color() {
        let mut v = [Vertex::new([1., 4., 2.], [1, 2, 3, 4])];
        RotationY::radians(std::f32::consts::FRAC_PI_2).apply(&mut v);
        let [x, y, z] = v[0].position;
        assert!((x - 2.).abs() < 1e-6 && (z + 1.).abs() < 1e-6);
        assert_eq!(y, 4.);
        assert_eq!(v[0].color, [1, 2, 3, 4]);
        RotationY::radians(0.).apply(&mut []);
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
        batch.triangle(first);
        batch.reserve_triangles(8);
        let ptr = batch.vertices().as_ptr();
        for i in 0..4 {
            batch.rect(i as f32, 2., -2., 4., [i, 3, 5, 7]);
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
    fn clearing_a_frame_retains_storage() {
        let mut scene = Scene::default();
        scene.overlay.rect(1., 2., 3., 4., [255; 4]);
        let vertices = scene.overlay.vertices();
        assert_eq!(vertices.len(), 6);
        assert_eq!(vertices[2].position, [4., 6., 0.]);
        let ptr = vertices.as_ptr();
        scene.reset();
        assert!(scene.overlay.vertices().is_empty());
        assert_eq!(ptr, scene.overlay.vertices().as_ptr());
    }
}
