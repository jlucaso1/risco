//! Opt-in 3D object transforms and checked indexed meshes.

#[cfg(all(not(feature = "std"), not(test)))]
use crate::float::Float as _;
use crate::{DrawResult, Error, Vertex, try_vec_from_slice};
use alloc::vec::Vec;
#[cfg(any(
    feature = "vulkan-host",
    all(feature = "window", not(target_os = "macos")),
    test
))]
use core::sync::atomic::AtomicU64;

/// A 4 by 4 affine transform stored in column-major order.
/// Points transform as `M * p`. The `*` operator applies the right
/// operand first, so `a * b` transforms by `b` and then by `a`.
/// Builders record their inputs as given, including non-finite ones.
/// Call [`Transform3D::validate`] on values from input or storage.
/// Presenting a world layer that uses a transform validates it.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transform3D {
    columns: [[f32; 4]; 4],
}

// Column-major 64-byte layout. Vulkan uploads the projected product
// (view-projection times each instance), built from these columns.
const _: () = {
    assert!(size_of::<Transform3D>() == 64);
    assert!(align_of::<Transform3D>() == align_of::<f32>());
};

impl Transform3D {
    /// The identity transform.
    pub const IDENTITY: Self = Self {
        columns: [
            [1., 0., 0., 0.],
            [0., 1., 0., 0.],
            [0., 0., 1., 0.],
            [0., 0., 0., 1.],
        ],
    };

    /// Build a transform from columns and reject any non-finite entry.
    pub fn checked(columns: [[f32; 4]; 4]) -> DrawResult<Self> {
        let transform = Self { columns };
        transform.validate()?;
        Ok(transform)
    }

    // Assemble columns from the images of the basis vectors, which
    // are the first three columns, plus the translation column.
    const fn from_axes(
        x_axis: [f32; 3],
        y_axis: [f32; 3],
        z_axis: [f32; 3],
        offset: [f32; 3],
    ) -> Self {
        Self {
            columns: [
                [x_axis[0], x_axis[1], x_axis[2], 0.],
                [y_axis[0], y_axis[1], y_axis[2], 0.],
                [z_axis[0], z_axis[1], z_axis[2], 0.],
                [offset[0], offset[1], offset[2], 1.],
            ],
        }
    }

    /// Translation by `offset`.
    pub const fn translation(offset: [f32; 3]) -> Self {
        Self::from_axes([1., 0., 0.], [0., 1., 0.], [0., 0., 1.], offset)
    }

    /// Axis-aligned scaling by `factors`.
    pub const fn scale(factors: [f32; 3]) -> Self {
        Self::from_axes(
            [factors[0], 0., 0.],
            [0., factors[1], 0.],
            [0., 0., factors[2]],
            [0., 0., 0.],
        )
    }

    /// Rotation about the X axis by `radians`.
    pub fn rotation_x(radians: f32) -> Self {
        let (s, c) = radians.sin_cos();
        Self::from_axes([1., 0., 0.], [0., c, s], [0., -s, c], [0., 0., 0.])
    }

    /// Rotation about the Y axis by `radians`.
    pub fn rotation_y(radians: f32) -> Self {
        let (s, c) = radians.sin_cos();
        Self::from_axes([c, 0., -s], [0., 1., 0.], [s, 0., c], [0., 0., 0.])
    }

    /// Rotation about the Z axis by `radians`.
    pub fn rotation_z(radians: f32) -> Self {
        let (s, c) = radians.sin_cos();
        Self::from_axes([c, s, 0.], [-s, c, 0.], [0., 0., 1.], [0., 0., 0.])
    }

    /// Build the view transform that places `eye` at the origin and
    /// looks toward `target` with `up` as the world up direction.
    /// Degenerate geometry and non-finite inputs return
    /// [`Error::InvalidCamera`] and build nothing.
    pub fn look_at(eye: [f32; 3], target: [f32; 3], up: [f32; 3]) -> DrawResult<Self> {
        let bad = Err(Error::InvalidCamera);
        if !eye.iter().chain(&target).chain(&up).all(|v| v.is_finite()) {
            return bad;
        }
        let sub = |a: [f32; 3], b: [f32; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
        let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        let cross = |a: [f32; 3], b: [f32; 3]| {
            [
                a[1] * b[2] - a[2] * b[1],
                a[2] * b[0] - a[0] * b[2],
                a[0] * b[1] - a[1] * b[0],
            ]
        };
        let unit = |v: [f32; 3]| -> DrawResult<[f32; 3]> {
            let len = dot(v, v).sqrt();
            (len > 0. && len.is_finite())
                .then(|| [v[0] / len, v[1] / len, v[2] / len])
                .ok_or(Error::InvalidCamera)
        };
        let z = unit(sub(eye, target))?;
        let x = unit(cross(up, z))?;
        let y = cross(z, x);
        let at = |axis: [f32; 3]| -dot(axis, eye);
        Ok(Self {
            columns: [
                [x[0], y[0], z[0], 0.],
                [x[1], y[1], z[1], 0.],
                [x[2], y[2], z[2], 0.],
                [at(x), at(y), at(z), 1.],
            ],
        })
    }

    /// The matrix entries in column-major order.
    pub fn columns(&self) -> [[f32; 4]; 4] {
        self.columns
    }

    /// Reject any non-finite entry and any non-affine matrix with
    /// `InvalidGeometry`. Affine means the bottom row is exactly
    /// `(0, 0, 0, 1)`, so `w` stays one and the CPU expansion path
    /// and the GPU indexed path transform points identically.
    pub fn validate(&self) -> DrawResult {
        let [c0, c1, c2, c3] = self.columns;
        let affine = c0[3] == 0. && c1[3] == 0. && c2[3] == 0. && c3[3] == 1.;
        if affine && self.columns.iter().flatten().all(|v| v.is_finite()) {
            Ok(())
        } else {
            Err(Error::InvalidGeometry)
        }
    }

    #[inline]
    fn transform_columns(
        c0: [f32; 4],
        c1: [f32; 4],
        c2: [f32; 4],
        c3: [f32; 4],
        p: [f32; 3],
    ) -> [f32; 3] {
        [
            c0[0] * p[0] + c1[0] * p[1] + c2[0] * p[2] + c3[0],
            c0[1] * p[0] + c1[1] * p[1] + c2[1] * p[2] + c3[1],
            c0[2] * p[0] + c1[2] * p[1] + c2[2] * p[2] + c3[2],
        ]
    }

    /// Apply the affine transform to a position, including translation.
    pub fn transform_point(&self, p: [f32; 3]) -> [f32; 3] {
        let [c0, c1, c2, c3] = self.columns;
        Self::transform_columns(c0, c1, c2, c3, p)
    }

    /// Transform every vertex position in place. Colors stay.
    pub fn apply(&self, vertices: &mut [Vertex]) {
        let [c0, c1, c2, c3] = self.columns;
        for vertex in vertices {
            vertex.position = Self::transform_columns(c0, c1, c2, c3, vertex.position);
        }
    }

    fn product(self, other: Self) -> Self {
        let mut columns = [[0.; 4]; 4];
        for (col, out) in columns.iter_mut().enumerate() {
            for (row, dst) in out.iter_mut().enumerate() {
                *dst = (0..4)
                    .map(|k| self.columns[k][row] * other.columns[col][k])
                    .sum();
            }
        }
        Self { columns }
    }
}

impl core::ops::Mul for Transform3D {
    type Output = Self;

    fn mul(self, rhs: Self) -> Self {
        self.product(rhs)
    }
}

pub(crate) fn checked_expansion(instances: usize, indices: usize) -> DrawResult<usize> {
    instances
        .checked_mul(indices)
        .filter(|&n| n <= u32::MAX as usize)
        .ok_or(Error::CapacityOverflow)
}

// Zero stays reserved for "no mesh". Minting never wraps, so mesh
// ids cannot repeat or become zero.
#[cfg(any(
    feature = "vulkan-host",
    all(feature = "window", not(target_os = "macos")),
    test
))]
static NEXT_MESH: AtomicU64 = AtomicU64::new(1);

/// A reusable indexed mesh. Vertices are packed [`Vertex`] values and
/// indexes are `u32` positions into them, three per triangle.
/// Construction checks the counts and every index once, then owns a
/// copy. Later draws through a mesh allocate nothing.
#[derive(Debug)]
pub struct Mesh {
    // Cached GPU buffers use identity rather than the address of a movable mesh.
    #[cfg(any(
        feature = "vulkan-host",
        all(feature = "window", not(target_os = "macos")),
        test
    ))]
    pub(crate) id: u64,
    // Every vertex alpha is 255, checked once here because a mesh
    // never changes after construction. The renderer draws such a
    // mesh without blending, where source-over is the identity.
    #[cfg(any(
        feature = "vulkan-host",
        all(feature = "window", not(target_os = "macos"))
    ))]
    pub(crate) opaque: bool,
    vertices: Vec<Vertex>,
    indices: Vec<u32>,
}

impl Mesh {
    /// Copy and check a mesh. An index count that is not a multiple
    /// of three, an index past the last vertex, or a non-finite
    /// vertex position returns [`Error::InvalidGeometry`] and
    /// builds nothing. Counts past the renderer draw limits return
    /// [`Error::CapacityOverflow`] before any allocation. An empty
    /// mesh draws nothing.
    pub fn new(vertices: &[Vertex], indices: &[u32]) -> DrawResult<Self> {
        if !indices.len().is_multiple_of(3)
            || indices.iter().any(|&i| i as usize >= vertices.len())
            || vertices
                .iter()
                .any(|v| !v.position.iter().all(|c| c.is_finite()))
        {
            return Err(Error::InvalidGeometry);
        }
        if vertices.len() > u32::MAX as usize || indices.len() > i32::MAX as usize {
            return Err(Error::CapacityOverflow);
        }
        #[cfg(any(
            feature = "vulkan-host",
            all(feature = "window", not(target_os = "macos")),
            test
        ))]
        let id = crate::mint_id(&NEXT_MESH)?;
        let owned_vertices = try_vec_from_slice(vertices)?;
        let owned_indices = try_vec_from_slice(indices)?;
        Ok(Self {
            #[cfg(any(
                feature = "vulkan-host",
                all(feature = "window", not(target_os = "macos")),
                test
            ))]
            id,
            #[cfg(any(
                feature = "vulkan-host",
                all(feature = "window", not(target_os = "macos"))
            ))]
            opaque: crate::vertices_opaque(vertices),
            vertices: owned_vertices,
            indices: owned_indices,
        })
    }

    /// The packed vertices indexes refer to.
    pub fn vertices(&self) -> &[Vertex] {
        &self.vertices
    }

    /// Triangle indexes, three per triangle.
    pub fn indices(&self) -> &[u32] {
        &self.indices
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Batch, Camera, Offscreen, Vertex};
    use std::sync::atomic::Ordering;

    fn close(a: [f32; 3], b: [f32; 3]) {
        for (x, y) in a.iter().zip(b) {
            assert!((x - y).abs() < 1e-6, "got {a:?}, expected {b:?}");
        }
    }

    fn quad_mesh() -> Mesh {
        let v = |x: f32, y: f32| Vertex::new([x, y, 0.], [255; 4]);
        Mesh::new(
            &[v(0., 0.), v(2., 0.), v(0., 2.), v(2., 2.)],
            &[0, 1, 2, 2, 1, 3],
        )
        .unwrap()
    }

    #[test]
    fn composition_applies_right_operand_first() {
        let rotate = Transform3D::rotation_y(std::f32::consts::FRAC_PI_2);
        let move_first = Transform3D::translation([10., 0., 0.]) * rotate;
        close(move_first.transform_point([1., 0., 0.]), [10., 0., -1.]);
        let rotate_last = rotate * Transform3D::translation([10., 0., 0.]);
        close(rotate_last.transform_point([1., 0., 0.]), [0., 0., -11.]);
        let scale_then_move = Transform3D::translation([1., 2., 3.])
            * Transform3D::scale([2., 2., 2.])
            * Transform3D::rotation_z(0.3);
        close(
            scale_then_move.transform_point([1., 0., 0.]),
            (Transform3D::translation([1., 2., 3.])
                * (Transform3D::scale([2., 2., 2.]) * Transform3D::rotation_z(0.3)))
            .transform_point([1., 0., 0.]),
        );
        close(
            Transform3D::IDENTITY.transform_point([3., -2., 5.]),
            [3., -2., 5.],
        );
    }

    #[test]
    fn axis_rotations_scale_and_apply_are_deterministic() {
        close(
            Transform3D::rotation_x(std::f32::consts::FRAC_PI_2).transform_point([0., 1., 0.]),
            [0., 0., 1.],
        );
        close(
            Transform3D::rotation_z(std::f32::consts::FRAC_PI_2).transform_point([1., 0., 0.]),
            [0., 1., 0.],
        );
        let scaled = Transform3D::scale([2., 3., 4.]) * Transform3D::translation([1., 1., 1.]);
        close(scaled.transform_point([1., 1., 1.]), [4., 6., 8.]);
        let mut vertices = [Vertex::new([1., 0., 0.], [9, 8, 7, 6])];
        Transform3D::rotation_y(std::f32::consts::FRAC_PI_2).apply(&mut vertices);
        close(vertices[0].position, [0., 0., -1.]);
        assert_eq!(vertices[0].color, [9, 8, 7, 6]);
    }

    #[test]
    fn checked_rejects_non_affine_bottom_rows() {
        let good = Transform3D::IDENTITY.columns();
        assert!(Transform3D::checked(good).is_ok());
        for bottom in [
            [0., 0., 0., 0.],
            [0., 0., 0., -1.],
            [0., 0., 0., 2.],
            [0.5, 0., 0., 1.],
            [0., 0., -1., 1.],
        ] {
            let mut columns = good;
            columns[0][3] = bottom[0];
            columns[1][3] = bottom[1];
            columns[2][3] = bottom[2];
            columns[3][3] = bottom[3];
            assert_eq!(
                Transform3D::checked(columns),
                Err(crate::Error::InvalidGeometry),
                "bottom row {bottom:?}"
            );
        }
        // Products of the affine builders stay affine, exactly.
        let product = Transform3D::translation([1., 2., 3.])
            * Transform3D::rotation_y(0.5)
            * Transform3D::scale([2.; 3]);
        assert!(product.validate().is_ok());
        assert!(
            Transform3D::look_at([0., 0., 5.], [0., 0., 0.], [0., 1., 0.])
                .unwrap()
                .validate()
                .is_ok()
        );
    }

    #[test]
    fn mesh_id_counter_rejects_exhaustion_without_wrapping() {
        let exhausted = AtomicU64::new(u64::MAX);
        assert_eq!(
            crate::mint_id(&exhausted),
            Err(crate::Error::CapacityOverflow)
        );
        assert_eq!(exhausted.load(Ordering::Relaxed), u64::MAX);
        let counter = AtomicU64::new(41);
        assert_eq!(crate::mint_id(&counter), Ok(41));
        assert_eq!(counter.load(Ordering::Relaxed), 42);
    }

    #[cfg(target_pointer_width = "64")]
    #[test]
    fn borrowed_views_keep_layers_small() {
        assert!(
            size_of::<crate::Layer<'static>>() <= 40,
            "{}",
            size_of::<crate::Layer<'static>>()
        );
    }

    #[test]
    fn nonfinite_transforms_are_checked() {
        let bad = Transform3D::translation([f32::NAN, 0., 0.]);
        assert_eq!(bad.validate(), Err(crate::Error::InvalidGeometry));
        assert_eq!(
            Transform3D::checked([[f32::INFINITY; 4]; 4]),
            Err(crate::Error::InvalidGeometry)
        );
        assert!(Transform3D::IDENTITY.validate().is_ok());
        assert!(Transform3D::rotation_y(f32::NAN).validate().is_err());
    }

    #[test]
    fn look_at_places_eye_at_origin_and_target_on_negative_z() {
        let view = Transform3D::look_at([0., 0., 5.], [0., 0., 0.], [0., 1., 0.]).unwrap();
        close(view.transform_point([0., 0., 5.]), [0., 0., 0.]);
        close(view.transform_point([0., 0., 0.]), [0., 0., -5.]);
        close(view.transform_point([1., 2., 5.]), [1., 2., 0.]);
        for (eye, target, up) in [
            ([0., 0., 0.], [0., 0., 0.], [0., 1., 0.]),
            ([0., 0., 5.], [0., 0., 0.], [0., 0., 1.]),
            ([0., 0., f32::NAN], [0., 0., 0.], [0., 1., 0.]),
            ([0., 0., 5.], [0., 0., 0.], [0., 0., 0.]),
        ] {
            assert_eq!(
                Transform3D::look_at(eye, target, up),
                Err(crate::Error::InvalidCamera),
                "{eye:?} {target:?} {up:?}"
            );
        }
    }

    #[test]
    fn camera_view_matches_translate_then_pitch() {
        let camera = Camera {
            distance: 6.,
            pitch_degrees: 90.,
        };
        let view = camera.view();
        // Pitch 90 then move back 6: up becomes forward, then -6 in z.
        close(view.transform_point([0., 1., 0.]), [0., 0., -5.]);
        close(view.transform_point([2., 0., 3.]), [2., -3., -6.]);
        let flat = Camera::default().view();
        close(flat.transform_point([1., 2., 3.]), [1., 2., -3.]);
    }

    #[test]
    fn mesh_rejects_invalid_indexes_and_odd_counts() {
        let v = [Vertex::default(); 3];
        assert_eq!(
            Mesh::new(&v, &[0, 1]).unwrap_err(),
            crate::Error::InvalidGeometry
        );
        assert_eq!(
            Mesh::new(&v, &[0, 1, 3]).unwrap_err(),
            crate::Error::InvalidGeometry
        );
        assert_eq!(
            Mesh::new(&[], &[0, 1, 2]).unwrap_err(),
            crate::Error::InvalidGeometry
        );
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let bad_vertices = [
                Vertex::new([bad, 0., 0.], [255; 4]),
                Vertex::default(),
                Vertex::default(),
            ];
            assert_eq!(
                Mesh::new(&bad_vertices, &[0, 1, 2]).unwrap_err(),
                crate::Error::InvalidGeometry,
                "position {bad}"
            );
        }
        let mesh = Mesh::new(&v, &[2, 1, 0]).unwrap();
        assert_eq!(mesh.vertices(), &v);
        assert_eq!(mesh.indices(), &[2, 1, 0]);
        let other = Mesh::new(&v, &[2, 1, 0]).unwrap();
        assert_ne!(mesh.id, other.id);
        assert!(Mesh::new(&[], &[]).is_ok());
    }

    #[test]
    fn expansion_counts_overflow_before_touching_batch() {
        assert_eq!(
            checked_expansion(usize::MAX, 3),
            Err(crate::Error::CapacityOverflow)
        );
        assert_eq!(
            checked_expansion(3, usize::MAX / 2),
            Err(crate::Error::CapacityOverflow)
        );
        assert_eq!(checked_expansion(4, 6), Ok(24));
    }

    #[test]
    fn vertex_limit_blocks_mesh_instances_without_touching_the_batch() {
        let mesh = quad_mesh();
        let at = Transform3D::translation([10., 0., 0.]);
        let mut batch = Batch::default();
        // One quad instance is 6 vertices. A cap of 6 admits the
        // first instance and rejects the second, through both the
        // plain and the hoisted expansion paths.
        batch.set_vertex_limit(Some(6)).unwrap();
        batch.mesh_instances(&mesh, &[at]).unwrap();
        let before = batch.vertices().to_vec();
        assert_eq!(
            batch.mesh_instances(&mesh, &[at]),
            Err(crate::Error::CapacityOverflow)
        );
        assert_eq!(
            batch.mesh_instance(&mesh, at),
            Err(crate::Error::CapacityOverflow)
        );
        assert_eq!(batch.vertices(), before.as_slice());
    }

    #[test]
    fn mesh_instances_expand_in_index_then_instance_order() {
        let mesh = quad_mesh();
        let at = |x: f32| Transform3D::translation([x, 0., 0.]);
        let mut batch = Batch::default();
        batch.mesh_instances(&mesh, &[at(10.), at(20.)]).unwrap();
        let want: Vec<[f32; 3]> = [
            [10., 0., 0.],
            [12., 0., 0.],
            [10., 2., 0.],
            [10., 2., 0.],
            [12., 0., 0.],
            [12., 2., 0.],
            [20., 0., 0.],
            [22., 0., 0.],
            [20., 2., 0.],
            [20., 2., 0.],
            [22., 0., 0.],
            [22., 2., 0.],
        ]
        .into_iter()
        .collect();
        let got: Vec<[f32; 3]> = batch.vertices().iter().map(|v| v.position).collect();
        assert_eq!(got, want);
    }

    fn naive_expansion(mesh: &Mesh, instances: &[Transform3D]) -> Vec<Vertex> {
        let mut out = Vec::new();
        for transform in instances {
            for &index in mesh.indices() {
                let source = mesh.vertices()[index as usize];
                out.push(Vertex {
                    position: transform.transform_point(source.position),
                    color: source.color,
                });
            }
        }
        out
    }

    fn cube_mesh() -> Mesh {
        let corners = [
            [-1., -1., -1.],
            [1., -1., -1.],
            [1., 1., -1.],
            [-1., 1., -1.],
            [-1., -1., 1.],
            [1., -1., 1.],
            [1., 1., 1.],
            [-1., 1., 1.],
        ];
        let vertices: Vec<Vertex> = corners
            .iter()
            .enumerate()
            .map(|(i, &p)| Vertex::new(p, [10 + i as u8 * 30, 200 - i as u8 * 20, 40, 255]))
            .collect();
        Mesh::new(
            &vertices,
            &[
                0, 1, 2, 0, 2, 3, 4, 6, 5, 4, 7, 6, 0, 4, 5, 0, 5, 1, 1, 5, 6, 1, 6, 2, 2, 6, 7, 2,
                7, 3, 3, 7, 4, 3, 4, 0,
            ],
        )
        .unwrap()
    }

    fn varied_instances(count: usize) -> Vec<Transform3D> {
        (0..count)
            .map(|k| {
                let a = k as f32 * 0.37;
                Transform3D::translation([k as f32 * 0.5, -(k as f32), 0.25 * k as f32])
                    * Transform3D::rotation_y(a)
                    * Transform3D::rotation_x(a * 0.5)
                    * Transform3D::scale([0.5 + k as f32 * 0.01, 1., 2.])
            })
            .collect()
    }

    #[test]
    fn cube_expansion_matches_naive_for_one_and_many_instances() {
        let mesh = cube_mesh();
        for count in [1usize, 2, 64] {
            let instances = varied_instances(count);
            let mut batch = Batch::default();
            batch.mesh_instances(&mesh, &instances).unwrap();
            assert_eq!(
                batch.vertices(),
                naive_expansion(&mesh, &instances).as_slice(),
                "{count} instances"
            );
        }
        let mut batch = Batch::default();
        batch.mesh_instance(&mesh, varied_instances(1)[0]).unwrap();
        assert_eq!(
            batch.vertices(),
            naive_expansion(&mesh, &varied_instances(1)).as_slice()
        );
    }

    #[test]
    fn unused_vertices_do_not_change_expansion() {
        let cube = cube_mesh();
        let mut vertices = cube.vertices().to_vec();
        for i in 0..100u8 {
            vertices.push(Vertex::new([i as f32, -(i as f32), 3.], [9, i, 9, 200]));
        }
        let mesh = Mesh::new(&vertices, cube.indices()).unwrap();
        let instances = varied_instances(8);
        let mut batch = Batch::default();
        batch.mesh_instances(&mesh, &instances).unwrap();
        assert_eq!(
            batch.vertices(),
            naive_expansion(&mesh, &instances).as_slice()
        );
    }

    #[test]
    fn empty_indices_and_instances_append_nothing() {
        let vertices = [Vertex::new([1., 2., 3.], [1, 2, 3, 4])];
        for mesh in [
            Mesh::new(&vertices, &[]).unwrap(),
            Mesh::new(&[], &[]).unwrap(),
            cube_mesh(),
        ] {
            let instances = varied_instances(3);
            let mut batch = Batch::default();
            batch.rect(0., 0., 1., 1., [255; 4]).unwrap();
            let before = batch.vertices().to_vec();
            if mesh.indices().is_empty() {
                batch.mesh_instances(&mesh, &instances).unwrap();
                assert_eq!(batch.vertices(), before.as_slice());
                assert!(naive_expansion(&mesh, &instances).is_empty());
            }
            batch.mesh_instances(&mesh, &[]).unwrap();
            assert_eq!(batch.vertices(), before.as_slice());
            assert!(naive_expansion(&mesh, &[]).is_empty());
        }
    }

    #[test]
    fn repeated_single_vertex_matches_naive() {
        let vertices = [
            Vertex::new([1., 0., 0.], [255, 0, 0, 255]),
            Vertex::new([0., 1., 0.], [0, 255, 0, 255]),
            Vertex::new([0., 0., 1.], [0, 0, 255, 255]),
        ];
        let mut indices = Vec::new();
        for _ in 0..100 {
            indices.extend_from_slice(&[0, 0, 0]);
        }
        indices.extend_from_slice(&[1, 2, 0]);
        let mesh = Mesh::new(&vertices, &indices).unwrap();
        let instances = varied_instances(4);
        let mut batch = Batch::default();
        batch.mesh_instances(&mesh, &instances).unwrap();
        assert_eq!(
            batch.vertices(),
            naive_expansion(&mesh, &instances).as_slice()
        );
    }

    #[test]
    fn invalid_instance_preserves_the_batch() {
        let mesh = quad_mesh();
        let mut batch = Batch::default();
        batch.rect(0., 0., 1., 1., [255; 4]).unwrap();
        let before = batch.vertices().to_vec();
        let bad = [
            Transform3D::IDENTITY,
            Transform3D::translation([f32::INFINITY, 0., 0.]),
        ];
        assert_eq!(
            batch.mesh_instances(&mesh, &bad),
            Err(crate::Error::InvalidGeometry)
        );
        assert_eq!(batch.vertices(), before.as_slice());
    }

    #[test]
    #[ignore = "env-gated mesh expansion benchmark, see RISCO_MESH_BENCH"]
    fn mesh_expansion_benchmark() {
        use std::time::Instant;
        if std::env::var_os("RISCO_MESH_BENCH") != Some("1".into()) {
            return;
        }
        // Cube: 8 shared vertices, 12 indexed triangles.
        let corner = |x: f32, y: f32, z: f32| Vertex::new([x, y, z], [200, 180, 160, 255]);
        let vertices = [
            corner(-1., -1., -1.),
            corner(1., -1., -1.),
            corner(1., 1., -1.),
            corner(-1., 1., -1.),
            corner(-1., -1., 1.),
            corner(1., -1., 1.),
            corner(1., 1., 1.),
            corner(-1., 1., 1.),
        ];
        let indices = [
            0, 1, 2, 0, 2, 3, 4, 6, 5, 4, 7, 6, 0, 4, 5, 0, 5, 1, 1, 5, 6, 1, 6, 2, 2, 6, 7, 2, 7,
            3, 3, 7, 4, 3, 4, 0,
        ];
        let mesh = Mesh::new(&vertices, &indices).unwrap();
        let instances: Vec<Transform3D> = (0..4096usize)
            .map(|k| {
                let a = k as f32 * 0.01;
                Transform3D::translation([(k % 64) as f32 * 0.1, (k / 64) as f32 * 0.1, 0.])
                    * Transform3D::rotation_y(a)
                    * Transform3D::scale([0.5; 3])
            })
            .collect();
        let mut template = Batch::default();
        template
            .mesh_instance(&mesh, Transform3D::IDENTITY)
            .unwrap();
        let soup: Vec<Vertex> = template.vertices().to_vec();
        assert_eq!(soup.len(), indices.len());
        fn run(mut work: impl FnMut(&mut Batch)) -> (u128, Batch) {
            let mut batch = Batch::default();
            for _ in 0..3 {
                batch.clear();
                work(&mut batch);
            }
            let ptr = batch.vertices().as_ptr();
            let mut samples = Vec::new();
            for _ in 0..11 {
                batch.clear();
                let start = Instant::now();
                work(&mut batch);
                samples.push(start.elapsed().as_nanos());
                assert_eq!(batch.vertices().as_ptr(), ptr, "steady state reallocates");
            }
            samples.sort_unstable();
            (samples[samples.len() / 2], batch)
        }
        let (expand_ns, expanded) = run(|batch| {
            batch.mesh_instances(&mesh, &instances).unwrap();
        });
        let mut chunk: Vec<Vertex> = soup.clone();
        let (soup_ns, manual) = run(|batch| {
            for transform in &instances {
                chunk.clone_from_slice(&soup);
                transform.apply(&mut chunk);
                batch.triangles(chunk.as_chunks::<3>().0).unwrap();
            }
        });
        assert_eq!(expanded.vertices(), manual.vertices());
        let view = crate::Camera::default().view();
        let start = Instant::now();
        let mut acc = 0f32;
        for _ in 0..20 {
            for instance in &instances {
                acc += (view * *instance).columns()[3][0];
            }
        }
        let matrix_ns = start.elapsed().as_nanos() / 20;
        eprintln!(
            "RISCO_MESH_BENCH instances={} indices={} vertices={} expanded_bytes={} indexed_bytes={} expand_ns={expand_ns} soup_ns={soup_ns} matrix_ns_per_frame={matrix_ns} acc={acc}",
            instances.len(),
            indices.len(),
            vertices.len(),
            std::mem::size_of_val(expanded.vertices()),
            vertices.len() * size_of::<Vertex>() + indices.len() * size_of::<u32>(),
        );
    }

    #[test]
    fn expanded_instances_cover_and_blend_in_order() {
        let mesh = quad_mesh();
        let tinted = |color: [u8; 4]| {
            let vertices: Vec<_> = mesh
                .vertices()
                .iter()
                .map(|v| Vertex::new(v.position, color))
                .collect();
            Mesh::new(&vertices, mesh.indices()).unwrap()
        };
        let red = tinted([255, 0, 0, 128]);
        let blue = tinted([0, 0, 255, 128]);
        let at2 = Transform3D::translation([2., 0., 0.]);
        // Red covers x 0..2, blue covers x 2..4; no overlap in this pair.
        let mut forward = Batch::default();
        forward
            .mesh_instances(&red, &[Transform3D::IDENTITY])
            .unwrap();
        forward.mesh_instances(&blue, &[at2]).unwrap();
        let mut image = Offscreen::new(4, 2).unwrap();
        image.clear([0; 4]);
        image.draw_batch(&forward);
        assert_eq!(image.pixel(0, 0), Some([128, 0, 0, 128]));
        assert_eq!(image.pixel(3, 0), Some([0, 0, 128, 128]));
        // Same transforms, overlapping: second instance blends over first.
        let mut overlap = Batch::default();
        overlap
            .mesh_instances(&red, &[Transform3D::IDENTITY])
            .unwrap();
        overlap
            .mesh_instances(&blue, &[Transform3D::IDENTITY])
            .unwrap();
        image.clear([0; 4]);
        image.draw_batch(&overlap);
        assert_eq!(image.pixel(0, 0), Some([64, 0, 128, 192]));
        // Reversing the order reverses the overlap result.
        let mut reversed = Batch::default();
        reversed
            .mesh_instances(&blue, &[Transform3D::IDENTITY])
            .unwrap();
        reversed
            .mesh_instances(&red, &[Transform3D::IDENTITY])
            .unwrap();
        image.clear([0; 4]);
        image.draw_batch(&reversed);
        assert_eq!(image.pixel(0, 0), Some([128, 0, 64, 192]));
    }
}
