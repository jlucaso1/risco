#[cfg(all(not(feature = "std"), not(test)))]
use crate::float::Float as _;
use crate::paint::{Paint, Solid};
use crate::{Batch, Canvas, Color, DrawResult, Error, Point, Rect, Vertex};
use core::f64::consts::{PI, TAU};

const EDGE_TOLERANCE: f64 = 0.125;
const HALF_FEATHER: f64 = 0.5;
const FEATHER: f64 = 1.0;
const MAX_CIRCLE_SEGMENTS: usize = 512;
const MAX_CORNER_SEGMENTS: usize = 64;
const MAX_CAP_SEGMENTS: usize = 64;
const MAX_BEZIER_SEGMENTS: usize = 512;
const MITER_LIMIT: f64 = 4.0;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Pt {
    x: f64,
    y: f64,
}

impl Pt {
    fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    fn add(self, other: Self) -> Self {
        Self::new(self.x + other.x, self.y + other.y)
    }

    fn sub(self, other: Self) -> Self {
        Self::new(self.x - other.x, self.y - other.y)
    }

    fn scale(self, factor: f64) -> Self {
        Self::new(self.x * factor, self.y * factor)
    }

    fn len(self) -> f64 {
        self.x.hypot(self.y)
    }

    fn unit(self) -> Option<Self> {
        let len = self.len();
        if len > 0. && len.is_finite() {
            Some(self.scale(1. / len))
        } else {
            None
        }
    }

    fn perp(self) -> Self {
        Self::new(-self.y, self.x)
    }
}

fn from_point(p: Point) -> DrawResult<Pt> {
    if p.x.is_finite() && p.y.is_finite() {
        Ok(Pt::new(f64::from(p.x), f64::from(p.y)))
    } else {
        Err(Error::InvalidGeometry)
    }
}

fn stroke_margin(width: f64) -> f64 {
    (width / 2. + HALF_FEATHER) * MITER_LIMIT
}

fn check_width(width: f32) -> DrawResult<f64> {
    if width.is_finite() && width > 0. {
        Ok(f64::from(width))
    } else {
        Err(Error::InvalidGeometry)
    }
}

fn check_representable(p: Pt, margin: f64) -> DrawResult {
    // Compare the remaining gap. Near f32::MAX, limit-minus-margin would
    // round a pixel-scale margin away in f64.
    let limit = f64::from(f32::MAX);
    let inside = p.x.is_finite()
        && p.y.is_finite()
        && limit - p.x.abs() >= margin
        && limit - p.y.abs() >= margin;
    if inside {
        Ok(())
    } else {
        Err(Error::InvalidGeometry)
    }
}

#[inline]
fn vertex(p: Pt, color: Color, scale: f64) -> DrawResult<Vertex> {
    if !p.x.is_finite()
        || !p.y.is_finite()
        || p.x.abs() > f64::from(f32::MAX)
        || p.y.abs() > f64::from(f32::MAX)
    {
        return Err(Error::InvalidGeometry);
    }
    let (x, y) = (p.x as f32, p.y as f32);
    let alpha = (f64::from(color[3]) * scale.clamp(0., 1.)).round() as u8;
    Ok(Vertex::new(
        [x, y, 0.],
        [color[0], color[1], color[2], alpha],
    ))
}

#[inline]
fn paint_vertex<P: Paint + ?Sized>(p: Pt, paint: &P, scale: f64) -> DrawResult<Vertex> {
    vertex(
        p,
        paint.sample(Point {
            x: p.x as f32,
            y: p.y as f32,
        }),
        scale,
    )
}

fn append_shape(
    batch: &mut Batch,
    triangles: usize,
    emit: impl FnOnce(&mut Batch) -> DrawResult,
) -> DrawResult {
    batch.reserve_triangles(triangles)?;
    batch.try_append(emit)
}

fn clamp_count(raw: f64, minimum: usize, maximum: usize) -> usize {
    if raw <= minimum as f64 {
        minimum
    } else if raw >= maximum as f64 {
        maximum
    } else {
        raw as usize
    }
}

fn arc_segments(radius: f64, sweep: f64, minimum: usize, maximum: usize) -> usize {
    if radius <= 0. {
        return minimum;
    }
    let ratio = (1. - EDGE_TOLERANCE / radius).clamp(-1., 1.);
    let step = 2. * ratio.acos();
    if step <= 0. {
        return maximum;
    }
    clamp_count((sweep / step).ceil(), minimum, maximum)
}

fn checked_triangles(count: usize, each: usize) -> DrawResult<usize> {
    count.checked_mul(each).ok_or(Error::CapacityOverflow)
}

fn stroke_plan(segments: usize, width: f64, dot_only: bool) -> DrawResult<(usize, usize, usize)> {
    let caps = arc_segments(width / 2. + HALF_FEATHER, PI, 4, MAX_CAP_SEGMENTS);
    if dot_only {
        let dot = arc_segments(width / 2., TAU, 8, MAX_CIRCLE_SEGMENTS);
        return Ok((checked_triangles(dot, 3)?, caps, dot));
    }
    let strip = checked_triangles(segments, 6)?;
    let cap_triangles = checked_triangles(caps, 6)?;
    let triangles = strip
        .checked_add(cap_triangles)
        .ok_or(Error::CapacityOverflow)?;
    Ok((triangles, caps, 0))
}

fn quadratic_segments(start: Pt, control: Pt, end: Pt) -> usize {
    let second = start.sub(control.scale(2.)).add(end);
    bezier_segments_from_bound(2. * second.len())
}

fn cubic_segments(p0: Pt, p1: Pt, p2: Pt, p3: Pt) -> usize {
    let a = p2.sub(p1.scale(2.)).add(p0);
    let b = p3.sub(p2.scale(2.)).add(p1);
    let bound = 6. * a.len().max(b.len());
    bezier_segments_from_bound(bound)
}

fn bezier_segments_from_bound(bound: f64) -> usize {
    if bound <= 0. {
        return 1;
    }
    let raw = (bound / (8. * EDGE_TOLERANCE)).sqrt().ceil();
    clamp_count(raw, 1, MAX_BEZIER_SEGMENTS)
}

fn quadratic_at(start: Pt, control: Pt, end: Pt, t: f64) -> Pt {
    let u = 1. - t;
    start
        .scale(u * u)
        .add(control.scale(2. * u * t))
        .add(end.scale(t * t))
}

fn cubic_at(p0: Pt, p1: Pt, p2: Pt, p3: Pt, t: f64) -> Pt {
    let u = 1. - t;
    p0.scale(u * u * u)
        .add(p1.scale(3. * u * u * t))
        .add(p2.scale(3. * u * t * t))
        .add(p3.scale(t * t * t))
}

#[derive(Clone, Copy, PartialEq)]
struct RingPoint {
    core: Pt,
    outer: Pt,
}

/// Fan from a centre to a boundary, plus the feather ring outside it.
struct FanRing<'a, P: Paint + ?Sized> {
    batch: &'a mut Batch,
    paint: &'a P,
    centre: Vertex,
    // Alpha scale of the core ring: below one only for shapes too
    // small to cover a pixel, where the whole fan fades together.
    core_scale: f64,
    first: Option<RingPoint>,
    prev: Option<RingPoint>,
    // Converted vertices for `prev`, filled on the first segment that
    // uses the point so each boundary point converts once, not once
    // per adjacent segment.
    prev_v: Option<(Vertex, Vertex)>,
}

impl<'a, P: Paint + ?Sized> FanRing<'a, P> {
    fn new(batch: &'a mut Batch, paint: &'a P, centre: Vertex, core_scale: f64) -> Self {
        Self {
            batch,
            paint,
            centre,
            core_scale,
            first: None,
            prev: None,
            prev_v: None,
        }
    }

    fn convert(&self, point: RingPoint) -> DrawResult<(Vertex, Vertex)> {
        Ok((
            paint_vertex(point.core, self.paint, self.core_scale)?,
            paint_vertex(point.outer, self.paint, 0.)?,
        ))
    }

    fn segment(&mut self, a: (Vertex, Vertex), b: (Vertex, Vertex)) -> DrawResult {
        let (inner_a, outer_a) = a;
        let (inner_b, outer_b) = b;
        self.batch.triangles(&[
            [self.centre, inner_a, inner_b],
            [inner_a, inner_b, outer_b],
            [inner_a, outer_b, outer_a],
        ])
    }

    fn feed(&mut self, core: Pt, outer: Pt) -> DrawResult {
        let point = RingPoint { core, outer };
        if self.prev == Some(point) {
            return Ok(());
        }
        if let Some(prev) = self.prev {
            let prev_v = match self.prev_v {
                Some(vertices) => vertices,
                None => {
                    let vertices = self.convert(prev)?;
                    self.prev_v = Some(vertices);
                    vertices
                }
            };
            let point_v = self.convert(point)?;
            self.segment(prev_v, point_v)?;
            self.prev_v = Some(point_v);
        }
        if self.first.is_none() {
            self.first = Some(point);
        }
        self.prev = Some(point);
        Ok(())
    }

    fn finish(&mut self) -> DrawResult {
        if let (Some(first), Some(prev)) = (self.first, self.prev)
            && first != prev
        {
            let prev_v = match self.prev_v {
                Some(vertices) => vertices,
                None => self.convert(prev)?,
            };
            let first_v = self.convert(first)?;
            return self.segment(prev_v, first_v);
        }
        Ok(())
    }
}

fn emit_filled_circle<P: Paint + ?Sized>(
    batch: &mut Batch,
    centre: Pt,
    radius: f64,
    paint: &P,
    segments: usize,
) -> DrawResult {
    if radius == 0. {
        return Ok(());
    }
    let core_radius = (radius - HALF_FEATHER).max(0.);
    let outer_radius = radius + HALF_FEATHER;
    let core_scale = if radius >= HALF_FEATHER {
        1.
    } else {
        (PI * radius * radius).clamp(0., 1.)
    };
    let mut ring = FanRing::new(
        batch,
        paint,
        paint_vertex(centre, paint, core_scale)?,
        core_scale,
    );
    // Rotate the direction by one step per segment instead of calling
    // sin_cos per segment. Over at most 512 steps the accumulated
    // rounding stays far below the 0.125 px edge tolerance.
    let step = TAU / segments as f64;
    let (step_sin, step_cos) = step.sin_cos();
    let mut direction = Pt::new(1., 0.);
    for _ in 0..segments {
        ring.feed(
            centre.add(direction.scale(core_radius)),
            centre.add(direction.scale(outer_radius)),
        )?;
        direction = Pt::new(
            direction.x * step_cos - direction.y * step_sin,
            direction.x * step_sin + direction.y * step_cos,
        );
    }
    ring.finish()
}

fn emit_filled_rounded_rect<P: Paint + ?Sized>(
    batch: &mut Batch,
    rect: Rect,
    radius: f32,
    paint: &P,
    segments: usize,
) -> DrawResult {
    let (x, y) = (f64::from(rect.origin.x), f64::from(rect.origin.y));
    let (w, h) = (f64::from(rect.size.width), f64::from(rect.size.height));
    let inset_x = HALF_FEATHER.min(w / 2.);
    let inset_y = HALF_FEATHER.min(h / 2.);
    let (ix, iy) = (x + inset_x, y + inset_y);
    let (iw, ih) = ((w - 2. * inset_x).max(0.), (h - 2. * inset_y).max(0.));
    let nominal_radius = f64::from(radius).min(w / 2.).min(h / 2.);
    let core_radius = (nominal_radius - HALF_FEATHER)
        .max(0.)
        .min(iw / 2.)
        .min(ih / 2.);
    let core_scale = if iw > 0. && ih > 0. {
        1.
    } else {
        w.min(h).clamp(0., 1.)
    };
    let centre = Pt::new(x + w / 2., y + h / 2.);

    let mut ring = FanRing::new(
        batch,
        paint,
        paint_vertex(centre, paint, core_scale)?,
        core_scale,
    );

    let feed = |ring: &mut FanRing<'_, P>, core: Pt, normal: Pt| -> DrawResult {
        ring.feed(core, core.add(normal.scale(FEATHER)))
    };

    let (x0, y0, x1, y1) = (ix, iy, ix + iw, iy + ih);
    // Top edge, then each corner arc and following edge in turn.
    feed(&mut ring, Pt::new(x0 + core_radius, y0), Pt::new(0., -1.))?;
    feed(&mut ring, Pt::new(x1 - core_radius, y0), Pt::new(0., -1.))?;
    let corners = [
        (Pt::new(x1 - core_radius, y0 + core_radius), -PI / 2.),
        (Pt::new(x1 - core_radius, y1 - core_radius), 0.),
        (Pt::new(x0 + core_radius, y1 - core_radius), PI / 2.),
        (Pt::new(x0 + core_radius, y0 + core_radius), PI),
    ];
    let edge_ends = [
        Some((Pt::new(x1, y1 - core_radius), Pt::new(1., 0.))),
        Some((Pt::new(x0 + core_radius, y1), Pt::new(0., 1.))),
        Some((Pt::new(x0, y0 + core_radius), Pt::new(-1., 0.))),
        None,
    ];
    for (index, (corner_centre, start_angle)) in corners.iter().enumerate() {
        let last_step = if index == 3 {
            segments.saturating_sub(1)
        } else {
            segments
        };
        for step in 1..=last_step {
            let angle = start_angle + (PI / 2.) * step as f64 / segments as f64;
            let (sin, cos) = angle.sin_cos();
            let normal = Pt::new(cos, sin);
            feed(
                &mut ring,
                corner_centre.add(normal.scale(core_radius)),
                normal,
            )?;
        }
        if let Some((point, normal)) = edge_ends[index] {
            feed(&mut ring, point, normal)?;
        }
    }
    ring.finish()
}

#[derive(Clone, Copy)]
struct Cross {
    left_core: Pt,
    right_core: Pt,
    left_outer: Pt,
    right_outer: Pt,
}

struct Stroke<'a, P: Paint + ?Sized> {
    batch: &'a mut Batch,
    paint: &'a P,
    half: f64,
    core_dist: f64,
    outer_dist: f64,
    core_scale: f64,
    caps: usize,
    dot_segments: usize,
    pending: Option<Pt>,
    pending_in: Option<Pt>,
    prev_cross: Option<Cross>,
    // Colour and scales are fixed for one stroke, so this cache matches
    // prev_cross until the next joint replaces both.
    prev_cross_v: Option<[Vertex; 4]>,
}

impl<'a, P: Paint + ?Sized> Stroke<'a, P> {
    fn new(
        batch: &'a mut Batch,
        width: f64,
        paint: &'a P,
        caps: usize,
        dot_segments: usize,
    ) -> Self {
        let half = width / 2.;
        Self {
            batch,
            paint,
            half,
            core_dist: (half - HALF_FEATHER).max(0.),
            outer_dist: half + HALF_FEATHER,
            core_scale: if width >= 1. { 1. } else { width },
            caps,
            dot_segments,
            pending: None,
            pending_in: None,
            prev_cross: None,
            prev_cross_v: None,
        }
    }

    fn cross_at(&self, point: Pt, miter: Pt, factor: f64) -> Cross {
        Cross {
            left_core: point.add(miter.scale(self.core_dist * factor)),
            right_core: point.sub(miter.scale(self.core_dist * factor)),
            left_outer: point.add(miter.scale(self.outer_dist * factor)),
            right_outer: point.sub(miter.scale(self.outer_dist * factor)),
        }
    }

    fn joint(&self, point: Pt, dir_in: Option<Pt>, dir_out: Option<Pt>) -> Cross {
        let (miter, factor) = match (dir_in, dir_out) {
            (Some(d_in), Some(d_out)) => {
                let sum = d_in.perp().add(d_out.perp());
                match sum.unit() {
                    Some(miter) => {
                        let dot = (d_in.x * d_out.x + d_in.y * d_out.y).clamp(-1., 1.);
                        let cos_half = ((1. + dot) / 2.).sqrt();
                        let factor = if cos_half > 0. {
                            MITER_LIMIT.min(1. / cos_half)
                        } else {
                            MITER_LIMIT
                        };
                        (miter, factor)
                    }
                    // Exact reversal has no bisector. Skip the flare.
                    None => (d_in.perp(), 1.),
                }
            }
            (Some(d), None) | (None, Some(d)) => (d.perp(), 1.),
            (None, None) => (Pt::new(0., 1.), 1.),
        };
        self.cross_at(point, miter, factor)
    }

    fn cross_vertices(&self, cross: &Cross) -> DrawResult<[Vertex; 4]> {
        Ok([
            paint_vertex(cross.left_outer, self.paint, 0.)?,
            paint_vertex(cross.left_core, self.paint, self.core_scale)?,
            paint_vertex(cross.right_core, self.paint, self.core_scale)?,
            paint_vertex(cross.right_outer, self.paint, 0.)?,
        ])
    }

    fn emit_strip(&mut self, prev: Cross, prev_v: Option<[Vertex; 4]>, next: Cross) -> DrawResult {
        let prev_v = match prev_v {
            Some(vertices) => vertices,
            None => self.cross_vertices(&prev)?,
        };
        let next_v = self.cross_vertices(&next)?;
        self.prev_cross_v = Some(next_v);
        for index in 0..3 {
            self.batch.quad([
                prev_v[index],
                next_v[index],
                next_v[index + 1],
                prev_v[index + 1],
            ])?;
        }
        Ok(())
    }

    fn emit_cap(&mut self, centre: Pt, dir: Pt, start: bool) -> DrawResult {
        let left = dir.perp();
        let direction = |angle: f64| {
            let (sin, cos) = angle.sin_cos();
            if start {
                left.scale(cos).sub(dir.scale(sin))
            } else {
                left.scale(-cos).add(dir.scale(sin))
            }
        };
        let mut dir0 = direction(PI * 0 as f64 / self.caps as f64);
        for step in 0..self.caps {
            let a1 = PI * (step + 1) as f64 / self.caps as f64;
            let dir1 = direction(a1);
            let (core0, core1) = (
                centre.add(dir0.scale(self.core_dist)),
                centre.add(dir1.scale(self.core_dist)),
            );
            let (outer0, outer1) = (
                centre.add(dir0.scale(self.outer_dist)),
                centre.add(dir1.scale(self.outer_dist)),
            );
            self.batch.triangle([
                paint_vertex(centre, self.paint, self.core_scale)?,
                paint_vertex(core0, self.paint, self.core_scale)?,
                paint_vertex(core1, self.paint, self.core_scale)?,
            ])?;
            self.batch.quad([
                paint_vertex(core0, self.paint, self.core_scale)?,
                paint_vertex(core1, self.paint, self.core_scale)?,
                paint_vertex(outer1, self.paint, 0.)?,
                paint_vertex(outer0, self.paint, 0.)?,
            ])?;
            dir0 = dir1;
        }
        Ok(())
    }

    fn feed(&mut self, point: Pt) -> DrawResult {
        let Some(pending) = self.pending else {
            self.pending = Some(point);
            return Ok(());
        };
        if point == pending {
            return Ok(());
        }
        let Some(dir_out) = point.sub(pending).unit() else {
            return Ok(());
        };
        // No incoming direction yet means pending is the only point fed.
        if self.pending_in.is_none() {
            self.emit_cap(pending, dir_out, true)?;
            let cross = self.joint(pending, None, Some(dir_out));
            self.prev_cross = Some(cross);
        } else {
            let cross = self.joint(pending, self.pending_in, Some(dir_out));
            if let Some(prev) = self.prev_cross.take() {
                let prev_v = self.prev_cross_v.take();
                self.emit_strip(prev, prev_v, cross)?;
            }
            self.prev_cross = Some(cross);
        }
        self.pending = Some(point);
        self.pending_in = Some(dir_out);
        Ok(())
    }

    fn finish(&mut self) -> DrawResult {
        if self.pending_in.is_none() {
            if let Some(centre) = self.pending {
                return emit_filled_circle(
                    self.batch,
                    centre,
                    self.half,
                    self.paint,
                    self.dot_segments,
                );
            }
            return Ok(());
        }
        if let (Some(last), Some(dir_in)) = (self.pending, self.pending_in) {
            let cross = self.joint(last, Some(dir_in), None);
            let prev = self.prev_cross.take().expect("second point sets a cross");
            let prev_v = self.prev_cross_v.take();
            self.emit_strip(prev, prev_v, cross)?;
            self.emit_cap(last, dir_in, false)?;
        }
        Ok(())
    }
}

fn stroke_sampled<P: Paint + ?Sized>(
    batch: &mut Batch,
    width: f64,
    paint: &P,
    segments: usize,
    dot_only: bool,
    points: impl Iterator<Item = Pt>,
) -> DrawResult {
    let (triangles, caps, dot_segments) = stroke_plan(segments, width, dot_only)?;
    append_shape(batch, triangles, |batch| {
        stroke_points(batch, width, paint, caps, dot_segments, points)
    })
}

fn stroke_points<P: Paint + ?Sized>(
    batch: &mut Batch,
    width: f64,
    paint: &P,
    caps: usize,
    dot_segments: usize,
    points: impl IntoIterator<Item = Pt>,
) -> DrawResult {
    let mut stroke = Stroke::new(batch, width, paint, caps, dot_segments);
    for point in points {
        stroke.feed(point)?;
    }
    stroke.finish()
}

impl Canvas<'_> {
    fn line_with<P: Paint + ?Sized>(
        &mut self,
        a: Point,
        b: Point,
        width: f32,
        paint: &P,
    ) -> DrawResult {
        let width = check_width(width)?;
        let (a, b) = (from_point(a)?, from_point(b)?);
        let margin = stroke_margin(width);
        check_representable(a, margin)?;
        check_representable(b, margin)?;
        let (triangles, caps, dot_segments) = stroke_plan(1, width, a == b)?;
        append_shape(self.batch, triangles, |batch| {
            stroke_points(batch, width, paint, caps, dot_segments, [a, b])
        })
    }

    fn polyline_with<P: Paint + ?Sized>(
        &mut self,
        points: &[Point],
        width: f32,
        paint: &P,
    ) -> DrawResult {
        let width = check_width(width)?;
        if points.is_empty() {
            return Ok(());
        }
        let margin = stroke_margin(width);
        let mut distinct = 0usize;
        let mut previous: Option<Point> = None;
        for point in points {
            check_representable(from_point(*point)?, margin)?;
            if previous != Some(*point) {
                distinct += 1;
                previous = Some(*point);
            }
        }
        let (triangles, caps, dot_segments) = stroke_plan(distinct - 1, width, distinct <= 1)?;
        append_shape(self.batch, triangles, |batch| {
            stroke_points(
                batch,
                width,
                paint,
                caps,
                dot_segments,
                points
                    .iter()
                    .map(|point| Pt::new(f64::from(point.x), f64::from(point.y))),
            )
        })
    }

    fn fill_circle_with<P: Paint + ?Sized>(
        &mut self,
        centre: Point,
        radius: f32,
        paint: &P,
    ) -> DrawResult {
        let centre = from_point(centre)?;
        if !radius.is_finite() || radius < 0. {
            return Err(Error::InvalidGeometry);
        }
        if radius == 0. {
            return Ok(());
        }
        let radius = f64::from(radius);
        check_representable(centre, radius + HALF_FEATHER)?;
        let segments = arc_segments(radius, TAU, 8, MAX_CIRCLE_SEGMENTS);
        let triangles = checked_triangles(segments, 3)?;
        append_shape(self.batch, triangles, |batch| {
            emit_filled_circle(batch, centre, radius, paint, segments)
        })
    }

    fn fill_rounded_rect_with<P: Paint + ?Sized>(
        &mut self,
        rect: Rect,
        radius: f32,
        paint: &P,
    ) -> DrawResult {
        crate::canvas::check_rect(rect)?;
        if !radius.is_finite() || radius < 0. {
            return Err(Error::InvalidGeometry);
        }
        if rect.size.width == 0. || rect.size.height == 0. {
            return Ok(());
        }
        let (x, y) = (f64::from(rect.origin.x), f64::from(rect.origin.y));
        let far = Pt::new(
            x + f64::from(rect.size.width),
            y + f64::from(rect.size.height),
        );
        check_representable(Pt::new(x, y), HALF_FEATHER)?;
        check_representable(far, HALF_FEATHER)?;
        let clamped = f64::from(radius)
            .min(f64::from(rect.size.width) / 2.)
            .min(f64::from(rect.size.height) / 2.);
        let segments = arc_segments(clamped, PI / 2., 1, MAX_CORNER_SEGMENTS);
        let points = segments
            .checked_add(1)
            .and_then(|count| count.checked_mul(4))
            .ok_or(Error::CapacityOverflow)?;
        let triangles = checked_triangles(points, 3)?;
        append_shape(self.batch, triangles, |batch| {
            emit_filled_rounded_rect(batch, rect, radius, paint, segments)
        })
    }

    fn quadratic_bezier_with<P: Paint + ?Sized>(
        &mut self,
        start: Point,
        control: Point,
        end: Point,
        width: f32,
        paint: &P,
    ) -> DrawResult {
        let width = check_width(width)?;
        let (start, control, end) = (from_point(start)?, from_point(control)?, from_point(end)?);
        let margin = stroke_margin(width);
        for point in [start, control, end] {
            check_representable(point, margin)?;
        }
        let segments = quadratic_segments(start, control, end);
        stroke_sampled(
            self.batch,
            width,
            paint,
            segments,
            start == control && control == end,
            (0..=segments)
                .map(|index| quadratic_at(start, control, end, index as f64 / segments as f64)),
        )
    }

    fn cubic_bezier_with<P: Paint + ?Sized>(
        &mut self,
        start: Point,
        control1: Point,
        control2: Point,
        end: Point,
        width: f32,
        paint: &P,
    ) -> DrawResult {
        let width = check_width(width)?;
        let (start, control1, control2, end) = (
            from_point(start)?,
            from_point(control1)?,
            from_point(control2)?,
            from_point(end)?,
        );
        let margin = stroke_margin(width);
        for point in [start, control1, control2, end] {
            check_representable(point, margin)?;
        }
        let segments = cubic_segments(start, control1, control2, end);
        let dot_only = start == control1 && control1 == control2 && control2 == end;
        stroke_sampled(
            self.batch,
            width,
            paint,
            segments,
            dot_only,
            (0..=segments).map(|index| {
                cubic_at(
                    start,
                    control1,
                    control2,
                    end,
                    index as f64 / segments as f64,
                )
            }),
        )
    }

    /// Stroke a line with round caps and a one-pixel feather centred on each
    /// edge. A zero-length line draws a dot. Invalid input returns
    /// `InvalidGeometry` and leaves the batch unchanged.
    #[inline]
    pub fn line(&mut self, a: Point, b: Point, width: f32, color: Color) -> DrawResult {
        self.line_with(a, b, width, &Solid(color))
    }

    /// Stroke a line painted by sampling `paint` at the emitted
    /// vertices. Geometry, caps, feather and validation match
    /// [`Canvas::line`]; feather vertices keep the sampled RGB and
    /// scale the sampled alpha.
    #[cfg(feature = "paint")]
    #[inline]
    pub fn line_paint<P: Paint + ?Sized>(
        &mut self,
        a: Point,
        b: Point,
        width: f32,
        paint: &P,
    ) -> DrawResult {
        self.line_with(a, b, width, paint)
    }

    /// Stroke a polyline. Joins are mitered and capped at four times the
    /// half width. Empty input draws nothing and duplicates collapse, so a
    /// slice holding one distinct point draws a dot.
    #[inline]
    pub fn polyline(&mut self, points: &[Point], width: f32, color: Color) -> DrawResult {
        self.polyline_with(points, width, &Solid(color))
    }

    /// Stroke a polyline painted by sampling `paint` at the emitted
    /// vertices. Geometry, joins, caps and validation match
    /// [`Canvas::polyline`].
    #[cfg(feature = "paint")]
    #[inline]
    pub fn polyline_paint<P: Paint + ?Sized>(
        &mut self,
        points: &[Point],
        width: f32,
        paint: &P,
    ) -> DrawResult {
        self.polyline_with(points, width, paint)
    }

    /// Fill a circle with a one-pixel feather centred on its edge. Segment
    /// count targets 0.125 pixels of sagitta but saturates at 512 segments,
    /// past which the error can exceed the tolerance. A zero radius draws
    /// nothing.
    #[inline]
    pub fn fill_circle(&mut self, centre: Point, radius: f32, color: Color) -> DrawResult {
        self.fill_circle_with(centre, radius, &Solid(color))
    }

    /// Fill a circle painted by sampling `paint` at the centre and
    /// ring vertices. Geometry, feather and validation match
    /// [`Canvas::fill_circle`]; a radial paint centred on the circle
    /// follows the fan exactly at the centre and the ring.
    #[cfg(feature = "paint")]
    #[inline]
    pub fn fill_circle_paint<P: Paint + ?Sized>(
        &mut self,
        centre: Point,
        radius: f32,
        paint: &P,
    ) -> DrawResult {
        self.fill_circle_with(centre, radius, paint)
    }

    /// Fill a rounded rectangle with a one-pixel feather centred on its
    /// edge. Corner segments target 0.125 pixels of sagitta but saturate at
    /// 64 per corner, past which the error can exceed the tolerance.
    /// `radius` above half the smaller side clamps to that half. A zero
    /// width or height draws nothing.
    #[inline]
    pub fn fill_rounded_rect(&mut self, rect: Rect, radius: f32, color: Color) -> DrawResult {
        self.fill_rounded_rect_with(rect, radius, &Solid(color))
    }

    /// Fill a rounded rectangle painted by sampling `paint` at the
    /// emitted vertices. Geometry, feather and validation match
    /// [`Canvas::fill_rounded_rect`].
    #[cfg(feature = "paint")]
    #[inline]
    pub fn fill_rounded_rect_paint<P: Paint + ?Sized>(
        &mut self,
        rect: Rect,
        radius: f32,
        paint: &P,
    ) -> DrawResult {
        self.fill_rounded_rect_with(rect, radius, paint)
    }

    /// Stroke a quadratic Bezier with round caps and the feather from
    /// [`Canvas::line`]. Segment count targets 0.125 pixels of chord error
    /// but saturates at 512 segments, past which the error can exceed the
    /// tolerance.
    #[inline]
    pub fn quadratic_bezier(
        &mut self,
        start: Point,
        control: Point,
        end: Point,
        width: f32,
        color: Color,
    ) -> DrawResult {
        self.quadratic_bezier_with(start, control, end, width, &Solid(color))
    }

    /// Stroke a quadratic Bezier painted by sampling `paint` at the
    /// emitted vertices. Tessellation, caps and validation match
    /// [`Canvas::quadratic_bezier`].
    #[cfg(feature = "paint")]
    #[inline]
    pub fn quadratic_bezier_paint<P: Paint + ?Sized>(
        &mut self,
        start: Point,
        control: Point,
        end: Point,
        width: f32,
        paint: &P,
    ) -> DrawResult {
        self.quadratic_bezier_with(start, control, end, width, paint)
    }

    /// Stroke a cubic Bezier. Tessellation, caps and validation match
    /// [`Canvas::quadratic_bezier`].
    #[inline]
    pub fn cubic_bezier(
        &mut self,
        start: Point,
        control1: Point,
        control2: Point,
        end: Point,
        width: f32,
        color: Color,
    ) -> DrawResult {
        self.cubic_bezier_with(start, control1, control2, end, width, &Solid(color))
    }

    /// Stroke a cubic Bezier painted by sampling `paint` at the
    /// emitted vertices. Tessellation, caps and validation match
    /// [`Canvas::cubic_bezier`].
    #[cfg(feature = "paint")]
    #[inline]
    pub fn cubic_bezier_paint<P: Paint + ?Sized>(
        &mut self,
        start: Point,
        control1: Point,
        control2: Point,
        end: Point,
        width: f32,
        paint: &P,
    ) -> DrawResult {
        self.cubic_bezier_with(start, control1, control2, end, width, paint)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Offscreen, Scene};

    fn pt(x: f32, y: f32) -> Point {
        Point { x, y }
    }

    fn render(batch: &Batch, width: u32, height: u32, clear: Color) -> Offscreen {
        let mut target = Offscreen::new(width, height).unwrap();
        target.clear(clear);
        target.draw_batch(batch);
        target
    }

    fn assert_rgb(got: Option<Color>, want: [i32; 3]) {
        assert_close_rgb(got.expect("pixel in bounds"), want, 0);
    }

    fn assert_close_rgb(got: Color, want: [i32; 3], tol: i32) {
        assert_eq!(got[3], 255);
        for (have, expected) in got[..3].iter().zip(want) {
            assert!(
                (i32::from(*have) - expected).abs() <= tol,
                "got {got:?}, expected RGB about {want:?}"
            );
        }
    }

    #[test]
    fn line_feather_uses_straight_colour_and_single_blend() {
        let mut batch = Batch::default();
        batch
            .canvas()
            .line(pt(2., 8.), pt(14., 8.), 3., [255, 0, 0, 128])
            .unwrap();
        let target = render(&batch, 16, 16, [0, 0, 255, 255]);
        assert_rgb(target.pixel(8, 7), [128, 0, 127]);
        assert_rgb(target.pixel(8, 8), [128, 0, 127]);
        // Feather rows sit half a pixel outside the nominal edge, so the
        // interpolated alpha is half the input and the straight red stays
        // 255 before blending. A black feather vertex would halve it again.
        assert_close_rgb(target.pixel(8, 6).unwrap(), [64, 0, 191], 2);
        assert_close_rgb(target.pixel(8, 9).unwrap(), [64, 0, 191], 2);
        assert_rgb(target.pixel(8, 5), [0, 0, 255]);
        assert_rgb(target.pixel(8, 10), [0, 0, 255]);
        assert_rgb(target.pixel(1, 7), [128, 0, 127]);
        let cap_edge = target.pixel(0, 7).unwrap();
        assert!(cap_edge[0] > 0 && cap_edge[0] < 128, "got {cap_edge:?}");
        assert_rgb(target.pixel(0, 4), [0, 0, 255]);
    }

    #[test]
    fn thin_line_scales_its_core_alpha() {
        let mut batch = Batch::default();
        batch
            .canvas()
            .line(pt(2., 8.5), pt(14., 8.5), 0.5, [255, 0, 0, 255])
            .unwrap();
        let target = render(&batch, 16, 16, [0, 0, 0, 255]);
        // The pixel centre sits on the line, and the band covers half the
        // pixel height, so the sampled alpha is about half.
        assert_close_rgb(target.pixel(8, 8).unwrap(), [128, 0, 0], 2);
        assert_rgb(target.pixel(8, 7), [0, 0, 0]);
        assert_rgb(target.pixel(8, 9), [0, 0, 0]);
    }

    #[test]
    fn polyline_join_blends_once() {
        let mut batch = Batch::default();
        batch
            .canvas()
            .polyline(
                &[pt(2., 12.), pt(12., 12.), pt(12., 3.)],
                3.,
                [255, 0, 0, 128],
            )
            .unwrap();
        let target = render(&batch, 16, 16, [0, 0, 255, 255]);
        // The outer join and the inner elbow are each covered once. A
        // double blend would push red toward 191.
        assert_rgb(target.pixel(12, 12), [128, 0, 127]);
        assert_rgb(target.pixel(11, 11), [128, 0, 127]);
        assert_rgb(target.pixel(8, 12), [128, 0, 127]);
        assert_rgb(target.pixel(12, 5), [128, 0, 127]);

        // A sharp V keeps the miter-limit join inside one blend too.
        let mut sharp = Batch::default();
        sharp
            .canvas()
            .polyline(
                &[pt(2., 13.), pt(12., 8.), pt(2., 3.)],
                3.,
                [255, 0, 0, 128],
            )
            .unwrap();
        let target = render(&sharp, 16, 16, [0, 0, 255, 255]);
        assert_rgb(target.pixel(11, 8), [128, 0, 127]);
        let apex = target.pixel(12, 8).unwrap();
        assert!(apex[0] <= 140, "apex blended twice: {apex:?}");

        // Direction change of about 157 degrees, past the miter limit.
        let mut batch = Batch::default();
        batch
            .canvas()
            .polyline(
                &[pt(2., 10.), pt(12., 8.), pt(2., 6.)],
                3.,
                [255, 0, 0, 128],
            )
            .unwrap();
        let target = render(&batch, 16, 16, [0, 0, 255, 255]);
        assert_rgb(target.pixel(11, 8), [128, 0, 127]);
        let apex = target.pixel(12, 8).unwrap();
        assert!(apex[0] <= 140, "apex blended twice: {apex:?}");
    }

    #[test]
    fn circle_covers_its_area_with_a_centred_feather() {
        let mut batch = Batch::default();
        batch
            .canvas()
            .fill_circle(pt(10., 10.), 6., [255, 0, 0, 255])
            .unwrap();
        let target = render(&batch, 20, 20, [0, 0, 0, 255]);
        assert_rgb(target.pixel(10, 10), [255, 0, 0]);
        assert_rgb(target.pixel(0, 0), [0, 0, 0]);
        assert_rgb(target.pixel(10, 3), [0, 0, 0]);
        let edge = target.pixel(10, 4).unwrap();
        assert!(edge[0] > 200, "near-full edge pixel, got {edge:?}");
        let alpha_sum: f64 = target
            .pixels()
            .as_chunks::<4>()
            .0
            .iter()
            .map(|pixel| f64::from(pixel[0]) / 255.)
            .sum();
        assert!(
            (alpha_sum - PI * 36.).abs() < 3.,
            "coverage {alpha_sum}, want about {}",
            PI * 36.
        );
    }

    #[test]
    fn circle_feather_keeps_straight_colour() {
        let mut batch = Batch::default();
        batch
            .canvas()
            .fill_circle(pt(10., 10.), 6., [200, 40, 0, 128])
            .unwrap();
        let target = render(&batch, 20, 20, [0, 0, 255, 255]);
        // Pixel (10,4) centre is just inside the nominal edge, so its
        // coverage is near full. Green must track red by the input ratio,
        // not drop toward black in the feather.
        let pixel = target.pixel(10, 4).unwrap();
        assert!(pixel[0] > 80, "got {pixel:?}");
        let ratio = f64::from(pixel[1]) / f64::from(pixel[0]);
        assert!((ratio - 0.2).abs() < 0.15, "got {pixel:?}");
    }

    #[test]
    fn rounded_rect_covers_its_area_and_clamps_radius() {
        let mut batch = Batch::default();
        batch
            .canvas()
            .fill_rounded_rect(Rect::new(2., 2., 16., 12.), 4., [255, 0, 0, 255])
            .unwrap();
        let target = render(&batch, 20, 16, [0, 0, 0, 255]);
        assert_rgb(target.pixel(10, 8), [255, 0, 0]);
        assert_rgb(target.pixel(2, 2), [0, 0, 0]);
        assert_rgb(target.pixel(4, 4), [255, 0, 0]);
        assert!(target.pixel(3, 3).unwrap()[0] > 200);
        let alpha_sum: f64 = target
            .pixels()
            .as_chunks::<4>()
            .0
            .iter()
            .map(|pixel| f64::from(pixel[0]) / 255.)
            .sum();
        let want = 16. * 12. - 4. * (4. * 4. - PI * 4. * 4. / 4.);
        assert!(
            (alpha_sum - want).abs() < 4.,
            "coverage {alpha_sum}, want about {want}"
        );

        let mut capsule = Batch::default();
        capsule
            .canvas()
            .fill_rounded_rect(Rect::new(2., 4., 16., 8.), 100., [255; 4])
            .unwrap();
        let target = render(&capsule, 20, 16, [0, 0, 0, 255]);
        assert_rgb(target.pixel(10, 8), [255, 255, 255]);
        assert_rgb(target.pixel(19, 8), [0, 0, 0]);
    }

    #[test]
    fn bezier_strokes_follow_the_curve() {
        let mut batch = Batch::default();
        batch
            .canvas()
            .quadratic_bezier(pt(2., 14.), pt(10., 2.), pt(18., 14.), 3., [255, 0, 0, 255])
            .unwrap();
        let target = render(&batch, 20, 18, [0, 0, 0, 255]);
        // The apex sits at (10, 8). Its pixel is fully covered and points
        // well off the curve stay clear.
        assert_rgb(target.pixel(10, 8), [255, 0, 0]);
        assert_rgb(target.pixel(10, 14), [0, 0, 0]);
        assert_rgb(target.pixel(10, 3), [0, 0, 0]);
        let alpha_sum: f64 = target
            .pixels()
            .as_chunks::<4>()
            .0
            .iter()
            .map(|pixel| f64::from(pixel[0]) / 255.)
            .sum();
        // Length about 20.8 at width 3, plus one round-cap disc.
        assert!((62.4..78.).contains(&alpha_sum), "coverage {alpha_sum}");

        let mut batch = Batch::default();
        batch
            .canvas()
            .cubic_bezier(
                pt(2., 14.),
                pt(6., 2.),
                pt(12., 18.),
                pt(18., 4.),
                2.,
                [255, 0, 0, 255],
            )
            .unwrap();
        let target = render(&batch, 20, 20, [0, 0, 0, 255]);
        // Midpoint of the curve is (9.25, 9.75).
        assert_rgb(target.pixel(9, 9), [255, 0, 0]);
        assert_rgb(target.pixel(0, 0), [0, 0, 0]);
        assert_rgb(target.pixel(19, 19), [0, 0, 0]);
    }

    #[test]
    fn bezier_segment_counts_bound_the_chord_error() {
        let straight = quadratic_segments(Pt::new(0., 0.), Pt::new(5., 0.), Pt::new(10., 0.));
        assert_eq!(straight, 1);
        let curved = quadratic_segments(Pt::new(2., 14.), Pt::new(10., 2.), Pt::new(18., 14.));
        assert_eq!(curved, 7);
        // Every sampled chord stays within tolerance of the curve.
        let (p0, p1, p2) = (Pt::new(2., 14.), Pt::new(10., 2.), Pt::new(18., 14.));
        let points: Vec<Pt> = (0..=curved)
            .map(|i| quadratic_at(p0, p1, p2, i as f64 / curved as f64))
            .collect();
        for k in 0..=500 {
            let sample = quadratic_at(p0, p1, p2, k as f64 / 500.);
            let distance = points
                .windows(2)
                .map(|w| {
                    let dir = w[1].sub(w[0]);
                    let len2 = dir.x * dir.x + dir.y * dir.y;
                    let t = if len2 == 0. {
                        0.
                    } else {
                        ((sample.x - w[0].x) * dir.x + (sample.y - w[0].y) * dir.y) / len2
                    }
                    .clamp(0., 1.);
                    sample.sub(w[0].add(dir.scale(t))).len()
                })
                .fold(f64::INFINITY, f64::min);
            assert!(distance <= EDGE_TOLERANCE + 1e-9, "{distance}");
        }
        let cubic_straight = cubic_segments(
            Pt::new(0., 0.),
            Pt::new(3., 0.),
            Pt::new(6., 0.),
            Pt::new(9., 0.),
        );
        assert_eq!(cubic_straight, 1);
    }

    #[test]
    fn degenerate_and_empty_input_draws_predictably() {
        let mut batch = Batch::default();
        batch.canvas().polyline(&[], 3., [255; 4]).unwrap();
        batch
            .canvas()
            .fill_circle(pt(5., 5.), 0., [255; 4])
            .unwrap();
        batch
            .canvas()
            .fill_rounded_rect(Rect::new(1., 1., 0., 5.), 2., [255; 4])
            .unwrap();
        assert!(batch.vertices().is_empty());

        // A zero-length line and a collapsed polyline draw a dot.
        batch
            .canvas()
            .line(pt(8., 8.), pt(8., 8.), 4., [255; 4])
            .unwrap();
        let dotted = batch.vertices().len();
        assert!(dotted > 0);
        batch
            .canvas()
            .polyline(&[pt(4.5, 4.5), pt(4.5, 4.5), pt(4.5, 4.5)], 2., [255; 4])
            .unwrap();
        assert!(batch.vertices().len() > dotted);
        let target = render(&batch, 16, 16, [0, 0, 0, 255]);
        assert_rgb(target.pixel(8, 8), [255, 255, 255]);
        assert_rgb(target.pixel(4, 4), [255, 255, 255]);

        // Tiny shapes stay finite and draw a faint centre rather than
        // collapsing to a hard pixel or panicking on a zero-length inset.
        let mut tiny = Batch::default();
        tiny.canvas()
            .fill_circle(pt(4.5, 4.5), 0.25, [255; 4])
            .unwrap();
        tiny.canvas()
            .fill_rounded_rect(Rect::new(8., 2., 0.4, 6.), 0.2, [255; 4])
            .unwrap();
        tiny.canvas()
            .fill_rounded_rect(Rect::new(2., 10., 8., 6.), 0., [255; 4])
            .unwrap();
        assert!(
            tiny.vertices()
                .iter()
                .all(|v| v.position.iter().all(|n| n.is_finite()))
        );
        let target = render(&tiny, 16, 16, [0, 0, 0, 255]);
        assert_rgb(target.pixel(4, 4), [50, 50, 50]);
        assert_rgb(target.pixel(6, 13), [255, 255, 255]);
        assert_rgb(target.pixel(1, 9), [0, 0, 0]);
    }

    #[test]
    fn invalid_input_leaves_vertices_and_retention_intact() {
        let mut scene = Scene::default();
        scene.overlay.rect(1., 1., 4., 4., [9; 4]).unwrap();
        scene.overlay.retain();
        let before: Vec<Vertex> = scene.overlay.vertices().to_vec();
        let bad = Error::InvalidGeometry;
        let color = [255; 4];
        let nan = f32::NAN;
        let inf = f32::INFINITY;
        let calls: Vec<DrawResult> = vec![
            scene.canvas().line(pt(nan, 0.), pt(4., 4.), 2., color),
            scene.canvas().line(pt(0., 0.), pt(4., 4.), 0., color),
            scene.canvas().line(pt(0., 0.), pt(4., 4.), -1., color),
            scene.canvas().line(pt(0., 0.), pt(4., 4.), nan, color),
            scene.canvas().line(pt(0., 0.), pt(4., 4.), inf, color),
            scene
                .canvas()
                .polyline(&[pt(0., 0.), pt(inf, 1.)], 2., color),
            scene.canvas().fill_circle(pt(0., inf), 3., color),
            scene.canvas().fill_circle(pt(5., 5.), -1., color),
            scene.canvas().fill_circle(pt(5., 5.), nan, color),
            scene
                .canvas()
                .fill_rounded_rect(Rect::new(0., 0., -2., 4.), 1., color),
            scene
                .canvas()
                .fill_rounded_rect(Rect::new(0., 0., 4., 4.), -1., color),
            scene
                .canvas()
                .quadratic_bezier(pt(0., 0.), pt(nan, 1.), pt(4., 4.), 2., color),
            scene
                .canvas()
                .cubic_bezier(pt(0., 0.), pt(1., 1.), pt(2., 2.), pt(4., inf), 2., color),
            // The feather vertex would overflow f32 mid-shape.
            scene
                .canvas()
                .line(pt(f32::MAX, 0.), pt(f32::MAX, 8.), 8., color),
        ];
        for call in calls {
            assert_eq!(call, Err(bad));
            assert_eq!(scene.overlay.vertices(), before.as_slice());
        }
        scene.reset();
        assert_eq!(scene.overlay.vertices(), before.as_slice());
        scene
            .canvas()
            .line(pt(0., 0.), pt(8., 0.), 2., color)
            .unwrap();
        assert!(scene.overlay.vertices().len() > before.len());
    }

    #[test]
    fn late_append_failure_restores_retention_and_handles() {
        // Inject an error after a successful append inside append_shape.
        let inject = |batch: &mut Batch| {
            append_shape(batch, 2, |batch| {
                batch.rect(0., 0., 2., 2., [255; 4])?;
                Err(Error::InvalidGeometry)
            })
        };
        let mut empty = Batch::default();
        let mark = empty.mark().unwrap();
        assert_eq!(inject(&mut empty), Err(Error::InvalidGeometry));
        assert!(empty.vertices().is_empty());
        assert_eq!(empty.rewind(mark), Ok(()));

        let mut scene = Scene::default();
        let tracked = scene
            .overlay
            .canvas()
            .track_rect(Rect::new(1., 1., 4., 4.), [9; 4])
            .unwrap();
        scene.overlay.retain();
        let before: Vec<Vertex> = scene.overlay.vertices().to_vec();
        assert_eq!(inject(&mut scene.overlay), Err(Error::InvalidGeometry));
        assert_eq!(scene.overlay.vertices(), before.as_slice());
        scene.reset();
        assert_eq!(scene.overlay.vertices(), before.as_slice());
        scene.overlay.set_width(tracked, 9.).unwrap();
        assert_eq!(scene.overlay.vertices()[1].position[0], 10.);
    }

    #[test]
    fn repeated_duplicate_points_reserve_only_the_dot() {
        let points = vec![pt(4.5, 4.5); 10_000];
        let mut batch = Batch::default();
        batch.canvas().polyline(&points, 2., [255; 4]).unwrap();
        assert_eq!(batch.vertices().len(), 72);
        assert!(batch.vertices.capacity() < 1_000);
    }

    #[test]
    fn large_polyline_sizes_match_its_segments() {
        let points: Vec<Point> = (0..2_000)
            .map(|i| pt(i as f32 * 0.03, if i % 2 == 0 { 10. } else { 20. }))
            .collect();
        let mut batch = Batch::default();
        batch.canvas().polyline(&points, 2., [255; 4]).unwrap();
        // 1999 strips and two caps of 4 segments, at 3 vertices a triangle.
        assert_eq!(batch.vertices().len(), (1999 * 6 + 24) * 3);
        assert!(batch.vertices.capacity() < 40_000);
        assert!(
            batch
                .vertices()
                .iter()
                .all(|v| v.position.iter().all(|n| n.is_finite()))
        );
    }

    #[test]
    fn zero_length_line_covers_a_disc() {
        let mut batch = Batch::default();
        batch
            .canvas()
            .line(pt(8.5, 8.5), pt(8.5, 8.5), 4., [255, 0, 0, 255])
            .unwrap();
        let target = render(&batch, 17, 17, [0, 0, 0, 255]);
        assert_rgb(target.pixel(8, 8), [255, 0, 0]);
        assert_rgb(target.pixel(0, 0), [0, 0, 0]);
        let coverage: f64 = target
            .pixels()
            .as_chunks::<4>()
            .0
            .iter()
            .map(|pixel| f64::from(pixel[0]) / 255.)
            .sum();
        assert!((coverage - PI * 4.).abs() < 1.5, "coverage {coverage}");
    }

    #[test]
    fn tessellation_is_bounded_for_huge_shapes() {
        let mut batch = Batch::default();
        batch
            .canvas()
            .fill_circle(pt(0., 0.), 1e9, [255; 4])
            .unwrap();
        assert_eq!(batch.vertices().len(), MAX_CIRCLE_SEGMENTS * 9);
        batch.clear();
        batch
            .canvas()
            .quadratic_bezier(pt(-1e5, 0.), pt(0., 1e5), pt(1e5, 0.), 3., [255; 4])
            .unwrap();
        assert!(
            batch.vertices().len() <= (MAX_BEZIER_SEGMENTS * 6 + 2 * MAX_CAP_SEGMENTS * 3) * 3,
            "vertices {}",
            batch.vertices().len()
        );
    }

    #[test]
    fn steady_drawing_reuses_the_reserved_storage() {
        let draw = |batch: &mut Batch| -> DrawResult {
            let mut canvas = batch.canvas();
            canvas.line(pt(2., 4.), pt(18., 4.), 3., [250, 10, 10, 255])?;
            canvas.fill_circle(pt(8., 12.), 4., [10, 250, 10, 255])?;
            canvas.fill_rounded_rect(Rect::new(14., 10., 8., 6.), 2., [10, 10, 250, 255])?;
            canvas.quadratic_bezier(pt(2., 20.), pt(10., 12.), pt(20., 20.), 2., [255; 4])?;
            canvas.cubic_bezier(
                pt(2., 24.),
                pt(8., 16.),
                pt(16., 28.),
                pt(22., 20.),
                2.,
                [255; 4],
            )
        };
        let mut batch = Batch::default();
        batch.reserve_triangles(4096).unwrap();
        draw(&mut batch).unwrap();
        let storage = batch.vertices().as_ptr();
        let drawn: Vec<Vertex> = batch.vertices().to_vec();
        for _ in 0..32 {
            batch.clear();
            draw(&mut batch).unwrap();
            assert_eq!(batch.vertices().as_ptr(), storage);
            assert_eq!(batch.vertices(), drawn.as_slice());
        }
    }
}
