#[cfg(all(feature = "paint", not(feature = "std"), not(test)))]
use crate::float::Float as _;
use crate::{Color, Point};
#[cfg(feature = "paint")]
use crate::{DrawResult, Error, Rect};

/// A fill or stroke source resolved at compile time.
///
/// The `*_paint` drawing calls sample the paint at each vertex they
/// emit and store the resulting straight RGBA bytes in the batch, so
/// every renderer interpolates them exactly like vertex colors and no
/// paint code runs per pixel. A paint whose color is an affine
/// function of position over the whole shape (a solid color, or a
/// linear gradient within a single stop segment) is therefore exact
/// at any tessellation, apart from byte rounding at the sampled
/// vertices. A paint that is only piecewise affine or nonlinear (a
/// linear gradient crossing an intermediate stop or a clamped end, a
/// radial gradient, a texture, a consumer shader) is approximated by
/// the tessellation of the shape: antialiased shapes already emit
/// many vertices, and `Canvas::rect_paint_grid` subdivides a
/// rectangle when a paint needs denser samples. Subdivision only
/// approximates a hard stop inside a cell; reproducing one exactly
/// takes geometry split at the stop.
///
/// Sampling happens in the coordinate space of the drawing call:
/// batch coordinates on [`Canvas`](crate::Canvas), local coordinates
/// on a transformed or clipped view, so a paint moves with its shape
/// under a view transform. Feather vertices of antialiased shapes
/// keep the sampled RGB and scale the sampled alpha, matching the
/// solid-color feather. A sample point can repeat within one call
/// (shared corners, stroke caps, grid neighbours), so `sample`
/// should be a pure function of the point.
///
/// Implement this trait on a consumer type for a custom shader, or
/// pass a closure `Fn(Point) -> Color`, which implements it directly.
/// The drawing calls are generic over the paint type, so the sample
/// call is monomorphized and inlined like any other generic code;
/// nothing is dispatched dynamically unless the caller explicitly
/// passes a `&dyn Paint`, and even then only per emitted vertex.
pub trait Paint {
    /// Straight RGBA color of the paint at `point`.
    fn sample(&self, point: Point) -> Color;
}

/// A uniform paint. `rect_paint(rect, &Solid(color))` emits the same
/// vertices as `rect(rect, color)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Solid(pub Color);

impl Paint for Solid {
    #[inline]
    fn sample(&self, _point: Point) -> Color {
        self.0
    }
}

impl Paint for Color {
    #[inline]
    fn sample(&self, _point: Point) -> Color {
        *self
    }
}

impl<F: Fn(Point) -> Color> Paint for F {
    #[inline]
    fn sample(&self, point: Point) -> Color {
        self(point)
    }
}

/// How a [`TexturePaint`] reads between texels.
#[cfg(feature = "paint")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PaintFilter {
    /// The texel whose cell contains the sample point.
    #[default]
    Nearest,
    /// Linear interpolation between texel centres, clamped at the
    /// edges. Straight channels interpolate, matching vertex colors.
    Bilinear,
}

/// A borrowed straight-RGBA image used as a paint, mapped onto a
/// rectangle in drawing coordinates.
///
/// The rectangle maps to the full image: its origin corner samples
/// the top-left texel and the far corner the bottom-right one, with
/// clamped edges outside. This is a CPU paint sampled at emitted
/// vertices, not a GPU texture: for per-pixel texture detail use a
/// `TexturedBatch`, or subdivide with
/// `Canvas::rect_paint_grid` so the
/// vertex samples follow the image. The pixels are borrowed, so
/// building the paint copies nothing.
#[cfg(feature = "paint")]
#[derive(Debug, Clone, Copy)]
pub struct TexturePaint<'a> {
    pixels: &'a [u8],
    width: u32,
    height: u32,
    region: Rect,
    filter: PaintFilter,
}

#[cfg(feature = "paint")]
impl<'a> TexturePaint<'a> {
    /// Borrow `pixels` as a `width` by `height` straight-RGBA image,
    /// top row first, mapped onto `region`. The byte count must be
    /// exactly four per pixel and both dimensions nonzero, or the
    /// call returns [`Error::InvalidSize`]. The region must pass the
    /// rectangle rules of the drawing calls and have positive width
    /// and height, or the call returns [`Error::InvalidGeometry`].
    /// Sampling starts as [`PaintFilter::Nearest`].
    pub fn new(pixels: &'a [u8], width: u32, height: u32, region: Rect) -> DrawResult<Self> {
        let expected = crate::checked_rgba_bytes(width, height);
        if width == 0 || height == 0 || expected != Some(pixels.len()) {
            return Err(Error::InvalidSize);
        }
        crate::canvas::check_rect(region)?;
        if region.size.width == 0. || region.size.height == 0. {
            return Err(Error::InvalidGeometry);
        }
        Ok(Self {
            pixels,
            width,
            height,
            region,
            filter: PaintFilter::Nearest,
        })
    }

    /// Borrow an [`Image`](crate::Image) as the paint source, mapped
    /// onto `region`. The region rules match [`TexturePaint::new`].
    #[cfg(feature = "image")]
    pub fn from_image(image: &'a crate::Image, region: Rect) -> DrawResult<Self> {
        Self::new(image.pixels(), image.width(), image.height(), region)
    }

    /// Read between texels with `filter` instead of the default
    /// nearest texel.
    pub fn with_filter(mut self, filter: PaintFilter) -> Self {
        self.filter = filter;
        self
    }

    fn texel(&self, x: u32, y: u32) -> Color {
        let index = (y as usize * self.width as usize + x as usize) * 4;
        [
            self.pixels[index],
            self.pixels[index + 1],
            self.pixels[index + 2],
            self.pixels[index + 3],
        ]
    }
}

#[cfg(feature = "paint")]
impl Paint for TexturePaint<'_> {
    fn sample(&self, point: Point) -> Color {
        let u = ((f64::from(point.x) - f64::from(self.region.origin.x))
            / f64::from(self.region.size.width))
        .clamp(0., 1.);
        let v = ((f64::from(point.y) - f64::from(self.region.origin.y))
            / f64::from(self.region.size.height))
        .clamp(0., 1.);
        // A non-finite point has no texel; the drawing calls reject
        // such geometry before sampling, so this only pins the trait
        // contract for direct callers.
        if !u.is_finite() || !v.is_finite() {
            return [0; 4];
        }
        match self.filter {
            PaintFilter::Nearest => {
                let x = ((u * f64::from(self.width)) as u32).min(self.width - 1);
                let y = ((v * f64::from(self.height)) as u32).min(self.height - 1);
                self.texel(x, y)
            }
            PaintFilter::Bilinear => {
                let axis = |t: f64, extent: u32| {
                    let scaled = (t * f64::from(extent) - 0.5).clamp(0., f64::from(extent - 1));
                    let low = scaled as u32;
                    (low, (low + 1).min(extent - 1), scaled - f64::from(low))
                };
                let (x0, x1, fx) = axis(u, self.width);
                let (y0, y1, fy) = axis(v, self.height);
                let top = mix(self.texel(x0, y0), self.texel(x1, y0), fx);
                let bottom = mix(self.texel(x0, y1), self.texel(x1, y1), fx);
                mix(top, bottom, fy)
            }
        }
    }
}

/// One color stop of a gradient. `offset` is the position along the
/// gradient axis, conventionally in `0.0..=1.0`; stops outside that
/// range are allowed and simply extend the ramp.
#[cfg(feature = "gradient")]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GradientStop {
    /// Position along the gradient axis.
    pub offset: f32,
    /// Straight RGBA color at `offset`.
    pub color: Color,
}

#[cfg(feature = "gradient")]
impl GradientStop {
    /// Store the offset and color as given. The gradient
    /// constructors check the stop list.
    pub const fn new(offset: f32, color: Color) -> Self {
        Self { offset, color }
    }
}

#[cfg(feature = "gradient")]
fn check_stops(stops: &[GradientStop]) -> DrawResult {
    let sorted = stops
        .windows(2)
        .all(|pair| pair[0].offset <= pair[1].offset);
    if stops.is_empty() || !sorted || stops.iter().any(|stop| !stop.offset.is_finite()) {
        Err(Error::InvalidGeometry)
    } else {
        Ok(())
    }
}

#[cfg(feature = "gradient")]
fn stops_color(stops: &[GradientStop], t: f64) -> Color {
    // A NaN position has no stop, matching the texture
    // paint's transparent answer for a non-finite point; the
    // drawing calls reject such geometry before sampling. An
    // infinite position still clamps to the end stop below.
    if t.is_nan() {
        return [0; 4];
    }
    // Constructors guarantee a nonempty sorted list, so the ends
    // exist and every interior segment has positive length or shares
    // an offset, where the later stop wins past the shared point.
    let first = stops[0];
    let last = stops[stops.len() - 1];
    if t <= f64::from(first.offset) {
        return first.color;
    }
    if t >= f64::from(last.offset) {
        return last.color;
    }
    for pair in stops.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if t < f64::from(b.offset) {
            let span = f64::from(b.offset) - f64::from(a.offset);
            return mix(a.color, b.color, (t - f64::from(a.offset)) / span);
        }
    }
    last.color
}

/// A linear gradient paint between two points, behind the
/// `gradient` feature.
///
/// The color at a point projects the point onto the `start` to `end`
/// axis: `start` sits at offset 0 and `end` at offset 1, and points
/// past either end clamp to the end stops. The ramp is only
/// piecewise affine in position, so vertex sampling reproduces it
/// exactly (apart from byte rounding at the sampled vertices) only
/// on a shape that stays within one segment between consecutive
/// stops, or within one clamped end region. A shape crossing an
/// intermediate stop or a clamp boundary interpolates across the
/// kink instead: a rectangle spanning a red-blue-red ramp through
/// `rect_paint` samples red at every corner and renders solid red.
/// Subdivide such shapes, with `Canvas::rect_paint_grid` for a
/// rectangle, ideally with grid lines on the stop positions; a hard
/// stop from a repeated offset is exact only when the geometry
/// itself is split at the stop. Stops are borrowed, so building the
/// paint copies nothing.
#[cfg(feature = "gradient")]
#[derive(Debug, Clone, Copy)]
pub struct LinearGradient<'a> {
    start: Point,
    end: Point,
    stops: &'a [GradientStop],
}

#[cfg(feature = "gradient")]
impl<'a> LinearGradient<'a> {
    /// Build a gradient from `start` to `end` over `stops`. The
    /// points must be finite and distinct, and the stops nonempty,
    /// finite and sorted by nondecreasing offset, or the call
    /// returns [`Error::InvalidGeometry`].
    pub fn new(start: Point, end: Point, stops: &'a [GradientStop]) -> DrawResult<Self> {
        check_stops(stops)?;
        let finite = [start.x, start.y, end.x, end.y]
            .iter()
            .all(|value| value.is_finite());
        if !finite || start == end {
            return Err(Error::InvalidGeometry);
        }
        Ok(Self { start, end, stops })
    }
}

#[cfg(feature = "gradient")]
impl Paint for LinearGradient<'_> {
    fn sample(&self, point: Point) -> Color {
        let axis = (
            f64::from(self.end.x) - f64::from(self.start.x),
            f64::from(self.end.y) - f64::from(self.start.y),
        );
        let rel = (
            f64::from(point.x) - f64::from(self.start.x),
            f64::from(point.y) - f64::from(self.start.y),
        );
        let t = (rel.0 * axis.0 + rel.1 * axis.1) / (axis.0 * axis.0 + axis.1 * axis.1);
        stops_color(self.stops, t)
    }
}

/// A radial gradient paint around a centre, behind the `gradient`
/// feature.
///
/// The centre sits at offset 0 and points at `radius` or beyond sit
/// at offset 1. The ramp is nonlinear in position, so vertex
/// sampling approximates it by the tessellation of the shape: a
/// filled circle already fans through its centre, while a rectangle
/// wants `Canvas::rect_paint_grid`
/// for a smooth falloff. Stops are borrowed, so building the paint
/// copies nothing.
#[cfg(feature = "gradient")]
#[derive(Debug, Clone, Copy)]
pub struct RadialGradient<'a> {
    centre: Point,
    radius: f32,
    stops: &'a [GradientStop],
}

#[cfg(feature = "gradient")]
impl<'a> RadialGradient<'a> {
    /// Build a gradient around `centre` reaching offset 1 at
    /// `radius`. The centre must be finite, the radius positive and
    /// finite, and the stops nonempty, finite and sorted by
    /// nondecreasing offset, or the call returns
    /// [`Error::InvalidGeometry`].
    pub fn new(centre: Point, radius: f32, stops: &'a [GradientStop]) -> DrawResult<Self> {
        check_stops(stops)?;
        if !centre.x.is_finite() || !centre.y.is_finite() || !radius.is_finite() || radius <= 0. {
            return Err(Error::InvalidGeometry);
        }
        Ok(Self {
            centre,
            radius,
            stops,
        })
    }
}

#[cfg(feature = "gradient")]
impl Paint for RadialGradient<'_> {
    fn sample(&self, point: Point) -> Color {
        let dx = f64::from(point.x) - f64::from(self.centre.x);
        let dy = f64::from(point.y) - f64::from(self.centre.y);
        stops_color(
            self.stops,
            (dx * dx + dy * dy).sqrt() / f64::from(self.radius),
        )
    }
}

/// Straight-channel interpolation, rounded to the nearest byte. The
/// factor is clamped so callers can pass an unclamped position.
#[cfg(feature = "paint")]
fn mix(a: Color, b: Color, t: f64) -> Color {
    let t = t.clamp(0., 1.);
    core::array::from_fn(|channel| {
        let value = f64::from(a[channel]) + (f64::from(b[channel]) - f64::from(a[channel])) * t;
        value.round().clamp(0., 255.) as u8
    })
}

#[cfg(all(test, feature = "paint"))]
mod tests {
    use super::*;
    use crate::{Batch, Offscreen};

    fn pt(x: f32, y: f32) -> Point {
        Point { x, y }
    }

    /// A consumer shader defined outside the library: a checkerboard
    /// with a diagonal tint. It proves the trait is implementable by
    /// callers and monomorphizes into the drawing calls.
    struct Checker {
        cell: f32,
        dark: Color,
        light: Color,
    }

    impl Paint for Checker {
        fn sample(&self, point: Point) -> Color {
            let cx = (point.x / self.cell).floor() as i64;
            let cy = (point.y / self.cell).floor() as i64;
            if (cx + cy).rem_euclid(2) == 0 {
                self.dark
            } else {
                self.light
            }
        }
    }

    #[test]
    fn solid_color_and_closure_paints_agree() {
        let color = [10, 20, 30, 40];
        for point in [pt(0., 0.), pt(-5., 99.)] {
            assert_eq!(Solid(color).sample(point), color);
            assert_eq!(color.sample(point), color);
            assert_eq!((|_: Point| color).sample(point), color);
        }
        // The same paint through a drawing call emits solid vertices.
        let mut solid = Batch::default();
        solid
            .canvas()
            .rect(Rect::new(1., 2., 3., 4.), color)
            .unwrap();
        let mut painted = Batch::default();
        painted
            .canvas()
            .rect_paint(Rect::new(1., 2., 3., 4.), &Solid(color))
            .unwrap();
        assert_eq!(solid.vertices(), painted.vertices());
    }

    #[test]
    fn consumer_shader_paints_a_grid_and_a_shape() {
        let checker = Checker {
            cell: 8.,
            dark: [0, 0, 0, 255],
            light: [255, 255, 255, 255],
        };
        let mut batch = Batch::default();
        batch
            .canvas()
            .rect_paint_grid(Rect::new(0., 0., 16., 16.), &checker, 4, 4)
            .unwrap();
        assert_eq!(batch.vertices().len(), 4 * 4 * 6);
        let mut target = Offscreen::new(16, 16).unwrap();
        target.clear([255, 0, 0, 255]);
        target.draw_batch(&batch);
        // Grid cells inside one checker cell are uniform; cells
        // straddling a checker boundary interpolate, so only the
        // uniform cells are pinned.
        assert_eq!(target.pixel(2, 2), Some([0, 0, 0, 255]));
        assert_eq!(target.pixel(10, 2), Some([255, 255, 255, 255]));
        assert_eq!(target.pixel(10, 10), Some([0, 0, 0, 255]));
        assert_eq!(target.pixel(2, 10), Some([255, 255, 255, 255]));
    }

    #[cfg(feature = "vector")]
    #[test]
    fn consumer_shader_strokes_and_fills() {
        let shader = |point: Point| {
            if point.x < 10. {
                [255, 0, 0, 255]
            } else {
                [0, 0, 255, 255]
            }
        };
        let mut batch = Batch::default();
        let mut canvas = batch.canvas();
        canvas
            .line_paint(pt(2., 8.), pt(18., 8.), 3., &shader)
            .unwrap();
        canvas.fill_circle_paint(pt(10., 24.), 6., &shader).unwrap();
        let mut target = Offscreen::new(20, 32).unwrap();
        target.clear([0, 0, 0, 255]);
        target.draw_batch(&batch);
        // The stroke samples at its end cross sections and caps, so
        // the hard shader edge interpolates along the line: each end
        // is dominated by its own side.
        let left = target.pixel(3, 8).unwrap();
        let right = target.pixel(17, 8).unwrap();
        assert!(left[0] > 200 && left[2] < 55, "got {left:?}");
        assert!(right[2] > 200 && right[0] < 55, "got {right:?}");
        // The circle centre samples the boundary x == 10, so it takes
        // the blue side and each half interpolates toward it; the
        // halves stay dominated by their own side.
        let left = target.pixel(6, 24).unwrap();
        let right = target.pixel(14, 24).unwrap();
        assert!(left[0] > left[2] + 50, "got {left:?}");
        assert!(right[2] > 200 && right[0] < 55, "got {right:?}");
    }

    #[test]
    fn texture_paint_samples_nearest_bilinear_and_clamps() {
        // 2x1: black, white.
        let pixels = [0, 0, 0, 255, 255, 255, 255, 255];
        let region = Rect::new(10., 20., 100., 50.);
        let nearest = TexturePaint::new(&pixels, 2, 1, region).unwrap();
        assert_eq!(nearest.sample(pt(10., 20.)), [0, 0, 0, 255]);
        assert_eq!(nearest.sample(pt(59., 69.)), [0, 0, 0, 255]);
        assert_eq!(nearest.sample(pt(60., 20.)), [255, 255, 255, 255]);
        assert_eq!(nearest.sample(pt(110., 70.)), [255, 255, 255, 255]);
        // Outside the region clamps to the edge texels.
        assert_eq!(nearest.sample(pt(-100., 0.)), [0, 0, 0, 255]);
        assert_eq!(nearest.sample(pt(1e6, 1e6)), [255, 255, 255, 255]);
        let bilinear = nearest.with_filter(PaintFilter::Bilinear);
        assert_eq!(bilinear.sample(pt(10., 20.)), [0, 0, 0, 255]);
        assert_eq!(bilinear.sample(pt(110., 20.)), [255, 255, 255, 255]);
        // The midpoint between texel centres mixes evenly.
        assert_eq!(bilinear.sample(pt(60., 20.)), [128, 128, 128, 255]);
    }

    #[test]
    fn texture_paint_rejects_bad_images_and_regions() {
        let pixels = [0u8; 16];
        let region = Rect::new(0., 0., 4., 4.);
        assert_eq!(
            TexturePaint::new(&pixels, 0, 1, region).unwrap_err(),
            Error::InvalidSize
        );
        assert_eq!(
            TexturePaint::new(&pixels, 3, 1, region).unwrap_err(),
            Error::InvalidSize
        );
        assert_eq!(
            TexturePaint::new(&pixels, 2, 2, Rect::new(0., 0., 0., 4.)).unwrap_err(),
            Error::InvalidGeometry
        );
        assert_eq!(
            TexturePaint::new(&pixels, 2, 2, Rect::new(f32::NAN, 0., 4., 4.)).unwrap_err(),
            Error::InvalidGeometry
        );
    }

    #[cfg(feature = "gradient")]
    #[test]
    fn linear_gradient_projects_clamps_and_mixes_stops() {
        let stops = [
            GradientStop::new(0., [0, 0, 0, 255]),
            GradientStop::new(0.5, [255, 0, 0, 255]),
            GradientStop::new(1., [255, 255, 255, 128]),
        ];
        let gradient = LinearGradient::new(pt(0., 0.), pt(10., 0.), &stops).unwrap();
        assert_eq!(gradient.sample(pt(0., 99.)), [0, 0, 0, 255]);
        assert_eq!(gradient.sample(pt(2.5, 0.)), [128, 0, 0, 255]);
        assert_eq!(gradient.sample(pt(5., 0.)), [255, 0, 0, 255]);
        assert_eq!(gradient.sample(pt(7.5, 0.)), [255, 128, 128, 192]);
        assert_eq!(gradient.sample(pt(10., 0.)), [255, 255, 255, 128]);
        // Past either end, and off-axis, the projection clamps.
        assert_eq!(gradient.sample(pt(-50., 0.)), [0, 0, 0, 255]);
        assert_eq!(gradient.sample(pt(50., 0.)), [255, 255, 255, 128]);
        // A diagonal axis projects onto itself.
        let diagonal = LinearGradient::new(pt(0., 0.), pt(10., 10.), &stops).unwrap();
        assert_eq!(diagonal.sample(pt(5., 5.)), [255, 0, 0, 255]);
        assert_eq!(diagonal.sample(pt(10., 0.)), [255, 0, 0, 255]);
        // A repeated offset is a hard stop: the later color wins past it.
        let hard = [
            GradientStop::new(0., [0, 0, 0, 255]),
            GradientStop::new(0.5, [255, 0, 0, 255]),
            GradientStop::new(0.5, [0, 0, 255, 255]),
            GradientStop::new(1., [0, 0, 255, 255]),
        ];
        let gradient = LinearGradient::new(pt(0., 0.), pt(10., 0.), &hard).unwrap();
        assert_eq!(gradient.sample(pt(4.9, 0.)), [250, 0, 0, 255]);
        assert_eq!(gradient.sample(pt(5.1, 0.)), [0, 0, 255, 255]);
    }

    #[cfg(feature = "gradient")]
    #[test]
    fn radial_gradient_falls_off_from_the_centre() {
        let stops = [
            GradientStop::new(0., [255, 255, 255, 255]),
            GradientStop::new(1., [0, 0, 0, 255]),
        ];
        let gradient = RadialGradient::new(pt(10., 10.), 10., &stops).unwrap();
        assert_eq!(gradient.sample(pt(10., 10.)), [255, 255, 255, 255]);
        assert_eq!(gradient.sample(pt(15., 10.)), [128, 128, 128, 255]);
        assert_eq!(gradient.sample(pt(13., 14.)), [128, 128, 128, 255]);
        assert_eq!(gradient.sample(pt(20., 10.)), [0, 0, 0, 255]);
        assert_eq!(gradient.sample(pt(90., 10.)), [0, 0, 0, 255]);
    }

    #[cfg(feature = "gradient")]
    #[test]
    fn gradients_reject_bad_stops_and_axes() {
        let stops = [GradientStop::new(0., [0; 4])];
        let unsorted = [
            GradientStop::new(1., [0; 4]),
            GradientStop::new(0., [255; 4]),
        ];
        let nan_stop = [GradientStop::new(f32::NAN, [0; 4])];
        for bad in [&[][..], &unsorted[..], &nan_stop[..]] {
            assert_eq!(
                LinearGradient::new(pt(0., 0.), pt(1., 0.), bad).unwrap_err(),
                Error::InvalidGeometry
            );
            assert_eq!(
                RadialGradient::new(pt(0., 0.), 1., bad).unwrap_err(),
                Error::InvalidGeometry
            );
        }
        assert_eq!(
            LinearGradient::new(pt(1., 1.), pt(1., 1.), &stops).unwrap_err(),
            Error::InvalidGeometry
        );
        assert_eq!(
            LinearGradient::new(pt(f32::NAN, 0.), pt(1., 0.), &stops).unwrap_err(),
            Error::InvalidGeometry
        );
        for radius in [0., -1., f32::NAN, f32::INFINITY] {
            assert_eq!(
                RadialGradient::new(pt(0., 0.), radius, &stops).unwrap_err(),
                Error::InvalidGeometry
            );
        }
        // One stop is a solid paint through the gradient path.
        let one = LinearGradient::new(pt(0., 0.), pt(1., 0.), &stops).unwrap();
        assert_eq!(one.sample(pt(99., 99.)), [0; 4]);
        // A NaN point samples transparent, like the texture
        // paint, instead of whichever stop the comparisons
        // happen to fall through to.
        let ramp = [
            GradientStop::new(0., [255, 0, 0, 255]),
            GradientStop::new(1., [0, 0, 255, 255]),
        ];
        let gradient = LinearGradient::new(pt(0., 0.), pt(1., 0.), &ramp).unwrap();
        assert_eq!(gradient.sample(pt(f32::NAN, 0.)), [0; 4]);
        let radial = RadialGradient::new(pt(0., 0.), 1., &ramp).unwrap();
        assert_eq!(radial.sample(pt(f32::NAN, f32::NAN)), [0; 4]);
    }

    #[test]
    fn transformed_and_clipped_views_sample_local_coordinates() {
        // The paint sees local points, so translating the view moves
        // the pattern with the shape instead of pinning it to pixels.
        let paint = |point: Point| {
            if point.x < 8. {
                [255, 0, 0, 255]
            } else {
                [0, 0, 255, 255]
            }
        };
        let mut batch = Batch::default();
        batch
            .canvas()
            .translated(100., 0.)
            .rect_paint(Rect::new(0., 0., 16., 4.), &paint)
            .unwrap();
        assert_eq!(batch.vertices()[0].position[0], 100.);
        assert_eq!(batch.vertices()[0].color, [255, 0, 0, 255]);
        assert_eq!(batch.vertices()[1].color, [0, 0, 255, 255]);

        // Clipping cuts the painted quad and interpolates the
        // sampled colors at the cut, like vertex colors.
        let mut clipped = Batch::default();
        clipped
            .canvas()
            .clipped(Rect::new(0., 0., 8., 4.))
            .rect_paint(Rect::new(0., 0., 16., 4.), &paint)
            .unwrap();
        assert!(!clipped.vertices().is_empty());
        assert!(
            clipped
                .vertices()
                .iter()
                .all(|v| v.position[0] <= 8. && v.color[2] <= 128)
        );
    }

    #[test]
    fn paint_calls_reject_bad_input_without_appending() {
        let paint = Solid([255; 4]);
        let mut batch = Batch::default();
        batch
            .canvas()
            .rect(Rect::new(0., 0., 2., 2.), [9; 4])
            .unwrap();
        let before = batch.vertices().to_vec();
        let bad = Error::InvalidGeometry;
        assert_eq!(
            batch
                .canvas()
                .rect_paint(Rect::new(f32::NAN, 0., 1., 1.), &paint),
            Err(bad)
        );
        assert_eq!(
            batch
                .canvas()
                .rect_paint_grid(Rect::new(0., 0., 1., 1.), &paint, 0, 1),
            Err(bad)
        );
        assert_eq!(
            batch
                .canvas()
                .rect_paint_grid(Rect::new(0., 0., 1., 1.), &paint, 1, 0),
            Err(bad)
        );
        assert_eq!(
            batch.canvas().rect_paint_grid(
                Rect::new(0., 0., 1., 1.),
                &paint,
                usize::MAX,
                usize::MAX
            ),
            Err(Error::CapacityOverflow)
        );
        assert_eq!(
            batch
                .canvas()
                .triangle_paint([pt(0., 0.), pt(f32::INFINITY, 0.), pt(0., 1.)], &paint),
            Err(bad)
        );
        assert_eq!(
            batch
                .canvas()
                .translated(f32::INFINITY, 0.)
                .rect_paint(Rect::new(0., 0., 1., 1.), &paint),
            Err(bad)
        );
        assert_eq!(
            batch
                .canvas()
                .clipped(Rect::new(0., 0., 8., 8.))
                .rect_paint_grid(Rect::new(0., 0., 1., 1.), &paint, 0, 4),
            Err(bad)
        );
        assert_eq!(batch.vertices(), before.as_slice());
    }

    #[test]
    fn over_capacity_paint_grids_fail_before_point_validation() {
        let paint = Solid([255; 4]);
        let rect = Rect::new(0., 0., 1., 1.);
        let mut batch = Batch::default();
        batch.canvas().rect(rect, [9; 4]).unwrap();
        let before = batch.vertices().to_vec();
        // The triangle arithmetic fits, but the vertex count passes
        // the `u32` ceiling: the transformed grid must fail on
        // capacity instead of walking every grid point first.
        for result in [
            batch
                .canvas()
                .translated(0., 0.)
                .rect_paint_grid(rect, &paint, usize::MAX / 4, 1),
            batch
                .canvas()
                .rect_paint_grid(rect, &paint, usize::MAX / 4, 1),
        ] {
            assert_eq!(result, Err(Error::CapacityOverflow));
        }
        // A small vertex limit preflights the same way: capacity
        // wins over the non-finite transform the point walk would
        // have rejected, and nothing is sampled or appended.
        batch.set_vertex_limit(Some(12)).unwrap();
        assert_eq!(
            batch
                .canvas()
                .translated(f32::INFINITY, 0.)
                .rect_paint_grid(rect, &paint, 2, 1),
            Err(Error::CapacityOverflow)
        );
        // Within the limit the transform is still validated.
        assert_eq!(
            batch
                .canvas()
                .translated(f32::INFINITY, 0.)
                .rect_paint_grid(rect, &paint, 1, 1),
            Err(Error::InvalidGeometry)
        );
        assert_eq!(batch.vertices(), before.as_slice());
    }

    #[cfg(feature = "vector")]
    #[test]
    fn solid_paint_emits_the_solid_vector_vertices() {
        let color = [200, 40, 90, 128];
        let draw = |painted: bool| {
            let mut batch = Batch::default();
            let mut canvas = batch.canvas();
            if painted {
                let paint = Solid(color);
                canvas
                    .line_paint(pt(2., 8.), pt(18., 8.), 3., &paint)
                    .unwrap();
                canvas
                    .polyline_paint(&[pt(2., 20.), pt(10., 14.), pt(18., 20.)], 2., &paint)
                    .unwrap();
                canvas.fill_circle_paint(pt(10., 30.), 5., &paint).unwrap();
                // Tiny shapes fade the whole fan; the paint path must
                // scale ring alpha exactly like the solid path.
                canvas.fill_circle_paint(pt(4., 30.), 0.25, &paint).unwrap();
                canvas
                    .fill_rounded_rect_paint(Rect::new(14., 28., 0.4, 6.), 0.2, &paint)
                    .unwrap();
                canvas
                    .fill_rounded_rect_paint(Rect::new(2., 38., 16., 8.), 3., &paint)
                    .unwrap();
                canvas
                    .quadratic_bezier_paint(pt(2., 52.), pt(10., 44.), pt(18., 52.), 2., &paint)
                    .unwrap();
                canvas
                    .cubic_bezier_paint(
                        pt(2., 60.),
                        pt(6., 54.),
                        pt(14., 66.),
                        pt(18., 60.),
                        2.,
                        &paint,
                    )
                    .unwrap();
            } else {
                canvas.line(pt(2., 8.), pt(18., 8.), 3., color).unwrap();
                canvas
                    .polyline(&[pt(2., 20.), pt(10., 14.), pt(18., 20.)], 2., color)
                    .unwrap();
                canvas.fill_circle(pt(10., 30.), 5., color).unwrap();
                canvas.fill_circle(pt(4., 30.), 0.25, color).unwrap();
                canvas
                    .fill_rounded_rect(Rect::new(14., 28., 0.4, 6.), 0.2, color)
                    .unwrap();
                canvas
                    .fill_rounded_rect(Rect::new(2., 38., 16., 8.), 3., color)
                    .unwrap();
                canvas
                    .quadratic_bezier(pt(2., 52.), pt(10., 44.), pt(18., 52.), 2., color)
                    .unwrap();
                canvas
                    .cubic_bezier(
                        pt(2., 60.),
                        pt(6., 54.),
                        pt(14., 66.),
                        pt(18., 60.),
                        2.,
                        color,
                    )
                    .unwrap();
            }
            batch
        };
        assert_eq!(draw(false).vertices(), draw(true).vertices());
    }

    #[cfg(feature = "gradient")]
    #[test]
    fn linear_gradient_single_segment_rect_renders_exactly() {
        let stops = [
            GradientStop::new(0., [0, 0, 0, 255]),
            GradientStop::new(1., [255, 255, 255, 255]),
        ];
        let gradient = LinearGradient::new(pt(0., 0.), pt(16., 0.), &stops).unwrap();
        let mut batch = Batch::default();
        batch
            .canvas()
            .rect_paint(Rect::new(0., 0., 16., 4.), &gradient)
            .unwrap();
        // Two triangles carry the whole ramp: within one stop
        // segment the ramp is affine, so no subdivision is needed
        // or emitted.
        assert_eq!(batch.vertices().len(), 6);
        let mut target = Offscreen::new(16, 4).unwrap();
        target.clear([255, 0, 0, 255]);
        target.draw_batch(&batch);
        let left = target.pixel(0, 2).unwrap()[0];
        let middle = target.pixel(8, 2).unwrap()[0];
        let right = target.pixel(15, 2).unwrap()[0];
        assert!(left < 16 && (120..=136).contains(&middle) && right > 240);
    }

    #[cfg(feature = "gradient")]
    #[test]
    fn intermediate_gradient_stops_need_subdivision() {
        // The documented piecewise behaviour: corner sampling alone
        // loses the blue midpoint, a grid line on the stop keeps it.
        let red = [255, 0, 0, 255];
        let blue = [0, 0, 255, 255];
        let stops = [
            GradientStop::new(0., red),
            GradientStop::new(0.5, blue),
            GradientStop::new(1., red),
        ];
        let gradient = LinearGradient::new(pt(0., 0.), pt(16., 0.), &stops).unwrap();
        let rect = Rect::new(0., 0., 16., 4.);
        let mut batch = Batch::default();
        batch.canvas().rect_paint(rect, &gradient).unwrap();
        assert!(batch.vertices().iter().all(|v| v.color == red));
        let mut target = Offscreen::new(16, 4).unwrap();
        target.clear([0, 255, 0, 255]);
        target.draw_batch(&batch);
        assert_eq!(target.pixel(8, 2), Some(red));

        let mut batch = Batch::default();
        batch
            .canvas()
            .rect_paint_grid(rect, &gradient, 2, 1)
            .unwrap();
        assert!(batch.vertices().iter().any(|v| v.color == blue));
        let mut target = Offscreen::new(16, 4).unwrap();
        target.clear([0, 255, 0, 255]);
        target.draw_batch(&batch);
        let middle = target.pixel(8, 2).unwrap();
        assert!(middle[2] > 200 && middle[0] < 55, "got {middle:?}");
    }
}
