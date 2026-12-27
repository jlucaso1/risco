use super::{
    Connection, DrawResult, Gpu, assert_rgb, center_rgb, comp, render_frame, rgb_close, sample_rgb,
    sample_rgba,
};
#[cfg(feature = "textures")]
use crate::Texture;
use crate::platform::Event;

#[cfg(feature = "textures")]
fn render_texture(gpu: &mut Gpu, window: &Connection, texture: Texture) -> DrawResult<Vec<u8>> {
    use crate::{Layer, Rect, TexturedBatch};
    let mut batch = TexturedBatch::default();
    batch.draw_image(texture, Rect::new(32., 16., 128., 128.), [255; 4])?;
    let plan = comp(
        [0, 0, 0, 255],
        crate::Camera::default(),
        [Layer::TexturedFlat(&batch), Layer::Empty, Layer::Empty],
    );
    render_frame(gpu, window, &plan)
}

#[cfg(feature = "textures")]
fn texel(pixels: &[u8], window: &Connection, x: usize, y: usize) -> [u8; 3] {
    texel_in(pixels, window, 8, x, y)
}

/// Sample the center of texel `(x, y)` of an `across` by `across`
/// texture drawn by [`render_texture`] into the 128x128 rect at
/// (32, 16). The spacing follows the texture size: an 8x8 texture
/// has 16-pixel texels, a 2x2 has 64-pixel texels, and sampling
/// one with the other's spacing lands in the wrong texel.
#[cfg(feature = "textures")]
fn texel_in(pixels: &[u8], window: &Connection, across: usize, x: usize, y: usize) -> [u8; 3] {
    let half = 64 / across;
    sample_rgb(
        pixels,
        window,
        32 + (2 * x + 1) * half,
        16 + (2 * y + 1) * half,
    )
}

#[cfg(feature = "textures")]
fn close_texel(got: [u8; 3], want: [u8; 3]) -> bool {
    // Pixel centers sit half a pixel off each texel center, so linear
    // filtering blends a few percent of the neighboring texel. A2
    // swapchain formats quantize further. Stale texels differ by far more.
    rgb_close(got, want, 20)
}

#[test]
#[ignore = "requires a Wayland compositor and GPU readback"]
fn textured_layer_orientation_alpha_and_update() -> DrawResult {
    use crate::{Batch, Composition, Image, Layer, Rect, TexturedBatch};
    Connection::with_window(c"Risco texture test", [320, 240], |window| {
        let mut gpu = Gpu::open(window)?;
        // Row zero is the top row. The last texel is half transparent white.
        let mut image = Image::new(
            2,
            2,
            &[
                255, 0, 0, 255, //
                0, 255, 0, 255, //
                0, 0, 255, 255, //
                255, 255, 255, 128,
            ],
        )?;
        let texture = gpu.create_texture(&image)?;
        let wide = Image::new(1 << 20, 1, &vec![0; (1 << 20) * 4])?;
        assert_eq!(gpu.create_texture(&wide), Err(crate::Error::InvalidImage));
        let other = Image::new(2, 2, &[0; 16])?;
        assert_eq!(
            gpu.update_texture(texture, &other),
            Err(crate::Error::InvalidImage)
        );
        gpu.update_texture(texture, &image)?;
        let mut empty = Batch::default();
        empty.retain();
        let mut textured = TexturedBatch::default();
        textured.draw_image(texture, Rect::new(32., 32., 128., 128.), [255; 4])?;
        let mut overlay = Batch::default();
        overlay.rect(32., 32., 64., 64., [255, 255, 0, 128])?;
        overlay.retain();
        let plan = comp(
            [0, 0, 0, 255],
            crate::Camera::default(),
            [
                Layer::Flat(&empty),
                Layer::TexturedFlat(&textured),
                Layer::Flat(&overlay),
            ],
        );
        let pixels = render_frame(&mut gpu, window, &plan)?;
        // Top left texel under the translucent yellow overlay.
        assert_rgb(&pixels, window, 64, 64, [255, 128, 0], 2);
        assert_rgb(&pixels, window, 128, 64, [0, 255, 0], 2);
        assert_rgb(&pixels, window, 64, 128, [0, 0, 255], 2);
        // Half transparent white over the black clear color.
        assert_rgb(&pixels, window, 128, 128, [128, 128, 128], 2);
        super::take_texture_uploads();
        for texel in image.pixels_mut().as_chunks_mut::<4>().0 {
            *texel = [0, 255, 255, 255];
        }
        gpu.update_texture(texture, &image)?;
        assert_eq!(super::take_texture_uploads(), 1);
        gpu.update_texture(texture, &image)?;
        assert_eq!(super::take_texture_uploads(), 0);
        let pixels = render_frame(&mut gpu, window, &plan)?;
        assert_rgb(&pixels, window, 128, 128, [0, 255, 255], 2);
        gpu.destroy_texture(texture)?;
        assert_eq!(
            gpu.update_texture(texture, &image),
            Err(crate::Error::InvalidTexture)
        );
        window.request_frame()?;
        assert_eq!(
            gpu.render_pixels(&plan).map(|_| ()),
            Err(crate::Error::InvalidTexture)
        );
        // A fresh texture may reuse the destroyed slot. The old handle must
        // stay invalid even then, while the new one renders.
        let texture2 = gpu.create_texture(&image)?;
        assert_eq!(
            gpu.update_texture(texture, &image),
            Err(crate::Error::InvalidTexture)
        );
        let mut textured2 = TexturedBatch::default();
        textured2.draw_image(texture2, Rect::new(32., 32., 128., 128.), [255; 4])?;
        let plan2 = Composition {
            layers: [
                Layer::Flat(&empty),
                Layer::TexturedFlat(&textured2),
                Layer::Empty,
            ],
            ..plan
        };
        let pixels = render_frame(&mut gpu, window, &plan2)?;
        assert_rgb(&pixels, window, 128, 128, [0, 255, 255], 2);
        Ok(())
    })
}

fn green_quad<const N: usize>(gpu: &mut Gpu<'_, N>) -> DrawResult<crate::TexturedBatch> {
    use crate::{Image, TexturedBatch, TexturedVertex};
    let image = Image::new(1, 1, &[0, 255, 0, 255])?;
    let texture = gpu.create_texture(&image)?;
    let mut batch = TexturedBatch::default();
    let corner = |x: f32, y: f32, uv: [f32; 2]| TexturedVertex::new([x, y, 0.], [255; 4], uv);
    batch.quad(
        texture,
        [
            corner(-2., -2., [0., 0.]),
            corner(2., -2., [1., 0.]),
            corner(2., 2., [1., 1.]),
            corner(-2., 2., [0., 1.]),
        ],
    )?;
    Ok(batch)
}

#[test]
#[ignore = "requires a Wayland compositor and GPU readback"]
fn textured_layer_projection_switch_with_same_counts() -> DrawResult {
    use crate::Layer;
    Connection::with_window(c"Risco texture projection test", [320, 240], |window| {
        let mut gpu = Gpu::open(window)?;
        let batch = green_quad(&mut gpu)?;
        let mut plan = comp(
            [0, 0, 0, 255],
            crate::Camera::default(),
            [Layer::TexturedFlat(&batch)],
        );
        // Alternate long runs so each swapchain image sees both projections.
        for i in 0..24 {
            let world = (8..16).contains(&i);
            plan.layers[0] = if world {
                Layer::TexturedWorld(&batch)
            } else {
                Layer::TexturedFlat(&batch)
            };
            let pixels = render_frame(&mut gpu, window, &plan)?;
            let expected = if world { [0, 255, 0] } else { [0; 3] };
            let got = center_rgb(&pixels, window);
            assert!(rgb_close(got, expected, 2), "frame {i} center {got:?}");
        }
        plan.layers[0] = Layer::TexturedWorld(&batch);
        plan.camera.distance = 0.;
        assert_eq!(
            gpu.render(
                &plan,
                #[cfg(feature = "vulkan-damage")]
                None,
            ),
            Err(crate::Error::InvalidCamera)
        );
        Ok(())
    })
}

#[cfg(all(feature = "textures", feature = "mesh3d"))]
#[test]
#[ignore = "requires a Wayland compositor and GPU readback"]
fn textured_world_view_uses_its_own_view() -> DrawResult {
    use crate::{Layer, Transform3D};
    Connection::with_window(c"Risco textured view test", [320, 240], |window| {
        let mut gpu = Gpu::open(window)?;
        let batch = green_quad(&mut gpu)?;
        let view = Transform3D::look_at([0., 0., 6.], [0., 0., 0.], [0., 1., 0.])?;
        let mut plan = comp(
            [0, 0, 0, 255],
            crate::Camera::default(),
            [Layer::TexturedWorldView(&batch, &view)],
        );
        // The composition camera stays unconsulted for this layer, so
        // an unusable camera cannot fail the present.
        plan.camera.distance = 0.;
        for i in 0..12 {
            let pixels = render_frame(&mut gpu, window, &plan)?;
            let got = center_rgb(&pixels, window);
            assert!(rgb_close(got, [0, 255, 0], 2), "frame {i} center {got:?}");
        }
        let bad = Transform3D::translation([f32::NAN, 0., 0.]);
        plan.layers[0] = Layer::TexturedWorldView(&batch, &bad);
        assert_eq!(
            gpu.render(
                &plan,
                #[cfg(feature = "vulkan-damage")]
                None,
            ),
            Err(crate::Error::InvalidCamera)
        );
        Ok(())
    })
}

#[test]
#[ignore = "requires a Wayland compositor and GPU readback"]
fn textured_chunks_read_their_own_uv_ranges() -> DrawResult {
    use crate::{Image, Layer, Rect, Texture, TexturedBatch};
    Connection::with_window(c"Risco texture chunks test", [320, 240], |window| {
        let mut gpu = Gpu::open(window)?;
        let a = Image::new(
            4,
            1,
            &[
                255, 0, 0, 255, //
                0, 255, 0, 255, //
                0, 0, 255, 255, //
                255, 255, 255, 255,
            ],
        )?;
        let b = Image::new(
            4,
            1,
            &[
                255, 255, 0, 255, //
                255, 0, 255, 255, //
                0, 255, 255, 255, //
                0, 0, 0, 255,
            ],
        )?;
        let tex_a = gpu.create_texture(&a)?;
        let tex_b = gpu.create_texture(&b)?;
        // A2 swapchain formats quantize the readback by a few steps.
        // Each chunk shows two texels of one image. Reused textures appear
        // in chunk one and three with different UV ranges.
        type ChunkExpect = (Texture, [f32; 2], [[u8; 3]; 2]);
        let sequences: [[ChunkExpect; 3]; 2] = [
            [
                (tex_a, [0., 0.5], [[255, 0, 0], [0, 255, 0]]),
                (tex_b, [0.5, 1.], [[0, 255, 255], [0, 0, 0]]),
                (tex_a, [0.5, 1.], [[0, 0, 255], [255, 255, 255]]),
            ],
            [
                (tex_b, [0., 0.5], [[255, 255, 0], [255, 0, 255]]),
                (tex_a, [0.5, 1.], [[0, 0, 255], [255, 255, 255]]),
                (tex_b, [0., 0.5], [[255, 255, 0], [255, 0, 255]]),
            ],
        ];
        for sequence in sequences.into_iter().cycle().take(16) {
            let mut batch = TexturedBatch::default();
            for (i, (texture, [u0, u1], _)) in sequence.iter().enumerate() {
                let x = 32. + i as f32 * 64.;
                batch.draw_image_region(
                    *texture,
                    Rect::new(x, 32., 64., 32.),
                    [*u0, 0., *u1, 1.],
                    [255; 4],
                )?;
            }
            let plan = comp(
                [0, 0, 0, 255],
                crate::Camera::default(),
                [Layer::TexturedFlat(&batch)],
            );
            let pixels = render_frame(&mut gpu, window, &plan)?;
            for (i, (_, _, texels)) in sequence.iter().enumerate() {
                for (half, want) in texels.iter().enumerate() {
                    let x = 32 + i * 64 + half * 32 + 16;
                    let got = sample_rgb(&pixels, window, x, 48);
                    assert!(
                        rgb_close(got, *want, 8),
                        "chunk {i} half {half} at x={x}: got {got:?}, want {want:?}"
                    );
                }
            }
        }
        Ok(())
    })
}

#[test]
#[ignore = "requires a Wayland compositor and GPU readback"]
fn textured_layer_over_a_transparent_destination() -> DrawResult {
    use crate::{Image, Layer, Rect, TexturedBatch};
    Connection::with_window(c"Transparent texture test", [320, 240], |window| {
        let mut gpu = Gpu::open(window)?;
        // Straight texels. The tint halves the straight alpha again,
        // so the drawn source premultiplies to alpha 64 on the left.
        let image = Image::new(2, 1, &[255, 0, 0, 128, 0, 255, 0, 0])?;
        let texture = gpu.create_texture(&image)?;
        let mut batch = TexturedBatch::default();
        batch.draw_image(texture, Rect::new(0., 0., 320., 240.), [255, 255, 255, 128])?;
        let plan = comp(
            [9, 16, 33, 0],
            crate::Camera::default(),
            [Layer::TexturedFlat(&batch)],
        );
        let pixels = render_frame(&mut gpu, window, &plan)?;
        let alpha_tolerance = if gpu.two_bit_alpha() { 43 } else { 2 };
        let left = sample_rgba(&pixels, window, 80, 120);
        assert!(
            left[0].abs_diff(64) <= 2
                && left[1] <= 2
                && left[2] <= 2
                && left[3].abs_diff(64) <= alpha_tolerance,
            "left premultiplied texel {left:?}"
        );
        // The zero alpha texel leaves the transparent clear alone.
        let right = sample_rgba(&pixels, window, 240, 120);
        assert!(
            right[0] <= 2
                && right[1] <= 2
                && right[2] <= 2
                && right[3].abs_diff(0) <= alpha_tolerance,
            "right transparent texel {right:?}"
        );
        Ok(())
    })
}

/// The same textured composition on the GPU and on the soft CPU
/// target agrees within the readback tolerance: one step per
/// channel on 8-bit formats, two RGB steps on a CPU device in an
/// 8-bit swapchain, and format alpha quantization beyond that.
/// The scene is two bilinear-upscaled quads (one translucent over
/// the other) and one tilted textured world quad over both, so
/// axis-aligned, blended and perspective-correct sampling all
/// compare. Both quads share one continuous UV field across their
/// diagonals, so a fill-rule difference on the shared edge moves
/// a pixel by at most the tolerance instead of flipping texels.
#[cfg(feature = "soft")]
#[test]
#[ignore = "requires a Wayland compositor and GPU readback"]
fn textured_layers_match_soft_offscreen() -> DrawResult {
    use super::{assert_readback_matches, readback_alpha_tolerance, readback_rgb_tolerance};
    use crate::{Camera, Image, Layer, Offscreen, Rect, Texture, TexturedBatch, TexturedVertex};
    fn build(texture: Texture) -> DrawResult<(TexturedBatch, TexturedBatch)> {
        let mut flat = TexturedBatch::default();
        flat.draw_image_region(
            texture,
            Rect::new(16., 16., 128., 96.),
            [0., 0., 1., 1.],
            [255; 4],
        )?;
        flat.draw_image_region(
            texture,
            Rect::new(80., 56., 128., 96.),
            [0.25, 0.25, 0.75, 0.75],
            [255, 255, 255, 128],
        )?;
        let vertex = |position, uv| TexturedVertex::new(position, [255; 4], uv);
        let mut world = TexturedBatch::default();
        world.quad(
            texture,
            [
                vertex([-1.6, -1.4, 1.5], [0., 1.]),
                vertex([1.6, -1.4, 1.5], [1., 1.]),
                vertex([1.6, 1.4, -1.5], [1., 0.]),
                vertex([-1.6, 1.4, -1.5], [0., 0.]),
            ],
        )?;
        Ok((flat, world))
    }
    Connection::with_window(c"Textured soft differential", [320, 240], |window| {
        let mut gpu = Gpu::open(window)?;
        let mut pixels = [0u8; 4 * 4 * 4];
        for y in 0..4u8 {
            for x in 0..4u8 {
                let at = ((y * 4 + x) * 4) as usize;
                pixels[at] = x * 60;
                pixels[at + 1] = y * 60;
                pixels[at + 2] = (x + y) * 30;
                pixels[at + 3] = 255;
            }
        }
        let image = Image::new(4, 4, &pixels)?;
        let gpu_texture = gpu.create_texture(&image)?;
        let (flat, world) = build(gpu_texture)?;
        let scene = comp(
            [9, 16, 33, 255],
            Camera::default(),
            [Layer::TexturedFlat(&flat), Layer::TexturedWorld(&world)],
        );
        let gpu_pixels = render_frame(&mut gpu, window, &scene)?;
        let repeat = render_frame(&mut gpu, window, &scene)?;
        assert_eq!(
            repeat, gpu_pixels,
            "GPU repeat render must be byte-identical"
        );
        let [w, h] = window.size();
        let mut cpu = Offscreen::new(w as u32, h as u32)?;
        let cpu_texture = cpu.create_texture(&image)?;
        let (flat, world) = build(cpu_texture)?;
        let cpu_scene = comp(
            [9, 16, 33, 255],
            Camera::default(),
            [Layer::TexturedFlat(&flat), Layer::TexturedWorld(&world)],
        );
        cpu.draw_composition(&cpu_scene)?;
        let rgb_tolerance = readback_rgb_tolerance(&gpu);
        let alpha_tolerance = readback_alpha_tolerance(&gpu, 43);
        assert_readback_matches(&gpu_pixels, cpu.pixels(), w, rgb_tolerance, alpha_tolerance);
        #[cfg(feature = "std")]
        {
            let mut threaded = Offscreen::with_threads(w as u32, h as u32, 4)?;
            let threaded_texture = threaded.create_texture(&image)?;
            let (flat, world) = build(threaded_texture)?;
            let threaded_scene = comp(
                [9, 16, 33, 255],
                Camera::default(),
                [Layer::TexturedFlat(&flat), Layer::TexturedWorld(&world)],
            );
            threaded.draw_composition(&threaded_scene)?;
            assert_eq!(
                threaded.pixels(),
                cpu.pixels(),
                "soft thread count changed the pixels"
            );
        }
        Ok(())
    })
}

#[test]
#[ignore = "requires a Wayland compositor and GPU readback"]
fn nested_gpus_keep_textures_on_their_own_gpu() -> DrawResult {
    use crate::{Image, Layer, Rect, TexturedBatch};
    // Two live GPUs, interleaved operations. Each GPU owns its device,
    // swapchain and textures, and dropping the inner GPU must not
    // disturb the outer one.
    fn render_center(
        gpu: &mut Gpu,
        window: &Connection,
        batch: &TexturedBatch,
    ) -> DrawResult<[u8; 3]> {
        let plan = comp(
            [0, 0, 0, 255],
            crate::Camera::default(),
            [Layer::TexturedFlat(batch), Layer::Empty, Layer::Empty],
        );
        Ok(center_rgb(&render_frame(gpu, window, &plan)?, window))
    }
    fn close(got: [u8; 3], want: [u8; 3]) -> bool {
        rgb_close(got, want, 8)
    }
    Connection::with_window(c"Outer", [320, 240], |outer_window| {
        let mut outer = Gpu::open(outer_window)?;
        let outer_name = outer.renderer().to_bytes().to_vec();
        assert!(!outer_name.is_empty());
        let mut outer_image = Image::new(1, 1, &[255, 0, 0, 255])?;
        let outer_texture = outer.create_texture(&outer_image)?;
        let mut outer_batch = TexturedBatch::default();
        outer_batch.draw_image(outer_texture, Rect::new(0., 0., 320., 240.), [255; 4])?;
        assert!(close(
            render_center(&mut outer, outer_window, &outer_batch)?,
            [255, 0, 0]
        ));
        // Repeated inner sessions reuse the shared Linux instance and
        // leave the outer device usable after each teardown.
        for _ in 0..3 {
            Connection::with_window(c"Inner churn", [320, 240], |inner_window| {
                let _inner: Gpu<'_, 3> = Gpu::open(inner_window)?;
                #[cfg(target_os = "linux")]
                assert_eq!(_inner.instance_address(), outer.instance_address());
                Ok(())
            })?;
            assert!(close(
                render_center(&mut outer, outer_window, &outer_batch)?,
                [255, 0, 0]
            ));
        }
        Connection::with_window(c"Inner", [320, 240], |inner_window| {
            let mut inner = Gpu::open(inner_window)?;
            assert!(!inner.renderer().to_bytes().is_empty());
            let mut inner_image = Image::new(1, 1, &[0, 255, 0, 255])?;
            let inner_texture = inner.create_texture(&inner_image)?;
            let mut inner_batch = TexturedBatch::default();
            inner_batch.draw_image(inner_texture, Rect::new(0., 0., 320., 240.), [255; 4])?;
            assert!(close(
                render_center(&mut inner, inner_window, &inner_batch)?,
                [0, 255, 0]
            ));
            // Outer update and render while the inner GPU is still alive.
            for texel in outer_image.pixels_mut().as_chunks_mut::<4>().0 {
                *texel = [0, 0, 255, 255];
            }
            outer.update_texture(outer_texture, &outer_image)?;
            assert!(close(
                render_center(&mut outer, outer_window, &outer_batch)?,
                [0, 0, 255]
            ));
            // Inner again after the outer context took over.
            for texel in inner_image.pixels_mut().as_chunks_mut::<4>().0 {
                *texel = [255, 255, 0, 255];
            }
            inner.update_texture(inner_texture, &inner_image)?;
            assert!(close(
                render_center(&mut inner, inner_window, &inner_batch)?,
                [255, 255, 0]
            ));
            // Outer once more, then drop the inner GPU. Its drop must
            // not disturb the outer device or its textures.
            assert!(close(
                render_center(&mut outer, outer_window, &outer_batch)?,
                [0, 0, 255]
            ));
            drop(inner);
            assert_eq!(outer.renderer().to_bytes(), outer_name.as_slice());
            for texel in outer_image.pixels_mut().as_chunks_mut::<4>().0 {
                *texel = [255, 0, 255, 255];
            }
            outer.update_texture(outer_texture, &outer_image)?;
            assert!(close(
                render_center(&mut outer, outer_window, &outer_batch)?,
                [255, 0, 255]
            ));
            Ok(())
        })?;
        outer.destroy_texture(outer_texture)
    })?;
    // After the last shared owner drops, a fresh session creates a new
    // instance and renders normally.
    Connection::with_window(c"Fresh", [320, 240], |window| {
        let mut gpu = Gpu::open(window)?;
        let image = Image::new(1, 1, &[255; 4])?;
        let texture = gpu.create_texture(&image)?;
        let mut batch = TexturedBatch::default();
        batch.draw_image(texture, Rect::new(0., 0., 320., 240.), [255; 4])?;
        assert!(close(render_center(&mut gpu, window, &batch)?, [255; 3]));
        gpu.destroy_texture(texture)
    })
}

#[test]
#[ignore = "requires Wayland and GPU readback"]
fn clipped_image_samples_the_same_texels_after_rotation() -> DrawResult {
    use crate::{Camera, Image, Layer, Point, Rect, TexturedBatch, Transform2D};
    Connection::with_window(c"Image clip", [320, 240], |window| {
        let mut gpu = Gpu::open(window)?;
        let image = Image::new(
            2,
            2,
            &[
                255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
            ],
        )?;
        let texture = gpu.create_texture(&image)?;
        let turn = Transform2D {
            x_axis: Point { x: 0., y: 1. },
            y_axis: Point { x: -1., y: 0. },
            translation: Point { x: 160., y: 32. },
        };
        let mut render = |clip: Rect| -> DrawResult<Vec<u8>> {
            assert!(matches!(window.wait()?, Event::Redraw { .. }));
            let mut batch = TexturedBatch::default();
            batch.canvas().clipped(clip).transformed(turn).draw_image(
                texture,
                Rect::new(0., 0., 128., 128.),
                [255; 4],
            )?;
            window.request_frame()?;
            gpu.render_pixels(&comp(
                [0, 0, 0, 255],
                Camera::default(),
                [Layer::TexturedFlat(&batch)],
            ))
        };
        let full = render(Rect::new(0., 0., 320., 240.))?;
        let cropped = render(Rect::new(64., 64., 64., 64.))?;
        let [w, h] = window.size().map(|n| n as usize);
        assert_eq!(full.len(), w * h * 4);
        assert_eq!(cropped.len(), full.len());
        for (n, pixel) in cropped.as_chunks::<4>().0.iter().enumerate() {
            let (x, y) = (n % w, h - 1 - n / w);
            let expected = if (64..128).contains(&x) && (64..128).contains(&y) {
                &full[n * 4..n * 4 + 3]
            } else {
                &[0; 3]
            };
            assert!(
                pixel
                    .iter()
                    .zip(expected)
                    .all(|(&a, &b)| a.abs_diff(b) <= 1),
                "({x},{y}) {pixel:?} vs {expected:?}"
            );
        }
        assert!(matches!(window.wait()?, Event::Redraw { .. }));
        Ok(())
    })
}

#[test]
#[ignore = "requires a Wayland compositor and GPU readback"]
fn partial_texture_updates_upload_only_the_dirty_rect() -> DrawResult {
    use crate::{Image, ImageRect};
    Connection::with_window(c"Risco partial texture test", [320, 240], |window| {
        let mut gpu = Gpu::open(window)?;
        let mut pixels = Vec::with_capacity(8 * 8 * 4);
        for y in 0..8u8 {
            for x in 0..8u8 {
                pixels.extend_from_slice(&[x * 30, y * 30, 90, 255]);
            }
        }
        let mut image = Image::new(8, 8, &pixels)?;
        let tex_a = gpu.create_texture(&image)?;
        assert_eq!(super::take_texture_upload_stats(), (1, 256));
        assert_eq!(
            gpu.texture_staging_bytes(),
            0,
            "creation must not pin retained staging"
        );
        let base = |x: u8, y: u8| [x * 30, y * 30, 90];

        image.write_rect(ImageRect::new(2, 2, 2, 2), &[255, 0, 0, 255].repeat(4))?;
        gpu.update_texture(tex_a, &image)?;
        assert_eq!(super::take_texture_upload_stats(), (1, 16));
        assert_eq!(gpu.texture_staging_bytes(), 16);
        gpu.update_texture(tex_a, &image)?;
        assert_eq!(super::take_texture_upload_stats(), (0, 0));
        let shown = render_texture(&mut gpu, window, tex_a)?;
        assert!(close_texel(texel(&shown, window, 2, 2), [255, 0, 0]));
        assert!(close_texel(texel(&shown, window, 3, 3), [255, 0, 0]));
        assert!(close_texel(texel(&shown, window, 0, 0), base(0, 0)));
        assert!(close_texel(texel(&shown, window, 7, 7), base(7, 7)));

        image.edit_rect(ImageRect::new(6, 0, 1, 2), |row| {
            for px in row.as_chunks_mut::<4>().0 {
                *px = [0, 255, 0, 255];
            }
        })?;
        gpu.update_texture(tex_a, &image)?;
        assert_eq!(super::take_texture_upload_stats(), (1, 8));
        let shown = render_texture(&mut gpu, window, tex_a)?;
        assert!(close_texel(texel(&shown, window, 6, 0), [0, 255, 0]));
        assert!(close_texel(texel(&shown, window, 6, 1), [0, 255, 0]));
        assert!(close_texel(texel(&shown, window, 6, 2), base(6, 2)));
        assert!(close_texel(texel(&shown, window, 2, 2), [255, 0, 0]));

        // A second texture created now shares the current revision. Both
        // textures then miss the same two edits and each uploads their
        // bounding rect of 6 by 3 texels.
        let tex_b = gpu.create_texture(&image)?;
        assert_eq!(super::take_texture_upload_stats(), (1, 256));
        assert_eq!(
            gpu.texture_staging_bytes(),
            16,
            "creation reuses or bypasses staging without growing it"
        );
        image.write_rect(ImageRect::new(0, 7, 2, 1), &[0, 0, 255, 255].repeat(2))?;
        image.write_rect(ImageRect::new(5, 5, 1, 1), &[255, 255, 0, 255])?;
        gpu.update_texture(tex_a, &image)?;
        assert_eq!(super::take_texture_upload_stats(), (1, 72));
        gpu.update_texture(tex_b, &image)?;
        assert_eq!(super::take_texture_upload_stats(), (1, 72));
        let shown = render_texture(&mut gpu, window, tex_b)?;
        assert!(close_texel(texel(&shown, window, 0, 7), [0, 0, 255]));
        assert!(close_texel(texel(&shown, window, 5, 5), [255, 255, 0]));
        assert!(close_texel(texel(&shown, window, 2, 2), [255, 0, 0]));
        assert!(close_texel(texel(&shown, window, 6, 0), [0, 255, 0]));

        // Three more edits push the oldest retained rects out. Both
        // textures missed dropped history, so each falls back to a full
        // upload instead of reading back stale texels.
        image.write_rect(ImageRect::new(0, 0, 1, 1), &[255; 4])?;
        image.write_rect(ImageRect::new(7, 7, 1, 1), &[255, 0, 255, 255])?;
        image.write_rect(ImageRect::new(3, 3, 1, 1), &[0, 255, 255, 255])?;
        gpu.update_texture(tex_a, &image)?;
        assert_eq!(super::take_texture_upload_stats(), (1, 256));
        gpu.update_texture(tex_b, &image)?;
        assert_eq!(super::take_texture_upload_stats(), (1, 256));
        let shown = render_texture(&mut gpu, window, tex_a)?;
        assert!(close_texel(texel(&shown, window, 0, 0), [255, 255, 255]));
        assert!(close_texel(texel(&shown, window, 7, 7), [255, 0, 255]));
        assert!(close_texel(texel(&shown, window, 3, 3), [0, 255, 255]));
        assert!(close_texel(texel(&shown, window, 2, 2), [255, 0, 0]));

        let requested_before: u64 = super::requested_by_heap().iter().sum();
        image.write_rect(ImageRect::new(1, 5, 2, 1), &[9, 9, 9, 255].repeat(2))?;
        gpu.update_texture(tex_a, &image)?;
        assert_eq!(super::take_texture_upload_stats(), (1, 8));
        assert_eq!(
            super::requested_by_heap().iter().sum::<u64>(),
            requested_before,
            "a partial upload inside retained staging must not allocate"
        );
        let shown = render_texture(&mut gpu, window, tex_a)?;
        assert!(close_texel(texel(&shown, window, 1, 5), [9, 9, 9]));
        assert!(close_texel(texel(&shown, window, 0, 5), base(0, 5)));

        // Whole-image mutation still uploads in full and reaches tex_b,
        // which missed every edit since its last update.
        for px in image.pixels_mut().as_chunks_mut::<4>().0 {
            *px = [10, 20, 30, 255];
        }
        gpu.update_texture(tex_b, &image)?;
        assert_eq!(super::take_texture_upload_stats(), (1, 256));
        let shown = render_texture(&mut gpu, window, tex_b)?;
        assert!(close_texel(texel(&shown, window, 4, 4), [10, 20, 30]));
        Ok(())
    })
}

#[cfg(all(
    any(target_os = "linux", target_os = "windows"),
    feature = "vector-font"
))]
#[test]
#[ignore = "requires a Wayland compositor, a system font and GPU readback"]
fn font_coverage_matches_the_rgba_reference() -> DrawResult {
    use crate::{Batch, Camera, Image, Layer, Point, Rect, TexturedBatch, VectorFont};
    let path = crate::vector_font::system_font().expect("install DejaVu Sans for the glyph check");
    let mut charset: Vec<char> = (32u8..127).map(char::from).collect();
    charset.extend("ÁÉÍÓÚÂÊÔÃÕÇáéíóúâêôãõç€".chars());
    let font = VectorFont::load(&path, 32, &charset, Some('?'))?;
    let coverage = font.coverage();
    let (atlas_w, atlas_h) = (coverage.width(), coverage.height());
    let texels = (atlas_w * atlas_h) as usize;
    assert_eq!(coverage.pixels().len(), texels);
    // The RGBA reference this test compares against. Building it here
    // expands the same coverage the way the old atlas path did.
    let mut rgba = Vec::with_capacity(texels * 4);
    for &value in coverage.pixels() {
        rgba.extend_from_slice(&[255, 255, 255, value]);
    }
    let reference = Image::from_vec(atlas_w, atlas_h, rgba)?;
    Connection::with_window(c"Glyph coverage", [800, 520], |window| {
        let mut gpu = Gpu::open(window)?;
        let [w, h] = window.size();
        assert!(
            w >= 800 && h >= 520,
            "window {w}x{h} too small for the grid"
        );
        // Evidence pass over several sizes. Each font texture uploads
        // one byte per texel and frees its slot again.
        for size in [16u32, 24, 48, 64] {
            let sized = VectorFont::load(&path, size, &charset, Some('?'))?;
            super::take_texture_upload_stats();
            let size_before: u64 = super::requested_by_heap().iter().sum();
            let sized_texture = gpu.create_font_texture(sized.coverage())?;
            let (_, sized_uploaded) = super::take_texture_upload_stats();
            eprintln!(
                "FONT_GPU_SIZE backend=vulkan px={size} dims={}x{} upload={sized_uploaded} requested_delta={}",
                sized.coverage().width(),
                sized.coverage().height(),
                super::requested_by_heap().iter().sum::<u64>() - size_before
            );
            gpu.destroy_texture(sized_texture)?;
        }
        // A coverage slot uploads one byte per texel on the supported
        // single channel path and accepts no regular image update.
        super::take_texture_upload_stats();
        let requested_before: u64 = super::requested_by_heap().iter().sum();
        let font_texture = gpu.create_font_texture(font.coverage())?;
        let (_, uploaded) = super::take_texture_upload_stats();
        assert_eq!(
            uploaded, texels,
            "font upload bytes for {atlas_w}x{atlas_h}"
        );
        eprintln!(
            "FONT_GPU backend=vulkan dims={atlas_w}x{atlas_h} payload={texels} upload={uploaded} requested_delta={}",
            super::requested_by_heap().iter().sum::<u64>() - requested_before
        );
        let plain = Image::new(1, 1, &[255; 4])?;
        assert_eq!(
            gpu.update_texture(font_texture, &plain),
            Err(crate::Error::InvalidImage),
            "regular image update of a font slot"
        );
        let reference_before: u64 = super::requested_by_heap().iter().sum();
        let reference_texture = gpu.create_texture(&reference)?;
        eprintln!(
            "FONT_GPU_REF backend=vulkan dims={atlas_w}x{atlas_h} upload={} requested_delta={}",
            texels * 4,
            super::requested_by_heap().iter().sum::<u64>() - reference_before
        );
        assert_eq!(
            super::take_texture_upload_stats(),
            (1, texels * 4),
            "RGBA reference still uploads four bytes per texel"
        );
        // A regular RGBA texture interleaved between font chunks. A
        // correctly shared sampling path draws it identically in both
        // renders and leaves the surrounding font chunks untouched.
        let striped = Image::new(2, 1, &[255, 0, 0, 255, 0, 255, 0, 255])?;
        let plain_texture = gpu.create_texture(&striped)?;
        super::take_texture_upload_stats();
        // One batch shape for both textures. A grid draws every sampled
        // glyph once, alternating opaque and translucent tints. Below
        // it, tinted translucent text and a clipped run cross the
        // background split, so filtering and clipping take the same
        // path on both textures.
        let build = |texture: crate::Texture| -> DrawResult<TexturedBatch> {
            let mut batch = TexturedBatch::default();
            let cell = 48f32;
            let cols = (w as f32 / cell) as usize;
            let mut slot = 0usize;
            for ch in &charset {
                let mut text = std::iter::once(*ch).collect::<String>();
                if text == " " {
                    text = "?".into();
                }
                if let Some(placement) = font.placements(&text, 0., 0.).next() {
                    let placement = placement?;
                    let (cx, cy) = (
                        (slot % cols) as f32 * cell + 8.,
                        (slot / cols) as f32 * cell + 8.,
                    );
                    let dx = cx - placement.dst.origin.x;
                    let dy = cy - placement.dst.origin.y;
                    let dst = Rect::new(
                        placement.dst.origin.x + dx,
                        placement.dst.origin.y + dy,
                        placement.dst.size.width,
                        placement.dst.size.height,
                    );
                    let tint = if slot.is_multiple_of(2) {
                        [255; 4]
                    } else {
                        [200, 120, 40, 128]
                    };
                    batch.draw_image_region(texture, dst, placement.uv, tint)?;
                }
                slot += 1;
            }
            let grid_bottom = slot.div_ceil(cols) as f32 * cell + 16.;
            batch.draw_image(
                plain_texture,
                Rect::new(600., grid_bottom, 80., 32.),
                [255; 4],
            )?;
            batch
                .canvas()
                .clipped(Rect::new(0., 0., w as f32, h as f32))
                .draw_text(
                    &font,
                    texture,
                    "Árvore, você e limão AV kern",
                    Point {
                        x: 16.,
                        y: grid_bottom,
                    },
                    [120, 220, 180, 160],
                )?;
            batch.draw_image(
                plain_texture,
                Rect::new(600., grid_bottom + 40., 80., 32.),
                [200, 200, 200, 128],
            )?;
            // A run cut through the middle of its glyphs.
            let cut = w as f32 * 0.5;
            batch
                .canvas()
                .clipped(Rect::new(cut, grid_bottom + 40., w as f32, 80.))
                .translated(16., grid_bottom + 40.)
                .draw_text(
                    &font,
                    texture,
                    "coração ÀÉÍÓÚ",
                    Point { x: 0., y: 0. },
                    [240, 200, 90, 128],
                )?;
            Ok(batch)
        };
        let mut background = Batch::default();
        background.rect(0., 0., w as f32 / 2., h as f32, [24, 48, 72, 255])?;
        background.rect(
            w as f32 / 2.,
            0.,
            w as f32 / 2.,
            h as f32,
            [96, 32, 16, 255],
        )?;
        background.retain();
        let render = |gpu: &mut Gpu, texture: crate::Texture| -> DrawResult<Vec<u8>> {
            let batch = build(texture)?;
            render_frame(
                gpu,
                window,
                &comp(
                    [9, 16, 33, 255],
                    Camera::default(),
                    [
                        Layer::Flat(&background),
                        Layer::TexturedFlat(&batch),
                        Layer::Empty,
                    ],
                ),
            )
        };
        let from_rgba = render(&mut gpu, reference_texture)?;
        let from_coverage = render(&mut gpu, font_texture)?;
        assert_eq!(from_coverage.len(), from_rgba.len());
        let mismatch = from_coverage
            .iter()
            .zip(&from_rgba)
            .position(|(a, b)| a != b);
        assert_eq!(
            mismatch, None,
            "first differing RGBA byte in coverage and reference draws"
        );
        // Destroying the font slot frees it for a regular texture. The
        // old handle stays invalid on update and on draw, and the new
        // texture on the reused slot has its own handle.
        gpu.destroy_texture(font_texture)?;
        let reused = gpu.create_texture(&plain)?;
        assert_eq!(
            gpu.update_texture(font_texture, &plain),
            Err(crate::Error::InvalidTexture),
            "stale font handle after reuse"
        );
        gpu.update_texture(reused, &plain)?;
        let stale = build(font_texture)?;
        window.request_frame()?;
        assert_eq!(
            gpu.render_pixels(&comp(
                [0; 4],
                Camera::default(),
                [Layer::TexturedFlat(&stale), Layer::Empty, Layer::Empty]
            ))
            .map(|_| ()),
            Err(crate::Error::InvalidTexture),
            "stale font handle still draws"
        );
        gpu.destroy_texture(reused)?;
        gpu.destroy_texture(plain_texture)?;
        gpu.destroy_texture(reference_texture)
    })
}

#[cfg(all(
    any(target_os = "linux", target_os = "windows"),
    feature = "vector-font"
))]
#[test]
#[ignore = "requires a Wayland compositor and GPU readback"]
fn dynamic_font_texture_updates_only_new_glyphs() -> DrawResult {
    use crate::{Camera, DynamicFont, Image, Layer, TexturedBatch};
    let Some(path) = crate::vector_font::system_font() else {
        return Ok(());
    };
    Connection::with_window(c"Dynamic font", [640, 260], |window| {
        let mut gpu = Gpu::open(window)?;
        let [w, h] = window.size();
        let mut font = DynamicFont::load(&path, 32, Some('?'))?;
        let texture = gpu.create_dynamic_font_texture(&font)?;
        // Readback rows start at the bottom, so flip into the
        // top-origin rows the text was drawn at.
        let ink_rows = |pixels: &[u8], y0: usize, y1: usize| -> bool {
            let stride = w as usize * 4;
            pixels.chunks(4).enumerate().any(|(i, p)| {
                let buffer_y = i * 4 / stride;
                let y = (h as usize - 1).saturating_sub(buffer_y);
                p.len() == 4 && (y0..y1).contains(&y) && (p[0] > 16 || p[1] > 16 || p[2] > 16)
            })
        };
        // First wave: Portuguese text rasterizes into the page and
        // one partial upload carries it to the GPU.
        let mut batch = TexturedBatch::default();
        font.draw(&mut batch, texture, "Olá fi", 10., 10., [255; 4])?;
        super::take_texture_upload_stats();
        gpu.update_dynamic_font_texture(texture, &font)?;
        let (uploads, uploaded) = super::take_texture_upload_stats();
        assert_eq!(uploads, 1);
        assert!(uploaded > 0, "partial upload copied nothing");
        assert!(
            uploaded < 1024 * 1024,
            "first wave uploaded {uploaded} bytes, expected a partial rectangle"
        );
        eprintln!(
            "DYN_FONT_GPU wave=pt uploads={uploads} bytes={uploaded} rect_page={}",
            font.atlas_width() * font.atlas_height()
        );
        let pixels = render_frame(
            &mut gpu,
            window,
            &comp(
                [0, 0, 0, 255],
                Camera::default(),
                [Layer::TexturedFlat(&batch), Layer::Empty, Layer::Empty],
            ),
        )?;
        assert!(ink_rows(&pixels, 0, 90), "first wave text has no ink");
        // Second wave: new Arabic glyphs upload as a new partial
        // rectangle while the Portuguese glyphs stay resident.
        let mut batch = TexturedBatch::default();
        font.draw(
            &mut batch,
            texture,
            "\u{627}\u{644}\u{633}\u{644}\u{627}\u{645}",
            10.,
            110.,
            [255; 4],
        )?;
        super::take_texture_upload_stats();
        gpu.update_dynamic_font_texture(texture, &font)?;
        let (uploads, uploaded) = super::take_texture_upload_stats();
        assert_eq!(uploads, 1);
        assert!(uploaded > 0 && uploaded < 1024 * 1024);
        eprintln!("DYN_FONT_GPU wave=ar uploads={uploads} bytes={uploaded}");
        let pixels = render_frame(
            &mut gpu,
            window,
            &comp(
                [0, 0, 0, 255],
                Camera::default(),
                [Layer::TexturedFlat(&batch), Layer::Empty, Layer::Empty],
            ),
        )?;
        assert!(
            ink_rows(&pixels, 90, h as usize),
            "second wave text has no ink"
        );
        // A font with another page size cannot update this texture,
        // and a regular image texture cannot pose as a font page.
        let small = DynamicFont::with_budget(
            &path,
            32,
            Some('?'),
            crate::FontBudget {
                atlas_width: 128,
                atlas_height: 128,
                max_glyphs: 16,
                max_idle: 0,
            },
        )?;
        assert_eq!(
            gpu.update_dynamic_font_texture(texture, &small),
            Err(crate::Error::InvalidFont)
        );
        // A different font with the same page size still cannot
        // update this texture: its revision journal is unrelated,
        // even when the counters happen to agree.
        let mut other_font = DynamicFont::load(&path, 32, Some('?'))?;
        other_font.measure("Z")?;
        assert_eq!(
            gpu.update_dynamic_font_texture(texture, &other_font),
            Err(crate::Error::InvalidFont)
        );
        let plain = Image::new(1, 1, &[255; 4])?;
        let plain_texture = gpu.create_texture(&plain)?;
        assert_eq!(
            gpu.update_dynamic_font_texture(plain_texture, &font),
            Err(crate::Error::InvalidTexture)
        );
        gpu.destroy_texture(plain_texture)?;
        // An unchanged revision uploads nothing.
        super::take_texture_upload_stats();
        gpu.update_dynamic_font_texture(texture, &font)?;
        assert_eq!(super::take_texture_upload_stats(), (0, 0));
        gpu.destroy_texture(texture)
    })
}

#[cfg(feature = "font-atlas")]
#[test]
#[ignore = "requires a Wayland compositor and GPU readback"]
fn provider_atlas_uploads_single_channel_and_replaces_whole() -> DrawResult {
    use crate::{FontAtlas, Image};
    Connection::with_window(c"Provider atlas", [320, 240], |window| {
        let mut gpu = Gpu::open(window)?;
        // Left half covered, right half empty, at one byte per texel.
        let mut page = vec![0u8; 64];
        for row in 0..8 {
            page[row * 8..row * 8 + 4].fill(255);
        }
        let atlas = FontAtlas {
            width: 8,
            height: 8,
            pixels: &page,
            revision: 1,
        };
        super::take_texture_upload_stats();
        let texture = gpu.create_provider_texture(atlas)?;
        assert_eq!(
            super::take_texture_upload_stats(),
            (1, 64),
            "provider page uploads one byte per texel"
        );
        let pixels = render_texture(&mut gpu, window, texture)?;
        // The quad spans x 32..160; the covered half reads white
        // with coverage in alpha over the black clear, the empty
        // half stays black.
        assert_rgb(&pixels, window, 64, 80, [255, 255, 255], 20);
        assert_rgb(&pixels, window, 128, 80, [0, 0, 0], 20);
        // Replacing the page whole flips the covered half.
        let mut flipped = vec![0u8; 64];
        for row in 0..8 {
            flipped[row * 8 + 4..row * 8 + 8].fill(255);
        }
        super::take_texture_upload_stats();
        gpu.update_provider_texture(
            texture,
            FontAtlas {
                pixels: &flipped,
                revision: 2,
                ..atlas
            },
        )?;
        assert_eq!(super::take_texture_upload_stats(), (1, 64));
        let pixels = render_texture(&mut gpu, window, texture)?;
        assert_rgb(&pixels, window, 64, 80, [0, 0, 0], 20);
        assert_rgb(&pixels, window, 128, 80, [255, 255, 255], 20);
        // Malformed pages and cross-kind updates fail before the
        // device is touched.
        assert_eq!(
            gpu.create_provider_texture(FontAtlas {
                pixels: &page[..63],
                ..atlas
            }),
            Err(crate::Error::InvalidFont)
        );
        assert_eq!(
            gpu.update_provider_texture(
                texture,
                FontAtlas {
                    width: 4,
                    height: 4,
                    pixels: &[255; 16],
                    revision: 3,
                },
            ),
            Err(crate::Error::InvalidFont)
        );
        let plain = Image::new(1, 1, &[255; 4])?;
        assert_eq!(
            gpu.update_texture(texture, &plain),
            Err(crate::Error::InvalidImage)
        );
        let plain_texture = gpu.create_texture(&plain)?;
        assert_eq!(
            gpu.update_provider_texture(plain_texture, atlas),
            Err(crate::Error::InvalidTexture)
        );
        gpu.destroy_texture(plain_texture)?;
        gpu.destroy_texture(texture)
    })
}

#[test]
#[ignore = "requires a Wayland compositor and GPU readback"]
fn texture_churn_keeps_stale_handles_invalid() -> DrawResult {
    use crate::{Image, Texture};
    Connection::with_window(c"Texture churn", [320, 240], |window| {
        let mut gpu = Gpu::open(window)?;
        let image = Image::new(1, 1, &[0, 255, 0, 255])?;
        let mut live: Vec<Texture> = Vec::new();
        for _ in 0..64 {
            live.push(gpu.create_texture(&image)?);
        }
        for (index, texture) in live.iter().enumerate() {
            assert_eq!(texture.slot, index as u32);
            assert_eq!(texture.generation, 0);
        }
        // Destroy in reverse creation order. Recreation scans from
        // slot zero, so renewed handles take the same indices in
        // ascending order, each with generation one higher.
        for texture in live.iter().rev() {
            gpu.destroy_texture(*texture)?;
        }
        // A failed creation must not consume a free slot or install
        // anything. The next valid creation still works.
        let wide = Image::new(1 << 20, 1, &vec![0; (1 << 20) * 4])?;
        assert_eq!(gpu.create_texture(&wide), Err(crate::Error::InvalidImage));
        let mut renewed: Vec<Texture> = Vec::new();
        for _ in 0..64 {
            renewed.push(gpu.create_texture(&image)?);
        }
        for (index, texture) in renewed.iter().enumerate() {
            assert_eq!(texture.slot, index as u32);
            assert_eq!(texture.generation, 1);
        }
        for stale in &live {
            assert_eq!(
                gpu.update_texture(*stale, &image),
                Err(crate::Error::InvalidTexture),
                "stale handle {stale:?} after slot reuse"
            );
        }
        for texture in &renewed {
            gpu.update_texture(*texture, &image)?;
        }
        let shown = render_texture(&mut gpu, window, renewed[renewed.len() - 1])?;
        assert!(close_texel(texel(&shown, window, 0, 0), [0, 255, 0]));
        // Rewind and refill the tail slot to the same length. The new
        // handle keeps the index with the next generation, and handles
        // from both previous generations stay invalid.
        let tail_old = renewed[renewed.len() - 1];
        gpu.destroy_texture(tail_old)?;
        let tail_new = gpu.create_texture(&image)?;
        assert_eq!(tail_new.slot, tail_old.slot);
        assert_eq!(tail_new.generation, tail_old.generation + 1);
        for stale in [tail_old, live[live.len() - 1]] {
            assert_eq!(
                gpu.update_texture(stale, &image),
                Err(crate::Error::InvalidTexture)
            );
        }
        gpu.update_texture(tail_new, &image)
    })
}

#[cfg(feature = "external-image")]
#[test]
#[ignore = "requires a Wayland compositor and GPU readback"]
fn external_lease_uploads_strided_bgra_and_replaces_whole() -> DrawResult {
    use crate::{ExternalFormat, ExternalImage, ImageLease};
    use core::cell::Cell;
    Connection::with_window(c"Risco external texture test", [320, 240], |window| {
        let mut gpu = Gpu::open(window)?;
        // 2x2 BGRA at stride 12 with poisoned padding. Logical
        // texels: red, green / blue, white.
        let bgra: [u8; 20] = [
            0, 0, 255, 255, 0, 255, 0, 255, 0xEE, 0xEE, 0xEE, 0xEE, //
            255, 0, 0, 255, 255, 255, 255, 255,
        ];
        let releases = Cell::new(0);
        let lease = ImageLease::new(
            ExternalImage::new(2, 2, 12, ExternalFormat::Bgra8, &bgra)?,
            || releases.set(releases.get() + 1),
        );
        let texture = gpu.create_external_texture(&lease)?;
        assert_eq!(releases.get(), 0, "the consumer never releases");
        lease.release();
        assert_eq!(releases.get(), 1);
        let shown = render_texture(&mut gpu, window, texture)?;
        assert!(close_texel(texel_in(&shown, window, 2, 0, 0), [255, 0, 0]));
        assert!(close_texel(texel_in(&shown, window, 2, 1, 0), [0, 255, 0]));
        assert!(close_texel(texel_in(&shown, window, 2, 0, 1), [0, 0, 255]));
        assert!(close_texel(
            texel_in(&shown, window, 2, 1, 1),
            [255, 255, 255]
        ));

        // The next frame may switch byte order at the same size.
        let rgba = [0u8, 255, 255, 255].repeat(4);
        let lease =
            ImageLease::without_release(ExternalImage::new(2, 2, 8, ExternalFormat::Rgba8, &rgba)?);
        gpu.update_external_texture(texture, &lease)?;
        let shown = render_texture(&mut gpu, window, texture)?;
        assert!(close_texel(
            texel_in(&shown, window, 2, 0, 0),
            [0, 255, 255]
        ));

        // A size mismatch rejects before upload and the slot
        // keeps the previous frame.
        let wrong = [255u8; 4];
        let lease = ImageLease::without_release(ExternalImage::new(
            1,
            1,
            4,
            ExternalFormat::Rgba8,
            &wrong,
        )?);
        assert_eq!(
            gpu.update_external_texture(texture, &lease),
            Err(crate::Error::InvalidImage)
        );
        let shown = render_texture(&mut gpu, window, texture)?;
        assert!(close_texel(
            texel_in(&shown, window, 2, 0, 0),
            [0, 255, 255]
        ));
        gpu.destroy_texture(texture)
    })
}
