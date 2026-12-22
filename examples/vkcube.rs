#![cfg_attr(windows, windows_subsystem = "windows")]

use risco::{
    Camera, Composition, DrawResult, Error, Event, INPUT_QUEUE_CAPACITY, Image, InputEvent, Key,
    Layer, Pacing, PointerButton, TexturedBatch, TexturedVertex, Transform3D, WindowOptions,
    with_window_options,
};

// The vkcube demo from KhronosGroup/Vulkan-Tools (the vkcube shipped by
// Linux distributions next to Mesa and the Vulkan loader), redrawn with
// Risco. Geometry, UVs, texture, eye, spin and keys follow cube.c and
// cube.frag. Two spots cannot match exactly through the public API and
// are handled where they are defined below. SCALE and tint().
const PPM: &[u8] = include_bytes!("vkcube-lunarg.ppm");
const CLEAR: [u8; 4] = [51, 51, 51, 255]; // vkcube clears with 0.2 grey.
const EYE: [f32; 3] = [0., 3., 5.];
const DISTANCE: f32 = 5.8309519; // |EYE|, so the camera sits at the vkcube eye.
const PITCH: f32 = 30.963_757; // atan2(3, 5) in the sign Camera uses.
const CAMERA: Camera = Camera {
    distance: DISTANCE,
    pitch_degrees: PITCH,
};
// Risco projects with focal 2 (near 1, half height 0.5). vkcube uses a
// 45 degree field of view, focal 1 / tan(22.5) = 2.41421. Scaling the
// cube by the ratio matches its angular size at the same eye distance.
const SCALE: f32 = 1.2071068;
// cube.frag light direction in clip space.
const LIGHT_DIR: [f32; 3] = [0.424, 0.566, 0.707];
const SPIN_DEGREES: f32 = 4.0;
const SPIN_STEP: f32 = 0.2;

// g_vertex_buffer_data and g_uv_buffer_data from cube.c, in order. Six
// faces of two triangles, at +/-1 on each axis.
const POSITIONS: [[f32; 3]; 36] = [
    [-1., -1., -1.],
    [-1., -1., 1.],
    [-1., 1., 1.],
    [-1., 1., 1.],
    [-1., 1., -1.],
    [-1., -1., -1.],
    [-1., -1., -1.],
    [1., 1., -1.],
    [1., -1., -1.],
    [-1., -1., -1.],
    [-1., 1., -1.],
    [1., 1., -1.],
    [-1., -1., -1.],
    [1., -1., -1.],
    [1., -1., 1.],
    [-1., -1., -1.],
    [1., -1., 1.],
    [-1., -1., 1.],
    [-1., 1., -1.],
    [-1., 1., 1.],
    [1., 1., 1.],
    [-1., 1., -1.],
    [1., 1., 1.],
    [1., 1., -1.],
    [1., 1., -1.],
    [1., 1., 1.],
    [1., -1., 1.],
    [1., -1., 1.],
    [1., -1., -1.],
    [1., 1., -1.],
    [-1., 1., 1.],
    [-1., -1., 1.],
    [1., 1., 1.],
    [-1., -1., 1.],
    [1., -1., 1.],
    [1., 1., 1.],
];
const UVS: [[f32; 2]; 36] = [
    [0., 1.],
    [1., 1.],
    [1., 0.],
    [1., 0.],
    [0., 0.],
    [0., 1.],
    [1., 1.],
    [0., 0.],
    [0., 1.],
    [1., 1.],
    [1., 0.],
    [0., 0.],
    [1., 0.],
    [1., 1.],
    [0., 1.],
    [1., 0.],
    [0., 1.],
    [0., 0.],
    [1., 0.],
    [0., 0.],
    [0., 1.],
    [1., 0.],
    [0., 1.],
    [1., 1.],
    [1., 0.],
    [0., 0.],
    [0., 1.],
    [0., 1.],
    [1., 1.],
    [1., 0.],
    [0., 0.],
    [0., 1.],
    [1., 0.],
    [0., 1.],
    [1., 1.],
    [1., 0.],
];

#[derive(Clone, Copy, Debug, PartialEq)]
struct Options {
    size: [u16; 2],
    frames: Option<u32>,
    pacing: Pacing,
}

fn parse_args(args: impl Iterator<Item = String>) -> Result<Options, String> {
    let usage = || {
        "Usage:\n  vkcube\t[--c <framecount>]\n\t[--width <width>] [--height <height>] [--unlocked]"
            .to_string()
    };
    let mut options = Options {
        size: [500, 500],
        frames: None,
        pacing: Pacing::Compositor,
    };
    let mut args = args;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--width" | "--height" => {
                let slot = if arg == "--width" { 0 } else { 1 };
                let text = args.next().ok_or_else(usage)?;
                let parsed: i64 = text.parse().map_err(|_| usage())?;
                if parsed <= 0 {
                    return Err(format!(
                        "The {arg} parameter must be greater than 0\n{}",
                        usage()
                    ));
                }
                options.size[slot] = u16::try_from(parsed).map_err(|_| usage())?;
            }
            "--c" => {
                let text = args.next().ok_or_else(usage)?;
                let parsed: i64 = text.parse().map_err(|_| usage())?;
                if parsed < 0 {
                    return Err(usage());
                }
                options.frames = Some(u32::try_from(parsed).map_err(|_| usage())?);
            }
            "--unlocked" => {
                options.pacing = Pacing::Unlocked;
            }
            _ => return Err(usage()),
        }
    }
    Ok(options)
}

fn lunarg_image() -> DrawResult<Image> {
    // Mirrors loadTexture in cube.c. The raster starts after the single
    // whitespace byte that follows the max value.
    let bad = || Error::InvalidImage;
    let mut rest = PPM.strip_prefix(b"P6").ok_or_else(bad)?;
    let number = |rest: &mut &[u8]| -> Result<u32, Error> {
        let start = rest
            .iter()
            .position(|b| !b.is_ascii_whitespace())
            .ok_or_else(bad)?;
        *rest = &rest[start..];
        let end = rest
            .iter()
            .position(|b| b.is_ascii_whitespace())
            .unwrap_or(rest.len());
        let text = std::str::from_utf8(&rest[..end]).map_err(|_| bad())?;
        let value: u32 = text.parse().map_err(|_| bad())?;
        *rest = &rest[end..];
        Ok(value)
    };
    let width = number(&mut rest)?;
    let height = number(&mut rest)?;
    if number(&mut rest)? != 255 {
        return Err(bad());
    }
    let raster = match rest.first() {
        Some(b) if b.is_ascii_whitespace() => &rest[1..],
        _ => return Err(bad()),
    };
    if raster.len() < (width as usize) * (height as usize) * 3 {
        return Err(bad());
    }
    let mut pixels = Vec::with_capacity((width as usize) * (height as usize) * 4);
    for texel in raster[..(width as usize) * (height as usize) * 3]
        .as_chunks::<3>()
        .0
    {
        pixels.extend_from_slice(texel);
        pixels.push(255);
    }
    Image::from_vec(width, height, pixels)
}

// Clip positions under the vkcube projection. Aspect stays 1 in
// cube.c even after a resize, and the square viewport is centered in
// the window. Risco derives its aspect from the window, so a
// non-square window shows the same square framing with clear color
// outside it instead of a centered viewport. The projection is
// diagonal except for the z row, so applying it after the affine
// view-model product is the whole computation. The negative focal
// on Y is the flip cube.c applies after building the matrix.
fn clip_positions(angle_degrees: f32) -> [[f32; 3]; 36] {
    let view =
        Transform3D::look_at(EYE, [0., 0., 0.], [0., 1., 0.]).expect("the vkcube eye rig is valid");
    let model_view = view * Transform3D::rotation_y(angle_degrees.to_radians());
    let focal = 1. / (22.5f32.to_radians()).tan();
    let (near, far) = (0.1f32, 100f32);
    let a = -((far + near) / (far - near));
    let b = -((2. * far * near) / (far - near));
    POSITIONS.map(|p| {
        let v = model_view.transform_point(p);
        [focal * v[0], -focal * v[1], a * v[2] + b]
    })
}

fn face_light(clip: &[[f32; 3]; 36], face: usize) -> f32 {
    // cube.frag takes the normal from screen space derivatives of the
    // clip position. On one triangle that is cross(C - A, B - A) of the
    // clip positions, which is constant across the face.
    let [a, b, c] = [clip[face * 6], clip[face * 6 + 1], clip[face * 6 + 2]];
    let sub = |p: [f32; 3], q: [f32; 3]| [p[0] - q[0], p[1] - q[1], p[2] - q[2]];
    let (u, v) = (sub(c, a), sub(b, a));
    let n = [
        u[1] * v[2] - u[2] * v[1],
        u[2] * v[0] - u[0] * v[2],
        u[0] * v[1] - u[1] * v[0],
    ];
    let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
    if len == 0. {
        return 0.;
    }
    let dot = (n[0] * LIGHT_DIR[0] + n[1] * LIGHT_DIR[1] + n[2] * LIGHT_DIR[2]) / len;
    dot.max(0.)
}

fn tint(light: f32) -> [u8; 4] {
    // vkcube samples an sRGB texture and encodes light * texel back to
    // sRGB in the fragment shader. Risco samples UNORM with no decode
    // or encode stage. The sRGB curve is a power law, so it factors
    // over the product and encode(light) as tint lands within a few
    // bytes of the vkcube result on dim texels, exact at black and
    // white. The offset terms keep it an approximation, not equality.
    let encoded = if light <= 0.0031308 {
        light * 12.92
    } else {
        1.055 * light.powf(1. / 2.4) - 0.055
    };
    let byte = (encoded.clamp(0., 1.) * 255.).round() as u8;
    [byte, byte, byte, 255]
}

// The cube is built once (scaled template, placeholder tint). Spinning
// moves the eye instead of the geometry, so a frame only rewrites the
// 36 tint bytes through the view below.
fn cube_vertices() -> [TexturedVertex; 36] {
    let scale = Transform3D::scale([SCALE; 3]);
    std::array::from_fn(|i| {
        TexturedVertex::new(scale.transform_point(POSITIONS[i]), [255; 4], UVS[i])
    })
}

fn face_tints(angle_degrees: f32) -> [risco::Color; 6] {
    let clip = clip_positions(angle_degrees);
    std::array::from_fn(|face| tint(face_light(&clip, face)))
}

fn apply_tints(vertices: &mut [TexturedVertex], angle_degrees: f32) {
    let tints = face_tints(angle_degrees);
    for (i, vertex) in vertices.iter_mut().enumerate() {
        vertex.color = tints[i / 6];
    }
}

// Rotating the eye by -angle around Y gives the same view space as
// rotating the model by +angle under the fixed eye, so the static cube
// lands in the same clip positions cube.c produces.
fn view_for_angle(angle_degrees: f32) -> Transform3D {
    let eye = Transform3D::rotation_y(-angle_degrees.to_radians()).transform_point(EYE);
    Transform3D::look_at(eye, [0., 0., 0.], [0., 1., 0.]).expect("the vkcube eye rig is valid")
}

struct Cube {
    // Total rotation applied so far. cube.c accumulates it into the
    // model matrix by spin_degrees on every draw and re-orthonormalizes,
    // which is the same rotation with the angle kept instead.
    angle_degrees: f32,
    spin_degrees: f32,
    paused: bool,
}

impl Cube {
    fn new() -> Self {
        Self {
            angle_degrees: 0.,
            spin_degrees: SPIN_DEGREES,
            paused: false,
        }
    }

    fn advance(&mut self) {
        self.angle_degrees = (self.angle_degrees + self.spin_degrees).rem_euclid(360.);
    }

    // Returns true when the event asks to quit. The Wayland vkcube acts
    // on key release only, so presses and held keys do nothing here.
    fn handle(&mut self, event: InputEvent) -> bool {
        let InputEvent::Key {
            key,
            pressed: false,
        } = event
        else {
            return false;
        };
        match key {
            Key::ESCAPE => true,
            Key::LEFT => {
                self.spin_degrees -= SPIN_STEP;
                false
            }
            Key::RIGHT => {
                self.spin_degrees += SPIN_STEP;
                false
            }
            Key::SPACE => {
                self.paused = !self.paused;
                false
            }
            _ => false,
        }
    }
}

fn main() -> DrawResult {
    let options = match parse_args(std::env::args().skip(1)) {
        Ok(options) => options,
        Err(message) => {
            eprintln!("{message}");
            std::process::exit(1);
        }
    };
    let image = lunarg_image()?;
    let mut cube = Cube::new();
    let mut batch = TexturedBatch::default();
    batch.reserve_triangles(12)?;
    let mut presented = 0u32;
    let mut last_size = [0, 0];
    let mut window_options = WindowOptions::new(c"vkcube", options.size);
    window_options.pacing = options.pacing;
    with_window_options::<1, _>(window_options, |window, renderer| {
        window.set_close_on_escape(false);
        let texture = renderer.create_texture(&image)?;
        for triangle in cube_vertices().as_chunks::<3>().0 {
            batch.triangle(texture, *triangle)?;
        }
        let mut events = [InputEvent::Reset; INPUT_QUEUE_CAPACITY];
        'outer: while let Event::Redraw { size, .. } = window.wait()? {
            let was_paused = cube.paused;
            for &event in window.drain_input(&mut events) {
                match event {
                    InputEvent::PointerButton {
                        button: PointerButton::LEFT,
                        pressed: true,
                    } => window.start_drag()?,
                    _ if cube.handle(event) => break 'outer,
                    _ => {}
                }
            }
            if size[0] <= 0 || size[1] <= 0 {
                continue;
            }
            let toggled = cube.paused != was_paused;
            if cube.paused && !toggled && size == last_size && presented > 0 {
                continue;
            }
            if !cube.paused {
                cube.advance();
                window.request_frame()?;
            }
            apply_tints(batch.vertices_mut(), cube.angle_degrees);
            let view = view_for_angle(cube.angle_degrees);
            renderer.present(&Composition {
                clear: CLEAR,
                camera: CAMERA,
                layers: [Layer::TexturedWorldView(&batch, &view)],
            })?;
            last_size = size;
            if !cube.paused {
                presented += 1;
                if options
                    .frames
                    .is_some_and(|limit| limit > 0 && presented >= limit)
                {
                    break;
                }
            }
        }
        renderer.destroy_texture(texture)?;
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use risco::PointerAxis;

    include!("shared/events.rs");

    fn close(actual: [f32; 3], expected: [f32; 3]) {
        for (a, e) in actual.iter().zip(expected) {
            assert!(
                (a - e).abs() < 1e-4,
                "got {actual:?}, expected {expected:?}"
            );
        }
    }

    #[test]
    fn template_is_the_unit_cube_with_full_face_uvs() {
        for face in 0..6 {
            let verts = &POSITIONS[face * 6..face * 6 + 6];
            let axis = (0..3)
                .find(|&axis| verts.iter().all(|v| v[axis] == verts[0][axis]))
                .expect("each face is planar");
            assert!(verts.iter().all(|v| v[axis].abs() == 1.));
            let mut uvs: Vec<[f32; 2]> = UVS[face * 6..face * 6 + 6].to_vec();
            uvs.sort_by(|a, b| a.partial_cmp(b).unwrap());
            uvs.dedup();
            assert_eq!(uvs, [[0., 0.], [0., 1.], [1., 0.], [1., 1.]], "face {face}");
            // The corner shared by both triangles must carry the same
            // UV in each, or the texture tears along the diagonal.
            for (position, uv) in verts.iter().zip(&UVS[face * 6..face * 6 + 6]) {
                for (other, other_uv) in verts.iter().zip(&UVS[face * 6..face * 6 + 6]) {
                    if position == other {
                        assert_eq!(uv, other_uv, "face {face} corner {position:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn camera_places_the_vkcube_eye_at_the_origin() {
        let view = CAMERA.view();
        close(view.transform_point(EYE), [0., 0., 0.]);
        close(view.transform_point([0., 0., 0.]), [0., 0., -DISTANCE]);
    }

    #[test]
    fn spin_advances_by_the_angle_each_frame_and_wraps() {
        let mut cube = Cube::new();
        cube.advance();
        assert_eq!(cube.angle_degrees, 4.);
        for _ in 0..89 {
            cube.advance();
        }
        assert_eq!(cube.angle_degrees, 0.);
    }

    #[test]
    fn keys_act_on_release_like_the_wayland_vkcube() {
        let mut cube = Cube::new();
        assert!(!cube.handle(key(Key::RIGHT, true)));
        assert_eq!(cube.spin_degrees, 4.);
        assert!(!cube.handle(key(Key::RIGHT, false)));
        assert!((cube.spin_degrees - 4.2).abs() < 1e-6);
        assert!(!cube.handle(key(Key::LEFT, false)));
        assert!((cube.spin_degrees - 4.).abs() < 1e-6);
        assert!(!cube.handle(key(Key::LEFT, false)));
        assert!((cube.spin_degrees - 3.8).abs() < 1e-6);
        assert!(!cube.handle(held(Key::SPACE)));
        assert!(!cube.paused);
        assert!(!cube.handle(key(Key::SPACE, true)));
        assert!(!cube.paused);
        assert!(!cube.handle(key(Key::SPACE, false)));
        assert!(cube.paused);
        assert!(!cube.handle(key(Key::ESCAPE, true)));
        assert!(cube.handle(key(Key::ESCAPE, false)));
        let mut cube = Cube::new();
        assert!(!cube.handle(enter([10., 10.])));
        assert!(!cube.handle(button(PointerButton::LEFT, true)));
        assert!(!cube.handle(motion([10., 10.])));
        assert!(!cube.handle(axis(PointerAxis::VERTICAL, 4.)));
        assert!(!cube.paused);
        assert_eq!(cube.spin_degrees, 4.);
    }

    #[test]
    fn lights_at_zero_angle_match_the_vkcube_shader() {
        // Face order is -X, -Z, -Y, +Y, +X, +Z as in cube.c.
        let clip = clip_positions(0.);
        let lights: Vec<f32> = (0..6).map(|face| face_light(&clip, face)).collect();
        let expected = [0.4240, 0., 0., 0.9034, 0., 0.5493];
        for (light, want) in lights.iter().zip(expected) {
            assert!((light - want).abs() < 1e-3, "got {light}, expected {want}");
        }
    }

    #[test]
    fn top_face_light_is_constant_under_y_spin() {
        for angle in [0., 37., 90., 200.] {
            assert_eq!(face_tints(angle)[3], [244, 244, 244, 255]);
        }
    }

    #[test]
    fn tint_encodes_light_with_the_vkcube_curve() {
        assert_eq!(tint(0.), [0, 0, 0, 255]);
        assert_eq!(tint(1.), [255, 255, 255, 255]);
        assert_eq!(tint(0.5493)[0], 196);
        assert_eq!(tint(0.9034)[0], 244);
    }

    #[test]
    fn cube_vertices_scale_the_template_once() {
        let vertices = cube_vertices();
        let scaled = POSITIONS.map(|p| [p[0] * SCALE, p[1] * SCALE, p[2] * SCALE]);
        for (vertex, want) in vertices.iter().zip(scaled) {
            assert_eq!(vertex.position, want);
        }
        assert_eq!(vertices[0].uv, UVS[0]);
        assert!(vertices.iter().all(|v| v.color == [255; 4]));
    }

    #[test]
    fn orbit_view_matches_rotating_the_model() {
        let fixed =
            Transform3D::look_at(EYE, [0., 0., 0.], [0., 1., 0.]).expect("the vkcube eye rig");
        for angle in [0., 4., 37., 90., 200.] {
            let view = view_for_angle(angle);
            let model = Transform3D::rotation_y(angle.to_radians());
            for point in POSITIONS {
                let want = fixed.transform_point(model.transform_point(point));
                let got = view.transform_point(point);
                for (g, w) in got.iter().zip(want) {
                    assert!(
                        (g - w).abs() < 1e-4,
                        "angle {angle}: got {got:?}, want {want:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn apply_tints_recolors_faces_without_moving_geometry() {
        let mut vertices = cube_vertices();
        let before: Vec<([f32; 3], [f32; 2])> =
            vertices.iter().map(|v| (v.position, v.uv)).collect();
        apply_tints(&mut vertices, 4.);
        assert_eq!(
            vertices
                .iter()
                .map(|v| (v.position, v.uv))
                .collect::<Vec<_>>(),
            before
        );
        let tints = face_tints(4.);
        for face in 0..6 {
            assert!(
                vertices[face * 6..face * 6 + 6]
                    .iter()
                    .all(|v| v.color == tints[face]),
                "face {face} tint mismatch"
            );
        }
    }

    #[test]
    fn lunarg_texture_parses_to_rgba() {
        let image = lunarg_image().unwrap();
        let pixels = image.pixels();
        assert_eq!(pixels.len(), 256 * 256 * 4);
        assert_eq!(&pixels[0..4], &[117, 117, 117, 255]);
        let white = (76 * 256 + 141) * 4;
        assert_eq!(&pixels[white..white + 4], &[255, 255, 255, 255]);
        assert!(pixels.as_chunks::<4>().0.iter().all(|t| t[3] == 255));
    }

    #[test]
    fn arguments_match_vkcube_width_height_and_count() {
        let none = parse_args([].into_iter()).unwrap();
        assert_eq!(none.size, [500, 500]);
        assert_eq!(none.frames, None);
        assert_eq!(none.pacing, Pacing::Compositor);
        let unlocked = parse_args(["--unlocked"].into_iter().map(String::from)).unwrap();
        assert_eq!(unlocked.pacing, Pacing::Unlocked);
        assert_eq!(unlocked.size, [500, 500]);
        assert_eq!(unlocked.frames, None);
        let sized = parse_args(
            [
                "--width",
                "800",
                "--height",
                "600",
                "--c",
                "10",
                "--unlocked",
            ]
            .into_iter()
            .map(String::from),
        )
        .unwrap();
        assert_eq!(sized.size, [800, 600]);
        assert_eq!(sized.frames, Some(10));
        assert_eq!(sized.pacing, Pacing::Unlocked);
        for bad in [
            vec!["--width"],
            vec!["--width", "0"],
            vec!["--width", "abc"],
            vec!["--height", "-3"],
            vec!["--c", "-1"],
            vec!["--c"],
            vec!["--bogus"],
        ] {
            assert!(
                parse_args(bad.iter().map(|arg| arg.to_string())).is_err(),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn two_hundred_frames_match_a_fresh_spin() {
        let mut cube = Cube::new();
        for _ in 0..200 {
            cube.advance();
        }
        assert_eq!(cube.angle_degrees, 80.);
        let mut spun = cube_vertices();
        apply_tints(&mut spun, cube.angle_degrees);
        let mut fresh = cube_vertices();
        apply_tints(&mut fresh, 80.);
        assert_eq!(spun, fresh);
        assert_eq!(
            view_for_angle(cube.angle_degrees).columns(),
            view_for_angle(80.).columns()
        );
    }
}
