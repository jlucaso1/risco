use super::{BINDS, DRAWS};
use crate::{Batch, Camera, Composition, DrawResult, Event, Layer, Vertex, with_window};

#[test]
#[ignore = "requires Wayland and GPU readback"]
fn repeated_binds_skip_equal_state() -> DrawResult {
    with_window::<6, _>(c"Vulkan bindings", [320, 240], |window, renderer| {
        let mut red = Batch::default();
        let mut green = Batch::default();
        let mut world = Batch::default();
        red.rect(0., 0., 64., 240., [255, 0, 0, 255])?;
        green.rect(64., 0., 64., 240., [0, 255, 0, 255])?;
        world.triangle(
            [[-1., -1., 0.], [1., -1., 0.], [0., 1., 0.]]
                .map(|p| Vertex::new(p, [255, 0, 255, 255])),
        )?;
        #[cfg(feature = "textures")]
        let (left, right, center) = {
            use crate::{Image, Rect, TexturedBatch};
            let mut left = TexturedBatch::default();
            let mut right = TexturedBatch::default();
            let blue = renderer.create_texture(&Image::new(1, 1, &[0, 0, 255, 255])?)?;
            let white = renderer.create_texture(&Image::new(1, 1, &[255; 4])?)?;
            left.draw_image(blue, Rect::new(192., 0., 32., 240.), [255; 4])?;
            right.draw_image(white, Rect::new(224., 0., 32., 240.), [255; 4])?;
            let mut center = TexturedBatch::default();
            center.draw_image(blue, Rect::new(-0.5, -0.5, 1., 1.), [255; 4])?;
            (left, right, center)
        };
        let mut check =
            |layers: [Layer<'_>; 6], binds, draws, samples: &[(usize, [u8; 3])]| -> DrawResult {
                assert!(matches!(window.wait()?, Event::Redraw { .. }));
                window.0.resize_for_test([320, 240]);
                window.request_frame()?;
                let pixels = renderer.gpu.render_pixels(&Composition {
                    clear: [0, 0, 0, 255],
                    camera: Camera::default(),
                    layers,
                })?;
                assert_eq!(BINDS.take(), binds);
                assert_eq!(DRAWS.take().0, draws);
                let row = (240 - 1 - 120) * 320;
                for &(x, rgb) in samples {
                    let index = (row + x) * 4;
                    assert_eq!(pixels[index..index + 3], rgb, "x={x}");
                }
                Ok(())
            };
        use Layer::{Empty, Flat, World};
        check(
            [Flat(&red), Empty, Flat(&green), Empty, Empty, Empty],
            [1, 1, 1],
            2,
            &[(32, [255, 0, 0]), (96, [0, 255, 0])],
        )?;
        check(
            [Flat(&red), World(&world), Flat(&green), Empty, Empty, Empty],
            [1, 3, 3],
            3,
            &[(32, [255, 0, 0]), (96, [0, 255, 0]), (160, [255, 0, 255])],
        )?;
        #[cfg(feature = "textures")]
        check(
            [
                Layer::TexturedFlat(&left),
                Empty,
                Layer::TexturedFlat(&right),
                Flat(&red),
                Layer::TexturedWorld(&center),
                Flat(&green),
            ],
            [4, 4, 4],
            5,
            &[
                (32, [255, 0, 0]),
                (96, [0, 255, 0]),
                (160, [0, 0, 255]),
                (208, [0, 0, 255]),
                (240, [255; 3]),
            ],
        )?;
        assert!(matches!(window.wait()?, Event::Redraw { .. }));
        Ok(())
    })
}
