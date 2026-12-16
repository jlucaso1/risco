use risco::{Batch, Color, DrawResult, Rect, SurfaceMut};

const FB_W: usize = 96;
const FB_H: usize = 64;
const PANEL_X: usize = 10;
const PANEL_Y: usize = 8;
const PANEL_W: u32 = 64;
const PANEL_H: u32 = 40;

fn main() -> DrawResult {
    // Caller-owned framebuffer, premultiplied RGBA8, top row first,
    // already holding a scene the panel blends over.
    let mut framebuffer = vec![0u8; FB_W * FB_H * 4];
    for pixel in framebuffer.as_chunks_mut::<4>().0 {
        *pixel = [30, 40, 90, 255];
    }

    // Draw the panel in place: the borrowed surface starts at the
    // panel corner and strides over the wider framebuffer rows, so
    // no intermediate image and no per-frame copy exist. The
    // translucent red blends against the framebuffer scene itself.
    let stride = FB_W * 4;
    let start = PANEL_Y * stride + PANEL_X * 4;
    {
        let mut panel = SurfaceMut::new(&mut framebuffer[start..], PANEL_W, PANEL_H, stride)?;
        panel.fill_rgb_rect(0, 0, PANEL_W, 6, [58, 66, 84]);
        let mut batch = Batch::default();
        batch
            .canvas()
            .rect(Rect::new(4., 10., 24., 12.), [255, 0, 0, 128])?;
        panel.draw_batch(&batch);
    }

    let at = |x: usize, y: usize| -> Color {
        let i = y * stride + x * 4;
        framebuffer[i..i + 4].try_into().unwrap()
    };
    assert_eq!(at(0, 0), [30, 40, 90, 255], "outside panel untouched");
    assert_eq!(at(PANEL_X - 1, PANEL_Y), [30, 40, 90, 255]);
    assert_eq!(at(PANEL_X, PANEL_Y), [58, 66, 84, 255]);
    // Half red over the scene blue, premultiplied.
    assert_eq!(at(PANEL_X + 6, PANEL_Y + 12), [143, 20, 45, 255]);
    println!(
        "surface panel {}x{} drawn in place, blended pixel {:?}",
        PANEL_W,
        PANEL_H,
        at(PANEL_X + 6, PANEL_Y + 12)
    );
    Ok(())
}
