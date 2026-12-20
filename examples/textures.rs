#![cfg_attr(windows, windows_subsystem = "windows")]

use risco::{
    Batch, Camera, Composition, DrawResult, Event, Image, ImageRect, Layer, Rect, TexturedBatch,
    with_window,
};

fn checker() -> DrawResult<Image> {
    let mut pixels = Vec::with_capacity(8 * 8 * 4);
    for y in 0..8u8 {
        for x in 0..8u8 {
            let lit = (x + y) % 2 == 0;
            pixels.extend_from_slice(if lit {
                &[87, 248, 206, 255]
            } else {
                &[37, 168, 229, 128]
            });
        }
    }
    Image::from_vec(8, 8, pixels)
}

fn main() -> DrawResult {
    let mut image = checker()?;
    with_window::<2, _>(c"Risco | Textures", [420, 320], |window, renderer| {
        let texture = renderer.create_texture(&image)?;
        let mut overlay = Batch::default();
        let mut textured = TexturedBatch::default();
        let mut inverted = false;
        while let Event::Redraw {
            size,
            space_pressed,
        } = window.wait()?
        {
            let [w, h] = size.map(|n| n as f32);
            if space_pressed {
                inverted = !inverted;
                // Only the top-left quadrant changes, so the update uploads
                // that 4 by 4 rectangle instead of the whole 8 by 8 image.
                image.edit_rect(ImageRect::new(0, 0, 4, 4), |row| {
                    for texel in row.as_chunks_mut::<4>().0 {
                        *texel = [255 - texel[0], 255 - texel[1], 255 - texel[2], texel[3]];
                    }
                })?;
                renderer.update_texture(texture, &image)?;
            }
            textured.clear();
            let side = (w.min(h) - 80.).max(16.);
            textured.draw_image(
                texture,
                Rect::new((w - side) / 2., (h - side) / 2., side, side),
                if inverted {
                    [255; 4]
                } else {
                    [220, 238, 255, 255]
                },
            )?;
            overlay.clear();
            overlay.rect(16., h - 24., (w - 32.).max(0.), 8., [87, 248, 206, 255])?;
            renderer.present(&Composition {
                clear: [9, 16, 33, 255],
                camera: Camera::default(),
                layers: [Layer::TexturedFlat(&textured), Layer::Flat(&overlay)],
            })?;
        }
        renderer.destroy_texture(texture)?;
        Ok(())
    })
}
