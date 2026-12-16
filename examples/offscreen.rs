use risco::{Batch, Color, Composition, DrawResult, Layer, Offscreen, Rect};

fn main() -> DrawResult {
    let mut background = Batch::default();
    background.rect(0., 0., 64., 48., [9, 16, 33, 255])?;
    let mut panel = Batch::default();
    panel
        .canvas()
        .rect(Rect::new(8., 12., 48., 24.), [87, 248, 206, 255])?;
    panel
        .canvas()
        .rect(Rect::new(12., 18., 16., 12.), [255, 0, 0, 128])?;

    let mut target = Offscreen::new(64, 48)?;
    target.draw_composition(&Composition {
        clear: [0, 0, 0, 255],
        camera: Default::default(),
        layers: [Layer::Flat(&background), Layer::Flat(&panel)],
    })?;

    // Translucent red over the opaque panel, blended once.
    let blended = target.pixel(16, 20).expect("inside the panel");
    let expect: Color = [171, 124, 103, 191];
    assert_eq!(blended, expect);
    assert_eq!(target.pixel(0, 0), Some([9, 16, 33, 255]));
    assert_eq!(target.pixel(40, 20), Some([87, 248, 206, 255]));

    let checksum: u64 = target.pixels().iter().map(|&b| u64::from(b)).sum();
    println!(
        "offscreen {}x{} checksum {checksum} blended {blended:?}",
        target.width(),
        target.height()
    );
    Ok(())
}
