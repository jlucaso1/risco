//! The native Metal smoke and the Vulkan graphics suite use this same
//! composition. Each renderer owns its own copy of the texture handles.
use super::with_window;
use crate::{
    Batch, Composition, DrawResult, Image, ImageRect, Layer, Mesh, Offscreen, Rect, Texture,
    TexturedBatch, Transform3D, Vertex,
};

fn quad(image: Texture, coverage: Texture) -> DrawResult<TexturedBatch> {
    let mut batch = TexturedBatch::default();
    batch.draw_image(image, Rect::new(8., 8., 32., 32.), [255; 4])?;
    batch.draw_image(coverage, Rect::new(56., 12., 16., 16.), [72, 200, 91, 255])?;
    Ok(batch)
}

pub(super) fn verify() -> DrawResult {
    with_window::<3, _>(c"Pixel comparison", [320, 240], |window, renderer| {
        let [w, h] = window.size().map(|n| n as u32);
        let mut reference = Offscreen::new(w, h)?;
        let mut image = Image::new(
            2,
            2,
            &[
                210, 100, 10, 255, 40, 150, 30, 255, 32, 18, 233, 255, 0, 96, 200, 255,
            ],
        )?;
        let atlas = crate::FontAtlas {
            width: 2,
            height: 2,
            revision: 1,
            pixels: &[255, 0, 64, 128],
        };
        let hardware = renderer.create_texture(&image)?;
        let software = reference.create_texture(&image)?;
        let hw_font = renderer.create_provider_texture(atlas)?;
        let sw_font = reference.create_provider_texture(atlas)?;
        let hw = quad(hardware, hw_font)?;
        let sw = quad(software, sw_font)?;
        let mesh = Mesh::new(
            &[
                [-1.5, -1.5, 0.],
                [1.5, -1.5, 0.],
                [1.5, 1.5, 0.],
                [-1.5, 1.5, 0.],
            ]
            .map(|v| Vertex::new(v, [20, 150, 99, 255])),
            &[0, 1, 2, 0, 2, 3],
        )?;
        let instances = [Transform3D::IDENTITY];
        let mut overlay = Batch::default();
        overlay.rect(21., 18., 60., 54., [91, 9, 213, 128])?;
        for edited in [false, true] {
            if edited {
                image.write_rect(ImageRect::new(1, 0, 1, 1), &[200, 44, 9, 255])?;
                reference.update_texture(software, &image)?;
                renderer.update_texture(hardware, &image)?;
            }
            let mut frame = Composition {
                camera: Default::default(),
                clear: [14, 33, 51, 255],
                layers: [
                    Layer::IndexedWorld(&mesh, &instances, None),
                    Layer::TexturedFlat(&sw),
                    Layer::Flat(&overlay),
                ],
            };
            reference.draw_composition(&frame)?;
            frame.layers[1] = Layer::TexturedFlat(&hw);
            let actual = renderer.gpu.render_pixels(&frame)?;
            let row = w as usize * 4;
            assert_eq!(actual.len(), reference.pixels().len());
            for (y, line) in reference.pixels().chunks_exact(row).enumerate() {
                // Vulkan's test reader exposes bottom-up rows.
                let top = if cfg!(target_os = "macos") {
                    y
                } else {
                    h as usize - 1 - y
                };
                for (x, &expected) in line.iter().enumerate() {
                    let got = actual[top * row + x];
                    assert!(
                        expected.abs_diff(got) <= 2,
                        "pixel ({}, {y}) channel {} expected {expected} got {got}",
                        x / 4,
                        x % 4
                    );
                }
            }
        }
        renderer.destroy_texture(hardware)?;
        renderer.destroy_texture(hw_font)?;
        println!(
            "pixel comparison passed for {}x{} including partial upload",
            w, h
        );
        Ok(())
    })
}
