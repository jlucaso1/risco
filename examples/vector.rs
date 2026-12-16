use risco::{Batch, DrawResult, Offscreen, Point, Rect};

fn pt(x: f32, y: f32) -> Point {
    Point { x, y }
}

fn main() -> DrawResult {
    let mut shapes = Batch::default();
    let mut canvas = shapes.canvas();
    canvas.line(pt(8., 10.), pt(40., 10.), 3., [238, 245, 255, 255])?;
    canvas.polyline(
        &[pt(56., 6.), pt(72., 18.), pt(88., 6.)],
        3.,
        [255, 176, 66, 255],
    )?;
    canvas.fill_circle(pt(24., 28.), 9., [87, 248, 206, 255])?;
    canvas.fill_rounded_rect(Rect::new(48., 24., 40., 18.), 6., [178, 132, 255, 255])?;
    canvas.quadratic_bezier(
        pt(8., 54.),
        pt(24., 38.),
        pt(40., 54.),
        3.,
        [255, 214, 64, 255],
    )?;
    canvas.cubic_bezier(
        pt(52., 56.),
        pt(64., 40.),
        pt(76., 58.),
        pt(90., 44.),
        3.,
        [255, 110, 168, 255],
    )?;

    let mut target = Offscreen::new(96, 64)?;
    target.clear([9, 16, 33, 255]);
    target.draw_batch(&shapes);
    for (pixel, want) in [
        ((20, 10), [238, 245, 255]),
        ((24, 28), [87, 248, 206]),
        ((68, 33), [178, 132, 255]),
        ((72, 18), [255, 176, 66]),
        ((24, 46), [255, 214, 64]),
        ((70, 49), [255, 110, 168]),
        ((0, 0), [9, 16, 33]),
    ] {
        let got = target.pixel(pixel.0, pixel.1).expect("in bounds");
        assert_eq!(got[..3], want, "at {pixel:?}");
    }
    assert_eq!(target.pixel(20, 7).unwrap()[..3], [9, 16, 33]);
    assert_eq!(target.pixel(20, 9).unwrap()[..3], [238, 245, 255]);

    let checksum: u64 = target.pixels().iter().map(|&b| u64::from(b)).sum();
    println!(
        "vector {}x{} vertices {} checksum {checksum}",
        target.width(),
        target.height(),
        shapes.vertices().len()
    );
    Ok(())
}
