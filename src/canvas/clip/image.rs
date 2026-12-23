use super::{Bounds, Class, ClipPoint, MAX_PRIMITIVE, classify, clip_triangle_partial};
use crate::{Color, DrawResult, Point, Rect, Texture, TexturedBatch, TexturedVertex, Transform2D};

/// A borrowed image drawing context. Clips use pixel coordinates after the local transform.
pub struct TextureCanvas<'a> {
    pub(crate) batch: &'a mut TexturedBatch,
    transform: Transform2D,
    bounds: Option<Bounds>,
}

impl TexturedBatch {
    /// Borrow this batch for drawing images with local transforms and nested clips.
    pub fn canvas(&mut self) -> TextureCanvas<'_> {
        TextureCanvas::new(self, Transform2D::IDENTITY, Some(Bounds::ALL))
    }
}

impl<'a> TextureCanvas<'a> {
    #[inline]
    fn new(batch: &'a mut TexturedBatch, transform: Transform2D, bounds: Option<Bounds>) -> Self {
        Self {
            batch,
            transform,
            bounds,
        }
    }
}

impl TextureCanvas<'_> {
    /// Intersect the current clip with a rectangle in destination pixels.
    pub fn clipped(&mut self, clip: Rect) -> TextureCanvas<'_> {
        let bounds = self
            .bounds
            .and_then(|b| b.intersect(Bounds::from_rect(clip)));
        TextureCanvas::new(self.batch, self.transform, bounds)
    }

    /// Apply a local transform before the parent transform.
    pub fn transformed(&mut self, local: Transform2D) -> TextureCanvas<'_> {
        TextureCanvas::new(self.batch, self.transform.compose(local), self.bounds)
    }

    /// True when no clip rectangle limits drawing.
    #[cfg(any(feature = "vector-font", feature = "font-provider"))]
    pub(crate) fn clip_is_unbounded(&self) -> bool {
        self.bounds == Some(Bounds::ALL)
    }

    /// Conservative visibility test for one glyph rectangle, using
    /// the same transformed-corner classification as drawing.
    /// Rectangles that cannot be checked count as visible. A count
    /// built on this only sizes a reserve. Drawing still clips
    /// exactly and may need more room for clipped partials.
    #[cfg(any(feature = "vector-font", feature = "font-provider"))]
    pub(crate) fn glyph_visible(&self, dst: Rect) -> bool {
        let Some(bounds) = self.bounds else {
            return false;
        };
        let Ok(corners) = dst.checked_corners() else {
            return true;
        };
        let points = corners.map(|p| self.transform.apply(p));
        if !points.iter().all(|p| p.x.is_finite() && p.y.is_finite()) {
            return true;
        }
        classify(&points, bounds) != Class::Outside
    }

    /// Offset subsequent images in local coordinates.
    pub fn translated(&mut self, x: f32, y: f32) -> TextureCanvas<'_> {
        self.transformed(Transform2D::translation(Point { x, y }))
    }

    /// Draw a whole texture into a local rectangle.
    pub fn draw_image(&mut self, texture: Texture, dst: Rect, tint: Color) -> DrawResult {
        self.draw_image_region(texture, dst, [0., 0., 1., 1.], tint)
    }

    /// Draw the region between two UV corners, preserving the mapping through clipping.
    pub fn draw_image_region(
        &mut self,
        texture: Texture,
        dst: Rect,
        uv: [f32; 4],
        tint: Color,
    ) -> DrawResult {
        let points = dst.checked_corners()?.map(|p| self.transform.apply(p));
        super::super::check_points(&points)?;
        let corners = TexturedVertex::image_quad(points, uv, tint)?;
        let Some(bounds) = self.bounds else {
            return Ok(());
        };
        match classify(&points, bounds) {
            Class::Outside => Ok(()),
            Class::Inside => self.batch.quad(texture, corners),
            Class::Partial => {
                let [a, b, c, d] = corners;
                let mut triangles = [[TexturedVertex::default(); 3]; MAX_PRIMITIVE];
                let n = clip_triangle_partial([a, b, c], bounds, &mut triangles);
                let n = n + clip_triangle_partial([a, c, d], bounds, &mut triangles[n..]);
                if n == 0 {
                    return Ok(());
                }
                self.batch.append(texture, triangles[..n].as_flattened())
            }
        }
    }
}

impl ClipPoint for TexturedVertex {
    fn point(self) -> Point {
        Point {
            x: self.position[0],
            y: self.position[1],
        }
    }

    fn crossing(self, other: Self, t: f64, point: Point) -> Self {
        let uv = core::array::from_fn(|i| {
            let (a, b) = (f64::from(self.uv[i]), f64::from(other.uv[i]));
            (a + (b - a) * t) as f32
        });
        Self::new([point.x, point.y, 0.], self.color, uv)
    }
}

#[test]
fn rotated_image_keeps_uvs_through_nested_clips() -> DrawResult {
    let mut batch = TexturedBatch::default();
    let texture = Texture::new(1, 0, 0);
    let rotation = Transform2D {
        x_axis: Point { x: 0., y: 1. },
        y_axis: Point { x: -1., y: 0. },
        translation: Point { x: 8., y: 0. },
    };
    batch
        .canvas()
        .clipped(Rect::new(1., 1., 6., 6.))
        .transformed(rotation)
        .clipped(Rect::new(3., 0., 5., 5.))
        .draw_image_region(texture, Rect::new(0., 0., 8., 8.), [1., 0., 0., 1.], [9; 4])?;
    let mut area = 0.;
    for tri in batch.vertices().as_chunks::<3>().0 {
        for v in tri {
            let [x, y, _] = v.position;
            assert!((3. ..=7.).contains(&x) && (1. ..=5.).contains(&y));
            assert_eq!(v.uv, [1. - y / 8., 1. - x / 8.]);
            assert_eq!(v.color, [9; 4]);
        }
        let [a, b, c] = tri.map(|v| v.point());
        area += ((b.x - a.x) * (c.y - a.y) - (c.x - a.x) * (b.y - a.y)).abs() / 2.;
    }
    assert_eq!(area, 16.);
    let len = batch.vertices().len();
    let mut canvas = batch.canvas();
    canvas.clipped(Rect::new(8., 8., 4., 4.)).draw_image(
        texture,
        Rect::new(0., 0., 8., 8.),
        [255; 4],
    )?;
    assert_eq!(batch.vertices().len(), len);
    Ok(())
}
