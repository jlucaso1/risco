use super::{Connection, DRAWS, Gpu, take_opaque_draws};
use crate::{
    Batch, Camera, Composition, DrawResult, Event, Layer, Mesh, Transform3D as Matrix, Vertex,
};

fn tile(color: [u8; 4]) -> DrawResult<Mesh> {
    let corners = [[-1., -1., 0.], [1., -1., 0.], [1., 1., 0.], [-1., 1., 0.]];
    Mesh::new(&corners.map(|p| Vertex::new(p, color)), &[0, 1, 2, 2, 3, 0])
}

pub(super) fn calls(count: usize) -> usize {
    if count >= 256 { 1 } else { count }
}

#[test]
#[ignore = "requires Wayland and GPU readback"]
fn instance_ranges_survive_growth_reordering_and_reuse() -> DrawResult {
    Connection::with_window(c"Instance ranges", [256, 256], |window| {
        let mut gpu = Gpu::open(window)?;
        let red = tile([252, 48, 66, 160])?;
        let green = tile([46, 224, 134, 255])?;
        let camera = Camera::new(4., 0.)?;
        let shifted = camera.view() * Matrix::translation([0.25, 0., 0.]);
        let clear = [4, 9, 16, 255];
        let mut overlay = Batch::default();
        overlay.rect(20., 30., 14., 8., [80, 136, 229, 160])?;
        let mut expanded = Batch::default();
        let mut markers = Batch::default();
        let mut grid = Vec::with_capacity(4096);
        // Recording is per swapchain image. An image re-acquired for an
        // indexed render with the same draw key as its last submit
        // legally skips recording when both indexed groups stream
        // matrices. Track each image's last recorded key here, cleared
        // by custom renders, reference submits, and the invalidate
        // rebuild below.
        let mut recorded: std::collections::HashMap<usize, u32> = std::collections::HashMap::new();
        // At z=0 the projection maps 1/64 unit to one pixel. The translation
        // changes on consecutive equal counts without moving the source slice.
        for (phase, n) in [
            0, 1, 2, 31, 32, 48, 48, 255, 256, 257, 4096, 4096, 7, 1, 0, 128, 3, 3,
        ]
        .into_iter()
        .enumerate()
        {
            grid.clear();
            for i in 0..n {
                let x = (i % 64) as f32 * 4. + 1. + (phase % 2) as f32;
                let y = (i / 64) as f32 * 4. + 2.;
                grid.push(
                    Matrix::translation([x / 64. - 2., y / 64. - 2., 0.])
                        * Matrix::scale([1. / 64.; 3]),
                );
            }
            let marker = |x| Matrix::translation([x, 0., 1.]) * Matrix::scale([0.1875; 3]);
            let mut fixed = [marker(100.); 256];
            fixed[..3].copy_from_slice(&[marker(-1.), marker(0.), marker(1.)]);
            let (a, b) = if phase % 3 == 0 {
                (&green, &red)
            } else {
                (&red, &green)
            };
            let indexed = Composition {
                camera,
                clear,
                layers: [
                    Layer::IndexedWorld(a, &grid, None),
                    Layer::Flat(&overlay),
                    Layer::IndexedWorld(b, &fixed, Some(&shifted)),
                ],
            };
            if phase == 8 {
                gpu.invalidate();
                recorded.clear();
            }
            DRAWS.take();
            window.request_frame()?;
            let got = gpu.render_pixels(&indexed)?;
            assert!(matches!(window.wait()?, Event::Redraw { .. }));
            let custom = (1..256).contains(&n);
            let run_key = if n >= 256 { n as u32 } else { 0 };
            let image = gpu.image_index();
            let expected = if !custom && recorded.get(&image) == Some(&run_key) {
                (0, 0)
            } else {
                (calls(n) + 1 + calls(fixed.len()), 6 * (n + 1 + fixed.len()))
            };
            assert_eq!(DRAWS.take(), expected, "phase {phase}");
            if custom {
                recorded.remove(&image);
            } else {
                recorded.insert(image, run_key);
            }
            expanded.clear();
            markers.clear();
            expanded.mesh_instances(a, &grid)?;
            markers.mesh_instances(b, &fixed)?;
            let reference = Composition {
                camera,
                clear,
                layers: [
                    Layer::World(&expanded),
                    Layer::Flat(&overlay),
                    Layer::WorldView(&markers, &shifted),
                ],
            };
            window.request_frame()?;
            let wanted = gpu.render_pixels(&reference)?;
            assert!(matches!(window.wait()?, Event::Redraw { .. }));
            recorded.remove(&gpu.image_index());
            assert_eq!(got.len(), wanted.len());
            let diff = got
                .iter()
                .zip(&wanted)
                .position(|(&x, &y)| x.abs_diff(y) > 1);
            assert_eq!(diff, None, "phase {phase}, {n} instances");
            assert!(
                wanted
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .any(|p| p[0] > 120 || p[1] > 120)
            );
        }
        Ok(())
    })
}

#[cfg(feature = "textures")]
#[test]
#[ignore = "requires Wayland and GPU readback"]
fn mixed_instances_preserve_depth_blending_and_texture_bindings() -> DrawResult {
    use crate::{Image, Rect, TexturedBatch};
    Connection::with_window(c"Instance overlap", [256, 256], |window| {
        let mut gpu = Gpu::open(window)?;
        let texture = gpu.create_texture(&Image::new(1, 1, &[237, 95, 50, 255])?)?;
        let mut overlay = TexturedBatch::default();
        overlay.draw_image(texture, Rect::new(80., 70., 88., 84.), [255, 255, 255, 128])?;
        let camera = Camera::new(4., 0.)?;
        let clear = [11, 32, 43, 255];
        let mut expanded = Batch::default();
        let mut foreground = Batch::default();
        let vertex = |x, y, r| Vertex::new([x, y, 0.], [r, 64, 255 - r, 144]);
        let gradient = Mesh::new(
            &[
                vertex(-1., -1., 0),
                vertex(1., -1., 255),
                vertex(1., 1., 255),
                vertex(-1., 1., 0),
            ],
            &[0, 1, 2, 2, 3, 0],
        )?;
        let front = tile([97, 230, 201, 192])?;
        let model = |x, z| Matrix::translation([x, 0., z]) * Matrix::scale([0.5, 0.75, 1.]);
        let near = [model(0., 2.)];
        foreground.mesh_instances(&front, &near)?;
        let mut transforms = [model(100., 0.); 256];
        transforms[..3].copy_from_slice(&[model(-0.25, 0.), model(0.25, 0.), model(0., 1.)]);
        let mut previous = None;
        for _ in 0..3 {
            let plan = Composition {
                clear,
                camera,
                layers: [
                    Layer::IndexedWorld(&gradient, &transforms, None),
                    Layer::TexturedFlat(&overlay),
                    Layer::IndexedWorld(&front, &near, None),
                    Layer::TexturedFlat(&overlay),
                ],
            };
            window.request_frame()?;
            let pixels = gpu.render_pixels(&plan)?;
            assert!(matches!(window.wait()?, Event::Redraw { .. }));
            expanded.clear();
            expanded.mesh_instances(&gradient, &transforms)?;
            let reference = Composition {
                clear,
                camera,
                layers: [
                    Layer::World(&expanded),
                    Layer::TexturedFlat(&overlay),
                    Layer::World(&foreground),
                    Layer::TexturedFlat(&overlay),
                ],
            };
            window.request_frame()?;
            let expected = gpu.render_pixels(&reference)?;
            assert!(matches!(window.wait()?, Event::Redraw { .. }));
            assert_eq!(pixels.len(), expected.len());
            assert!(
                pixels
                    .iter()
                    .zip(expected)
                    .all(|(&p, q)| p.abs_diff(q) <= 1)
            );
            if let Some(last) = previous.replace(pixels) {
                assert_ne!(
                    previous.as_deref(),
                    Some(last.as_slice()),
                    "depth order should change the image"
                );
            }
            transforms[..3].rotate_left(1);
        }
        gpu.destroy_texture(texture)?;
        Ok(())
    })
}

#[test]
#[ignore = "requires Vulkan readback"]
fn dense_transforms_refresh_without_recording_the_same_draw() -> DrawResult {
    Connection::with_window(c"Instance command reuse", [128, 128], |window| {
        let mut gpu = Gpu::open(window)?;
        let mesh = tile([233, 27, 29, 255])?;
        let hidden = Matrix::translation([100., 0., 0.]);
        let mut models = [hidden; 257];
        let mut seen = std::collections::HashSet::new();
        let mut reused = false;
        for i in 0..24 {
            models[255] = if i % 2 == 0 { Matrix::IDENTITY } else { hidden };
            let view = Camera::new(4., 0.)?.view();
            let layer = match i {
                18 => Layer::Empty,
                19 => Layer::IndexedWorld(&mesh, &models[..255], None),
                20.. => {
                    models[256] = Matrix::IDENTITY;
                    Layer::IndexedWorld(&mesh, &models, None)
                }
                _ => Layer::IndexedWorld(&mesh, &models[..256], Some(&view)),
            };
            DRAWS.take();
            let pixels = gpu.render_pixels(&Composition {
                camera: Camera::new(4., 0.)?,
                clear: [0, 0, 0, 255],
                layers: [layer],
            })?;
            let [w, h] = window.size();
            let center = ((h / 2 * w + w / 2) * 4) as usize;
            assert_eq!(pixels[center] > 128, i >= 20 || (i < 18 && i % 2 == 0));
            if i < 18 {
                let new = seen.insert(gpu.image_index());
                assert_eq!(DRAWS.take().0, usize::from(new));
                reused |= !new;
            }
        }
        assert!(reused);
        Ok(())
    })
}

#[test]
#[ignore = "requires Wayland and GPU readback"]
fn opaque_meshes_skip_blending_in_both_draw_paths() -> DrawResult {
    Connection::with_window(c"Opaque instances", [256, 256], |window| {
        let mut gpu = Gpu::open(window)?;
        let opaque = tile([46, 224, 134, 255])?;
        let translucent = tile([252, 48, 66, 160])?;
        let camera = Camera::new(4., 0.)?;
        let clear = [4, 9, 16, 255];
        let few = [Matrix::IDENTITY; 3];
        let many = [Matrix::IDENTITY; 256];
        // Below the instancing threshold each instance is a draw on
        // the plain world pipeline; at the threshold the run is one
        // instanced draw. Both bind the opaque variant only for a
        // mesh whose vertices are all alpha 255.
        for (mesh, instances, want) in [
            (&opaque, &few[..], 3),
            (&opaque, &many[..], 1),
            (&translucent, &few[..], 0),
            (&translucent, &many[..], 0),
        ] {
            let plan = Composition {
                camera,
                clear,
                layers: [Layer::IndexedWorld(mesh, instances, None)],
            };
            take_opaque_draws();
            window.request_frame()?;
            let pixels = gpu.render_pixels(&plan)?;
            assert!(matches!(window.wait()?, Event::Redraw { .. }));
            assert_eq!(take_opaque_draws(), want);
            assert!(pixels.iter().any(|&byte| byte > 120));
        }
        Ok(())
    })
}
