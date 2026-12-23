use crate::editor::{Drag, Editor, Tool};
use crate::model::*;
use risco::{
    Batch, BitmapFont, Camera, Color, Composition, DrawResult, Image, Layer, Point, Rect, Texture,
    TexturedBatch, TexturedVertex,
};

/// Flat/textured segment pairs. Document order interleaves images
/// with untextured shapes, so the painter alternates segment kinds
/// instead of painting every image over every shape. A trailing
/// flat segment after the last textured one keeps shapes above
/// the sixth image run on top of it. Alternations past that reuse
/// the last pair and degrade order only there.
const SEGMENTS: usize = 6;
pub const LAYERS: usize = SEGMENTS * 2 + 2;

const CLEAR: Color = [30, 30, 30, 255];
const GRID: Color = [52, 52, 58, 255];
const RULER: Color = [37, 37, 42, 255];
const RULER_TICK: Color = [110, 110, 120, 255];
pub(crate) const SELECT: Color = [13, 153, 255, 255];
const SELECT_FILL: Color = [13, 153, 255, 45];
const LABEL: Color = [150, 155, 168, 255];
const HINT: Color = [120, 125, 138, 255];
const RULER_SIZE: f32 = 18.;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameStats {
    pub visible: usize,
    pub culled: usize,
    pub triangles: usize,
}

fn with_opacity(color: Color, opacity: u8) -> Color {
    [color[0], color[1], color[2], mul_opacity(color[3], opacity)]
}

/// Whether `draw_node` emits anything for this node. Mirrors its
/// early returns so segment assignment only counts drawn nodes.
fn draws_geometry(node: &Node, has_texture: bool) -> bool {
    match &node.kind {
        Kind::Group => false,
        Kind::Text { .. } => node.fill.is_some(),
        Kind::Path { anchors, closed } => {
            anchors.len() >= 2 && (*closed && node.fill.is_some() || node.stroke.is_some())
        }
        Kind::Image => has_texture,
        Kind::Line => true,
        _ => node.fill.is_some() || node.stroke.is_some(),
    }
}

fn proj(camera: Camera2, origin: Vec2, node: &Node, local: Vec2) -> Vec2 {
    camera.to_screen(node.xform.to_world(local), origin)
}

fn quad(batch: &mut Batch, points: [Vec2; 4], color: Color) -> DrawResult {
    batch.canvas().quad(points.map(Point::from), color)
}

fn step_for(zoom: f32, min_px: f32, max_px: f32) -> f32 {
    let mut step = 64f32;
    while step * zoom < min_px {
        step *= 2.;
    }
    while step * zoom > max_px && step > 1. {
        step *= 0.5;
    }
    step
}

fn for_each_step(
    start: f32,
    end: f32,
    step: f32,
    guard: usize,
    mut draw: impl FnMut(f32) -> DrawResult,
) -> DrawResult {
    let mut at = start;
    for _ in 0..guard {
        if at > end {
            break;
        }
        draw(at)?;
        at += step;
    }
    Ok(())
}

pub(crate) fn stroke_segment(
    batch: &mut Batch,
    a: Vec2,
    b: Vec2,
    width_px: f32,
    color: Color,
) -> DrawResult {
    let delta = b - a;
    let len = delta.len();
    if len <= 0. || !len.is_finite() || width_px <= 0. {
        return Ok(());
    }
    let normal = Vec2::new(-delta.y, delta.x) * (width_px * 0.5 / len);
    quad(
        batch,
        [a + normal, b + normal, b - normal, a - normal],
        color,
    )
}

fn stroke_offset(points: &[Vec2], index: usize, half: f32, closed: bool) -> Vec2 {
    let (prev, next) = edge_dirs(points, index, closed);
    let normal = |dir: Vec2| Vec2::new(-dir.y, dir.x);
    match (prev, next) {
        (Some(prev), Some(next)) => {
            let (np, nn) = (normal(prev), normal(next));
            let miter = np + nn;
            let len = miter.len();
            if len <= 0.001 {
                return nn * half;
            }
            let miter = miter * (1. / len);
            let scale = (half / (miter.x * nn.x + miter.y * nn.y).max(0.25)).min(half * 2.);
            miter * scale
        }
        (Some(dir), None) | (None, Some(dir)) => normal(dir) * half,
        (None, None) => Vec2::new(0., 0.),
    }
}

/// Whether a closed stroke collapsed its interior, and if so
/// which offset side is the outward contour. When the stroke is
/// wider than the shape, the inward offsets cross the middle and
/// the strip quads stack there, multiplying translucent alpha.
/// A valid inward contour always shrinks the signed area and
/// keeps every edge pointing along its original edge; once
/// either fails, it has collapsed. Collinear subdivision samples
/// are dropped first: they make the crossed contour
/// self-intersect in a way that fools the area and reversal
/// tests, so detection must not depend on the sample count.
fn collapsed_outward(points: &[Vec2], half: f32) -> Option<bool> {
    // Allocation-free: corners are visited in place, twice at
    // most, so steady-state redraws never allocate here.
    let is_corner = |index: usize| {
        let (prev, next) = edge_dirs(points, index, true);
        match (prev, next) {
            (Some(prev), Some(next)) => {
                (prev.x * next.y - prev.y * next.x).abs() > 1e-6
                    || prev.x * next.x + prev.y * next.y < 0.
            }
            _ => true,
        }
    };
    let corners_only = (0..points.len()).filter(|&index| is_corner(index)).count() >= 3;
    let mut orig2 = 0f32;
    let mut plus2 = 0f32;
    let mut minus2 = 0f32;
    let mut perimeter = 0f32;
    let mut reversed_plus = 0f32;
    let mut reversed_minus = 0f32;
    let mut edge = |i: usize, j: usize| {
        orig2 += points[i].x * points[j].y - points[j].x * points[i].y;
        let (oi, oj) = (
            stroke_offset(points, i, half, true),
            stroke_offset(points, j, half, true),
        );
        let (a, b) = (points[i] + oi, points[j] + oj);
        plus2 += a.x * b.y - b.x * a.y;
        let (c, d) = (points[i] - oi, points[j] - oj);
        minus2 += c.x * d.y - d.x * c.y;
        let edge = points[j] - points[i];
        let edge_len = edge.len();
        perimeter += edge_len;
        let dot = |v: Vec2| v.x * edge.x + v.y * edge.y;
        if edge_len > 0. {
            if dot(b - a) <= 0. {
                reversed_plus += edge_len;
            }
            if dot(d - c) <= 0. {
                reversed_minus += edge_len;
            }
        }
    };
    let mut first = None;
    let mut prev = None;
    for index in 0..points.len() {
        if corners_only && !is_corner(index) {
            continue;
        }
        match prev {
            Some(prev) => edge(prev, index),
            None => first = Some(index),
        }
        prev = Some(index);
    }
    if let (Some(prev), Some(first)) = (prev, first)
        && prev != first
    {
        edge(prev, first);
    }
    let (inward2, reversed_inward) = if plus2.abs() <= minus2.abs() {
        (plus2, reversed_plus)
    } else {
        (minus2, reversed_minus)
    };
    // A rounded corner narrower than the stroke reverses only
    // its short arc edges while the interior hole remains;
    // collapse of the whole interior reverses most of the
    // perimeter. Only the latter fills the outward contour.
    let collapsed = reversed_inward > perimeter * 0.5
        || orig2 == 0.
        || inward2.signum() != orig2.signum()
        || inward2.abs() >= orig2.abs();
    collapsed.then_some(plus2.abs() >= minus2.abs())
}

fn outer_ring_into(points: &[Vec2], half: f32, outward_plus: bool, out: &mut Vec<Vec2>) {
    out.clear();
    let sign = if outward_plus { 1. } else { -1. };
    out.extend((0..points.len()).map(|i| points[i] + stroke_offset(points, i, half, true) * sign));
}

pub(crate) fn stroke_outline(
    batch: &mut Batch,
    points: &[Vec2],
    width_px: f32,
    color: Color,
    closed: bool,
) -> DrawResult {
    if points.len() < 2 || width_px <= 0. || !width_px.is_finite() {
        return Ok(());
    }
    // One strip of quads between miter offsets at each vertex.
    // Independent per-edge quads leave the outside of every
    // corner unpainted; overlapping join discs would double-paint
    // translucent strokes. The miter is clamped so sharp corners
    // bevel instead of spiking past the bounds pad.
    let half = width_px * 0.5;
    if closed && let Some(outward_plus) = collapsed_outward(points, half) {
        // Fill the outward contour alone, at single coverage.
        let mut outer = Vec::new();
        outer_ring_into(points, half, outward_plus, &mut outer);
        let mut indices = Vec::new();
        return triangulate(batch, &outer, &mut indices, color);
    }
    let segments = points.len() - usize::from(!closed);
    for i in 0..segments {
        let j = (i + 1) % points.len();
        if points[i] == points[j] {
            continue;
        }
        let (oi, oj) = (
            stroke_offset(points, i, half, closed),
            stroke_offset(points, j, half, closed),
        );
        quad(
            batch,
            [
                points[i] + oi,
                points[j] + oj,
                points[j] - oj,
                points[i] - oi,
            ],
            color,
        )?;
    }
    Ok(())
}

/// Ear-clip `points` into index triangles without emitting them.
/// Splitting clipping from emission lets callers cache the
/// triangles and re-emit them under a new camera transform:
/// clipping is quadratic in the anchor count and must not repeat
/// on camera-only redraws with the geometry unchanged.
pub(crate) fn triangulate_clip(
    points: &[Vec2],
    indices: &mut Vec<usize>,
    triangles: &mut Vec<[usize; 3]>,
) {
    triangles.clear();
    if points.len() < 3 {
        return;
    }
    let area2: f32 = points
        .iter()
        .zip(points.iter().cycle().skip(1))
        .map(|(a, b)| a.x * b.y - b.x * a.y)
        .sum();
    let sign = if area2 < 0. { -1. } else { 1. };
    indices.clear();
    indices.extend(0..points.len());
    let cross = |a: Vec2, b: Vec2, c: Vec2| (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x);
    let mut guard = points.len() * points.len();
    while indices.len() > 3 && guard > 0 {
        guard -= 1;
        let mut clipped = false;
        for at in 0..indices.len() {
            let prev_at = (at + indices.len() - 1) % indices.len();
            let next_at = (at + 1) % indices.len();
            let prev = points[indices[prev_at]];
            let here = points[indices[at]];
            let next = points[indices[next_at]];
            if cross(prev, here, next) * sign <= 0. {
                continue;
            }
            // A vertex on the ear diagonal blocks the ear: clipping
            // past it emits overlapping triangles. Vertices merely
            // collinear with an ear edge do not block, or sampled
            // curves with straight runs would stall untriangulated.
            let contains = indices.iter().any(|&other| {
                let point = points[other];
                if point == prev || point == here || point == next {
                    return false;
                }
                let a = cross(prev, here, point) * sign;
                let b = cross(here, next, point) * sign;
                let c = cross(next, prev, point) * sign;
                a > 0. && b > 0. && c >= 0.
            });
            if contains {
                continue;
            }
            triangles.push([indices[prev_at], indices[at], indices[next_at]]);
            indices.remove(at);
            clipped = true;
            break;
        }
        if !clipped {
            break;
        }
    }
    if indices.len() == 3 {
        triangles.push([indices[0], indices[1], indices[2]]);
    }
}

pub(crate) fn emit_triangles(
    batch: &mut Batch,
    points: &[Vec2],
    triangles: &[[usize; 3]],
    color: Color,
) -> DrawResult {
    for triangle in triangles {
        batch
            .canvas()
            .triangle(triangle.map(|index| points[index].into()), color)?;
    }
    Ok(())
}

pub(crate) fn triangulate(
    batch: &mut Batch,
    points: &[Vec2],
    indices: &mut Vec<usize>,
    color: Color,
) -> DrawResult {
    let mut triangles = Vec::new();
    triangulate_clip(points, indices, &mut triangles);
    emit_triangles(batch, points, &triangles, color)
}

/// FNV fingerprint of a path's anchors, used as the tessellation
/// cache key alongside the flattened ring length.
fn anchors_fingerprint(anchors: &[Anchor]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut mix = |value: u64| {
        hash ^= value;
        hash = hash.wrapping_mul(0x100_0000_01b3);
    };
    mix(anchors.len() as u64);
    for anchor in anchors {
        mix(f64::from(anchor.pos.x).to_bits());
        mix(f64::from(anchor.pos.y).to_bits());
        for handle in [anchor.in_handle, anchor.out_handle] {
            match handle {
                Some(point) => {
                    mix(f64::from(point.x).to_bits() ^ 0x9e37_79b9_7f4a_7c15);
                    mix(f64::from(point.y).to_bits());
                }
                None => mix(0),
            }
        }
    }
    hash
}

pub(crate) fn fan(batch: &mut Batch, center: Vec2, points: &[Vec2], color: Color) -> DrawResult {
    if points.len() > 1 {
        for (a, b) in points
            .iter()
            .zip(points.iter().cycle().skip(1))
            .take(points.len())
        {
            batch
                .canvas()
                .triangle([center.into(), (*a).into(), (*b).into()], color)?;
        }
    }
    Ok(())
}

fn rounded_rect_into(width: f32, height: f32, radius: f32, out: &mut Vec<Vec2>) {
    out.clear();
    let r = radius.clamp(0., width.min(height) * 0.5);
    if r <= 0.01 {
        out.extend(rect_corners(Vec2::new(width, height)));
        return;
    }
    let corners = [
        (width - r, r, -90f32),
        (width - r, height - r, 0.),
        (r, height - r, 90.),
        (r, r, 180.),
    ];
    for (cx, cy, start) in corners {
        for step in 0..=4 {
            let angle = (start + step as f32 * 22.5).to_radians();
            out.push(Vec2::new(cx + r * angle.cos(), cy + r * angle.sin()));
        }
    }
}

#[derive(Default)]
pub(crate) struct SegmentCursor {
    /// Current segment pair. The flat index and the textured
    /// index advance together when a shape follows an image run,
    /// so one counter serves both; only the clamp differs (the
    /// trailing flat segment has no textured counterpart).
    segment: usize,
    in_textured: bool,
}

impl SegmentCursor {
    fn next(&mut self, is_image: bool) -> usize {
        if is_image {
            self.in_textured = true;
            return self.segment.min(SEGMENTS - 1);
        }
        if self.in_textured {
            self.in_textured = false;
            self.segment += 1;
        }
        self.segment.min(SEGMENTS)
    }
}

type TessCache = std::collections::HashMap<NodeId, (u64, usize, Vec<[usize; 3]>)>;

pub struct Painter {
    pub(crate) flat: [Batch; SEGMENTS + 1],
    pub(crate) textured: [TexturedBatch; SEGMENTS],
    pub(crate) ui: Batch,
    pub stats: FrameStats,
    pub(crate) scratch: Vec<Vec2>,
    pub(crate) path_points: Vec<Vec2>,
    pub(crate) text_scratch: Batch,
    pub(crate) text_buf: String,
    pub(crate) depths: Vec<u16>,
    pub(crate) sorted_selection: Vec<crate::model::NodeId>,
    pub(crate) ancestor_stack: Vec<crate::model::NodeId>,
    indices: Vec<usize>,
    pub(crate) ear_indices: Vec<usize>,
    /// Closed-path tessellation by node id: anchors fingerprint,
    /// flattened ring length, clipped triangles. Reused across
    /// camera-only redraws until the geometry fingerprint moves.
    pub(crate) tess_cache: TessCache,
    /// Collapsed closed-stroke tessellation by node id, keyed
    /// like `tess_cache` plus stroke width and node size in the
    /// fingerprint. Ear clipping the outward contour is
    /// quadratic and must not repeat on camera-only redraws;
    /// the contour scratch is retained alongside it.
    stroke_cache: TessCache,
    stroke_outer: Vec<Vec2>,
    /// Effective opacities cached by document version, with the
    /// traversal stack retained: camera-only redraws reuse both.
    opacities: Vec<u8>,
    opacity_stack: Vec<(crate::model::NodeId, u8)>,
    opacity_version: u64,
    image: Image,
}

impl Painter {
    pub fn new(image: Image) -> Self {
        Self {
            flat: std::array::from_fn(|_| Batch::default()),
            textured: std::array::from_fn(|_| TexturedBatch::default()),
            ui: Batch::default(),
            stats: FrameStats::default(),
            scratch: Vec::new(),
            path_points: Vec::new(),
            text_scratch: Batch::default(),
            text_buf: String::with_capacity(64),
            depths: Vec::new(),
            sorted_selection: Vec::new(),
            ear_indices: Vec::new(),
            ancestor_stack: Vec::new(),
            indices: Vec::new(),
            tess_cache: TessCache::default(),
            stroke_cache: TessCache::default(),
            stroke_outer: Vec::new(),
            opacities: Vec::new(),
            opacity_stack: Vec::new(),
            opacity_version: 0,
            image,
        }
    }

    pub fn image(&self) -> &Image {
        &self.image
    }

    pub(crate) fn sort_selection(&mut self, editor: &Editor) {
        self.sorted_selection.clear();
        self.sorted_selection.extend_from_slice(&editor.selection);
        self.sorted_selection.sort_unstable();
    }

    /// Render one frame. `size` is the logical window size the
    /// editor laid out in; `scale` is buffer pixels per logical
    /// unit, applied to every emitted vertex so chrome, canvas
    /// and text keep their logical size on HiDPI displays instead
    /// of shrinking by the scale factor.
    pub fn render(
        &mut self,
        editor: &mut Editor,
        size: [f32; 2],
        scale: f32,
        texture: Option<Texture>,
        font: BitmapFont<'_>,
    ) -> DrawResult<Composition<'_, LAYERS>> {
        // A resize-only redraw carries no input to synchronize
        // the layout; overlays must use the same canvas origin
        // the shapes are drawn with.
        editor.sync_layout(size);
        let camera = editor.camera;
        let zoom = camera.zoom;
        editor.grid.ensure(&editor.doc);
        let layout_now = crate::layout::compute(size);
        editor.ensure_layer_visible(layout_now);
        let origin = layout_now.canvas_origin();
        let raw_canvas = layout_now.canvas_size();
        let canvas_size = Vec2::new(raw_canvas.x.max(1.), raw_canvas.y.max(1.));
        let lo = camera.origin - Vec2::new(96. / zoom, 96. / zoom);
        let hi = camera.origin + canvas_size * (1. / zoom) + Vec2::new(96. / zoom, 96. / zoom);
        let mut indices = std::mem::take(&mut self.indices);
        editor.grid.query_rect(lo, hi, &mut indices);

        for batch in &mut self.flat {
            batch.clear();
        }
        for batch in &mut self.textured {
            batch.clear();
        }
        self.ui.clear();
        let estimate = indices.len().saturating_mul(32).saturating_add(1024);
        self.flat[0].reserve_triangles(estimate)?;
        self.ui.reserve_triangles(1024)?;
        if texture.is_some() {
            self.textured[0].reserve_triangles(indices.len().max(1))?;
        }

        if self.opacity_version != editor.doc.version {
            editor
                .doc
                .effective_opacity_into(&mut self.opacities, &mut self.opacity_stack);
            self.opacity_version = editor.doc.version;
        }
        let mut visible = 0usize;
        Self::draw_grid(&mut self.flat[0], camera, layout_now, lo, hi)?;
        let mut cursor = SegmentCursor::default();
        for &index in &indices {
            let Some(node) = editor.doc.nodes.get(index) else {
                continue;
            };
            // Nodes that emit no geometry must not advance the
            // segment cursor: five fill-less texts after an image
            // would push a later shape below that image's layer.
            if !draws_geometry(node, texture.is_some()) {
                continue;
            }
            let is_image = matches!(node.kind, Kind::Image) && texture.is_some();
            let segment = cursor.next(is_image);
            // The trailing flat segment (index SEGMENTS) has no
            // textured counterpart; untextured shapes there never
            // touch the textured batch they are handed.
            let drawn = Self::draw_node(
                &mut self.flat[segment],
                &mut self.textured[segment.min(SEGMENTS - 1)],
                &mut self.scratch,
                &mut self.path_points,
                &mut self.text_scratch,
                &mut self.ear_indices,
                &mut self.tess_cache,
                &mut self.stroke_cache,
                &mut self.stroke_outer,
                node,
                self.opacities.get(index).copied().unwrap_or(node.opacity),
                camera,
                origin,
                texture,
                font,
            )?;
            if drawn {
                visible += 1;
            }
        }
        Self::draw_rulers(&mut self.ui, camera, layout_now)?;
        self.draw_frame_labels(editor, font, &indices)?;
        self.draw_selection(editor)?;
        self.draw_drag_preview(editor)?;
        self.draw_toolbar(layout_now, editor.tool, font)?;
        self.draw_snap_guides(editor, layout_now)?;
        self.draw_pen_overlay(editor)?;
        self.draw_text_overlay(editor, font)?;
        self.draw_chrome(editor, layout_now, font)?;
        self.draw_hint(layout_now, font)?;
        let total = editor.doc.nodes.len();
        let hidden = editor.doc.nodes.iter().filter(|node| !node.visible).count();
        let vertices: usize = self
            .flat
            .iter()
            .map(|batch| batch.vertices().len())
            .chain(self.textured.iter().map(|batch| batch.vertices().len()))
            .sum::<usize>()
            + self.ui.vertices().len();
        self.stats = FrameStats {
            visible,
            culled: total.saturating_sub(visible + hidden),
            triangles: vertices / 3,
        };
        self.indices = indices;
        if scale != 1. {
            let scale_positions = |positions: &mut dyn Iterator<Item = &mut [f32; 3]>| {
                for position in positions {
                    position[0] *= scale;
                    position[1] *= scale;
                }
            };
            for batch in &mut self.flat {
                scale_positions(&mut batch.vertices_mut().iter_mut().map(|v| &mut v.position));
            }
            for batch in &mut self.textured {
                scale_positions(&mut batch.vertices_mut().iter_mut().map(|v| &mut v.position));
            }
            scale_positions(&mut self.ui.vertices_mut().iter_mut().map(|v| &mut v.position));
        }
        Ok(Composition {
            clear: CLEAR,
            camera: Camera::default(),
            layers: std::array::from_fn(|at| {
                if at == LAYERS - 1 {
                    Layer::Flat(&self.ui)
                } else if at % 2 == 0 {
                    Layer::Flat(&self.flat[at / 2])
                } else {
                    Layer::TexturedFlat(&self.textured[at / 2])
                }
            }),
        })
    }

    fn draw_grid(
        batch: &mut Batch,
        camera: Camera2,
        layout_now: crate::layout::Layout,
        lo: Vec2,
        hi: Vec2,
    ) -> DrawResult {
        let zoom = camera.zoom;
        let origin = layout_now.canvas_origin();
        let canvas = layout_now.canvas_size();
        let step = step_for(zoom, 20., 160.);
        for_each_step((lo.x / step).floor() * step, hi.x, step, 512, |x| {
            let sx = origin.x + (x - camera.origin.x) * zoom;
            if sx >= origin.x && sx < origin.x + canvas.x {
                batch
                    .canvas()
                    .rect(Rect::new(sx, origin.y, 1., canvas.y.max(0.)), GRID)?;
            }
            Ok(())
        })?;
        for_each_step((lo.y / step).floor() * step, hi.y, step, 512, |y| {
            let sy = origin.y + (y - camera.origin.y) * zoom;
            if sy >= origin.y && sy < origin.y + canvas.y {
                batch
                    .canvas()
                    .rect(Rect::new(origin.x, sy, canvas.x.max(0.), 1.), GRID)?;
            }
            Ok(())
        })
    }

    fn draw_rulers(
        ui: &mut Batch,
        camera: Camera2,
        layout_now: crate::layout::Layout,
    ) -> DrawResult {
        let origin = layout_now.canvas_origin();
        let canvas = layout_now.canvas_size();
        let (w, h) = (canvas.x.max(0.), canvas.y.max(0.));
        ui.canvas()
            .rect(Rect::new(origin.x, origin.y, w, RULER_SIZE), RULER)?;
        ui.canvas()
            .rect(Rect::new(origin.x, origin.y, RULER_SIZE, h), RULER)?;
        let zoom = camera.zoom;
        let step = step_for(zoom, 56., 220.);
        for_each_step(
            (camera.origin.x / step).floor() * step,
            camera.origin.x + w / zoom,
            step,
            256,
            |x| {
                let sx = origin.x + (x - camera.origin.x) * zoom;
                if sx >= origin.x + RULER_SIZE && sx < origin.x + w {
                    ui.canvas().rect(
                        Rect::new(sx, origin.y + RULER_SIZE - 6., 1., 6.),
                        RULER_TICK,
                    )?;
                }
                Ok(())
            },
        )?;
        for_each_step(
            (camera.origin.y / step).floor() * step,
            camera.origin.y + h / zoom,
            step,
            256,
            |y| {
                let sy = origin.y + (y - camera.origin.y) * zoom;
                if sy >= origin.y + RULER_SIZE && sy < origin.y + h {
                    ui.canvas().rect(
                        Rect::new(origin.x + RULER_SIZE - 6., sy, 6., 1.),
                        RULER_TICK,
                    )?;
                }
                Ok(())
            },
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_node(
        flat: &mut Batch,
        textured: &mut TexturedBatch,
        scratch: &mut Vec<Vec2>,
        path_points: &mut Vec<Vec2>,
        text_scratch: &mut Batch,
        ear_indices: &mut Vec<usize>,
        tess_cache: &mut TessCache,
        stroke_cache: &mut TessCache,
        stroke_outer: &mut Vec<Vec2>,
        node: &Node,
        opacity: u8,
        camera: Camera2,
        origin: Vec2,
        texture: Option<Texture>,
        font: BitmapFont<'_>,
    ) -> DrawResult<bool> {
        let zoom = camera.zoom;
        let xform = node.xform;
        let box_size = xform.size;
        let (fill, stroke) = (node.fill, node.stroke);
        let paint = |color: Color| with_opacity(color, opacity);
        match &node.kind {
            Kind::Group => Ok(false),
            Kind::Text {
                content,
                size,
                align,
            } => {
                let Some(fill) = fill else {
                    return Ok(false);
                };
                let scale = (*size * zoom).max(0.01);
                let box_w = box_size.x * zoom;
                // Rotated text draws axis aligned around the node center
                // into scratch first, then the vertices turn once. The
                // plain projected corner already carries the rotation,
                // so it only works for the unrotated fast path.
                let rotated = xform.rotation != 0.;
                let center = camera.to_screen(xform.center(), origin);
                let top_left = if rotated {
                    center - Vec2::new(box_w * 0.5, box_size.y * zoom * 0.5)
                } else {
                    proj(camera, origin, node, Vec2::new(0., 0.))
                };
                let line_height = (font.height() as f32 + 1.) * scale;
                if rotated {
                    text_scratch.clear();
                }
                let mut y = top_left.y;
                for line in content.split('\n') {
                    let line_w = font.measure(line, scale)?.width;
                    let offset = align.offset(box_w, line_w);
                    if !line.is_empty() {
                        let target: &mut Batch = if rotated { text_scratch } else { flat };
                        font.draw(target, line, top_left.x + offset, y, scale, paint(fill))?;
                    }
                    y += line_height;
                }
                if rotated {
                    // Rotate about the node center (see above).
                    let rotation = xform.rotation;
                    for vertex in text_scratch.vertices_mut() {
                        let point = Vec2::new(vertex.position[0], vertex.position[1]);
                        let turned = center + (point - center).rotate(rotation);
                        vertex.position[0] = turned.x;
                        vertex.position[1] = turned.y;
                    }
                    for tri in text_scratch.vertices().as_chunks::<3>().0 {
                        flat.triangle([tri[0], tri[1], tri[2]])?;
                    }
                    text_scratch.clear();
                }
                Ok(true)
            }
            Kind::Image => {
                let Some(texture) = texture else {
                    return Ok(false);
                };
                let tint = paint(fill.unwrap_or(WHITE));
                let corners = xform.corners().map(|world| camera.to_screen(world, origin));
                let uvs = [[0., 0.], [1., 0.], [1., 1.], [0., 1.]];
                let vertices: [TexturedVertex; 4] = core::array::from_fn(|i| {
                    TexturedVertex::new([corners[i].x, corners[i].y, 0.], tint, uvs[i])
                });
                textured.quad(texture, vertices)?;
                Ok(true)
            }
            Kind::Line => {
                let color = stroke.map(|stroke| stroke.color).or(fill).unwrap_or(WHITE);
                let width = stroke.map_or(2., |stroke| stroke.width).max(0.5) * zoom;
                let mid_y = box_size.y * 0.5;
                let a = proj(camera, origin, node, Vec2::new(0., mid_y));
                let b = proj(camera, origin, node, Vec2::new(box_size.x, mid_y));
                stroke_segment(flat, a, b, width, paint(color))?;
                // Outward semicircles only: a full disc overlaps
                // the shaft and double-paints translucent lines.
                for (cap, other) in [(a, b), (b, a)] {
                    let delta = cap - other;
                    let len = delta.len();
                    if len <= 0. || !len.is_finite() {
                        continue;
                    }
                    let outward = delta * (1. / len);
                    let normal = Vec2::new(-outward.y, outward.x);
                    let mut prev = cap + normal * (width * 0.5);
                    for step in 1..=6 {
                        let angle = step as f32 / 6. * std::f32::consts::PI;
                        let dir = normal * angle.cos() + outward * angle.sin();
                        let point = cap + dir * (width * 0.5);
                        flat.canvas()
                            .triangle([cap.into(), prev.into(), point.into()], paint(color))?;
                        prev = point;
                    }
                }
                Ok(true)
            }
            Kind::Path { anchors, closed } => {
                if anchors.len() < 2 {
                    return Ok(false);
                }
                let points = path_points;
                points.clear();
                flatten_path_into(anchors, *closed, points, |point| {
                    proj(camera, origin, node, point)
                });
                if *closed {
                    points.push(proj(camera, origin, node, anchors[0].pos));
                }
                let ring = &points[..points.len().saturating_sub(usize::from(*closed))];
                if *closed && let Some(fill) = fill {
                    // Ear clipping: a centroid fan spills outside
                    // concave paths. The clip itself is quadratic,
                    // so its triangles are cached per path geometry
                    // and re-emitted under the current camera until
                    // an anchor moves.
                    let color = paint(fill);
                    let fingerprint = anchors_fingerprint(anchors);
                    let hit = tess_cache.get(&node.id).filter(|(seen, ring_len, _)| {
                        *seen == fingerprint && *ring_len == ring.len()
                    });
                    if let Some((_, _, triangles)) = hit {
                        emit_triangles(flat, ring, triangles, color)?;
                    } else {
                        // Clip in local coordinates: screen-space
                        // points at tiny zoom lose the winding to
                        // float cancellation, and the empty result
                        // would stay cached at every zoom. Local
                        // ring indices match the screen ring.
                        scratch.clear();
                        flatten_path_into(anchors, true, scratch, |point| point);
                        let mut triangles = Vec::new();
                        triangulate_clip(scratch, ear_indices, &mut triangles);
                        // Bounded admission: once full, keep the
                        // retained entries instead of flushing them
                        // all, which would make every retained path
                        // miss again on the next redraw. Paths past
                        // the limit still emit, just uncached.
                        if tess_cache.len() < 64 || tess_cache.contains_key(&node.id) {
                            tess_cache
                                .insert(node.id, (fingerprint, ring.len(), triangles.clone()));
                        }
                        emit_triangles(flat, ring, &triangles, color)?;
                    }
                }
                if let Some(stroke) = stroke {
                    // The unique ring plus the closed flag gives
                    // the seam vertex a miter join like every
                    // other corner. A collapsed closed stroke
                    // fills its outward contour; that clip is
                    // cached like the fill tessellation above.
                    let width_px = (stroke.width * zoom).max(1.);
                    let color = paint(stroke.color);
                    let collapsed = if *closed {
                        collapsed_outward(ring, width_px * 0.5)
                    } else {
                        None
                    };
                    if let Some(outward_plus) = collapsed {
                        outer_ring_into(ring, width_px * 0.5, outward_plus, stroke_outer);
                        let fingerprint = anchors_fingerprint(anchors)
                            ^ u64::from(stroke.width.to_bits()).rotate_left(17)
                            ^ u64::from(box_size.x.to_bits()).rotate_left(33)
                            ^ u64::from(box_size.y.to_bits()).rotate_left(49);
                        let hit = stroke_cache.get(&node.id).filter(|(seen, ring_len, _)| {
                            *seen == fingerprint && *ring_len == ring.len()
                        });
                        if let Some((_, _, triangles)) = hit {
                            emit_triangles(flat, stroke_outer, triangles, color)?;
                        } else {
                            // Same local-space clip as the fill:
                            // the outward contour in local units
                            // keeps its winding at any zoom.
                            scratch.clear();
                            flatten_path_into(anchors, true, scratch, |point| point);
                            let mut local_outer = Vec::new();
                            outer_ring_into(
                                scratch,
                                stroke.width * 0.5,
                                outward_plus,
                                &mut local_outer,
                            );
                            let mut triangles = Vec::new();
                            triangulate_clip(&local_outer, ear_indices, &mut triangles);
                            if stroke_cache.len() < 64 || stroke_cache.contains_key(&node.id) {
                                stroke_cache
                                    .insert(node.id, (fingerprint, ring.len(), triangles.clone()));
                            }
                            emit_triangles(flat, stroke_outer, &triangles, color)?;
                        }
                    } else {
                        stroke_outline(flat, ring, width_px, color, *closed)?;
                    }
                }
                Ok(true)
            }
            Kind::Rect | Kind::Ellipse | Kind::Polygon { .. } | Kind::Star { .. } | Kind::Frame => {
                scratch.clear();
                let radius_px = box_size.x.max(box_size.y) * 0.5 * zoom;
                let segments = ((radius_px / 5.).ceil() as usize).clamp(12, 64);
                match &node.kind {
                    Kind::Rect | Kind::Frame => {
                        rounded_rect_into(box_size.x, box_size.y, node.corner_radius, scratch)
                    }
                    _ => node.outline_points_into(segments, scratch),
                }
                // A collapsed stroke fills its outward contour;
                // build that contour in local units before
                // projecting so its clip can be cached like the
                // closed-path one instead of allocating per redraw.
                let collapsed = stroke.and_then(|stroke| {
                    let half = stroke.width.max(1. / zoom.max(0.01)) * 0.5;
                    collapsed_outward(scratch, half).map(|sign| (stroke, half, sign))
                });
                if let Some((_, half, sign)) = collapsed {
                    outer_ring_into(scratch, half, sign, stroke_outer);
                }
                for point in scratch.iter_mut() {
                    *point = proj(camera, origin, node, *point);
                }
                if let Some(fill) = fill {
                    let center = proj(camera, origin, node, box_size * 0.5);
                    let color = paint(fill);
                    fan(flat, center, scratch, color)?;
                }
                if let Some(stroke) = stroke {
                    let color = paint(stroke.color);
                    if collapsed.is_some() {
                        let kind_tag = match &node.kind {
                            Kind::Rect => 1,
                            Kind::Frame => 2,
                            Kind::Ellipse => 3,
                            Kind::Polygon { sides } => 4 + u64::from(sides.get()),
                            Kind::Star { points, .. } => 100 + u64::from(points.get()),
                            _ => 0,
                        };
                        let fingerprint = kind_tag
                            ^ u64::from(stroke.width.to_bits()).rotate_left(17)
                            ^ u64::from(box_size.x.to_bits()).rotate_left(33)
                            ^ u64::from(box_size.y.to_bits()).rotate_left(49)
                            ^ u64::from(node.corner_radius.to_bits()).rotate_left(9)
                            ^ (segments as u64).rotate_left(57);
                        let ring_len = stroke_outer.len();
                        let hit = stroke_cache
                            .get(&node.id)
                            .is_some_and(|(seen, len, _)| *seen == fingerprint && *len == ring_len);
                        if !hit {
                            let mut triangles = Vec::new();
                            triangulate_clip(stroke_outer, ear_indices, &mut triangles);
                            if stroke_cache.len() < 64 || stroke_cache.contains_key(&node.id) {
                                stroke_cache.insert(node.id, (fingerprint, ring_len, triangles));
                            } else {
                                for point in stroke_outer.iter_mut() {
                                    *point = proj(camera, origin, node, *point);
                                }
                                emit_triangles(flat, stroke_outer, &triangles, color)?;
                            }
                        }
                        if hit || stroke_cache.contains_key(&node.id) {
                            for point in stroke_outer.iter_mut() {
                                *point = proj(camera, origin, node, *point);
                            }
                            let triangles = &stroke_cache[&node.id].2;
                            emit_triangles(flat, stroke_outer, triangles, color)?;
                        }
                    } else {
                        stroke_outline(flat, scratch, (stroke.width * zoom).max(1.), color, true)?;
                    }
                }
                Ok(true)
            }
        }
    }

    fn draw_frame_labels(
        &mut self,
        editor: &Editor,
        font: BitmapFont<'_>,
        indices: &[usize],
    ) -> DrawResult {
        for &index in indices {
            let Some(node) = editor.doc.nodes.get(index) else {
                continue;
            };
            if !matches!(node.kind, Kind::Frame) {
                continue;
            }
            let at = proj(
                editor.camera,
                editor.canvas_origin(),
                node,
                Vec2::new(0., 0.),
            );
            let y = (at.y - 16.).max(20.);
            font.draw(&mut self.ui, &node.name, at.x.max(RULER_SIZE), y, 1., LABEL)?;
        }
        Ok(())
    }

    fn draw_selection(&mut self, editor: &Editor) -> DrawResult {
        let camera = editor.camera;
        let origin = editor.canvas_origin();
        // One document pass against a sorted selection copy: a linear
        // id lookup per selected node is quadratic on stress scenes.
        self.sort_selection(editor);
        for node in &editor.doc.nodes {
            if self.sorted_selection.binary_search(&node.id).is_err() {
                continue;
            }
            let world_corners = node.xform.corners();
            let corners = world_corners.map(|world| camera.to_screen(world, origin));
            stroke_outline(&mut self.ui, &corners, 1.5, SELECT, true)?;
            if editor.selection.len() == 1 {
                for (_, world) in editor.handle_points(node) {
                    self.handle_square(camera.to_screen(world, origin))?;
                }
                let rotate = editor.rotate_handle_screen(node);
                let top = camera.to_screen((world_corners[0] + world_corners[1]) * 0.5, origin);
                stroke_segment(&mut self.ui, top, rotate, 1.5, SELECT)?;
                let points: [Vec2; 8] = std::array::from_fn(|i| {
                    let angle = (i as f32 / 8.) * std::f32::consts::TAU;
                    rotate + Vec2::new(angle.cos(), angle.sin()) * 6.
                });
                fan(&mut self.ui, rotate, &points, WHITE)?;
                stroke_outline(&mut self.ui, &points, 1.5, SELECT, true)?;
            }
        }
        Ok(())
    }

    fn handle_square(&mut self, at: Vec2) -> DrawResult {
        self.ui
            .canvas()
            .rect(Rect::new(at.x - 4.5, at.y - 4.5, 9., 9.), SELECT)?;
        self.ui
            .canvas()
            .rect(Rect::new(at.x - 3.5, at.y - 3.5, 7., 7.), WHITE)?;
        Ok(())
    }

    fn draw_preview_rect(&mut self, a: Vec2, b: Vec2) -> DrawResult {
        let rect = Rect::new(
            a.x.min(b.x),
            a.y.min(b.y),
            (b.x - a.x).abs(),
            (b.y - a.y).abs(),
        );
        self.ui.canvas().rect(rect, SELECT_FILL)?;
        stroke_outline(
            &mut self.ui,
            &rect_corners(Vec2::new(rect.size.width, rect.size.height))
                .map(|corner| Vec2::new(rect.origin.x, rect.origin.y) + corner),
            1.5,
            SELECT,
            true,
        )
    }

    fn draw_drag_preview(&mut self, editor: &Editor) -> DrawResult {
        let (start, cur, tool, square) = match &editor.drag {
            Drag::Create {
                tool,
                start_world,
                cur_world,
                square,
            } => (*start_world, *cur_world, Some(*tool), *square),
            Drag::Marquee {
                start_world,
                cur_world,
                ..
            } => (*start_world, *cur_world, None, false),
            _ => return Ok(()),
        };
        let camera = editor.camera;
        let a = camera.to_screen(start, editor.canvas_origin());
        let mut b = camera.to_screen(cur, editor.canvas_origin());
        if tool == Some(crate::editor::Tool::Line) {
            return stroke_segment(&mut self.ui, a, b, 2., SELECT);
        }
        if square {
            // Mirror finish_create: the start corner stays
            // fixed and the side expands along the drag.
            let side = (b.x - a.x).abs().max((b.y - a.y).abs());
            b = Vec2::new(
                a.x + side * if b.x >= a.x { 1. } else { -1. },
                a.y + side * if b.y >= a.y { 1. } else { -1. },
            );
        }
        self.draw_preview_rect(a, b)
    }

    pub fn draw_hint(
        &mut self,
        layout_now: crate::layout::Layout,
        font: BitmapFont<'_>,
    ) -> DrawResult {
        let origin = layout_now.canvas_origin();
        let canvas = layout_now.canvas_size();
        let y = (origin.y + canvas.y - 18.).max(origin.y + RULER_SIZE + 2.);
        font.draw(
            &mut self.ui,
            "V move R rect O ellipse P pen T text wheel pan ctrl+wheel zoom space pan",
            origin.x + RULER_SIZE + 6.,
            y,
            1.,
            HINT,
        )?;
        Ok(())
    }

    fn draw_toolbar(
        &mut self,
        layout_now: crate::layout::Layout,
        active: Tool,
        font: BitmapFont<'_>,
    ) -> DrawResult {
        if layout_now.toolbar.size.width <= 0. {
            return Ok(());
        }
        self.ui.canvas().rect(layout_now.toolbar, RULER)?;
        for tool in Tool::ORDER {
            let Some(rect) = layout_now.tool_button_rect(tool) else {
                continue;
            };
            if tool == active {
                self.ui.canvas().rect(rect, [62, 62, 72, 255])?;
            }
            let center = crate::layout::rect_center(rect);
            let color = if tool == active {
                WHITE
            } else {
                [185, 190, 200, 255]
            };
            self.draw_tool_icon(tool, center, color, font)?;
        }
        Ok(())
    }

    fn draw_tool_icon(
        &mut self,
        tool: Tool,
        center: Vec2,
        color: Color,
        font: BitmapFont<'_>,
    ) -> DrawResult {
        // Fixed-size icons stay on the stack: steady redraws must
        // not allocate per tool.
        fn rel<const N: usize>(center: Vec2, points: [(f32, f32); N]) -> [Vec2; N] {
            points.map(|(x, y)| center + Vec2::new(x, y))
        }
        fn ring<const N: usize>(center: Vec2, radius: f32) -> [Vec2; N] {
            std::array::from_fn(|i| {
                let angle = (i as f32 / N as f32) * std::f32::consts::TAU;
                center + Vec2::new(angle.cos() * radius, angle.sin() * radius)
            })
        }
        match tool {
            Tool::Move => {
                let points = rel(
                    center,
                    [
                        (-8., -9.),
                        (7., 2.),
                        (1., 3.),
                        (4., 9.),
                        (1., 10.),
                        (-2., 4.),
                        (-7., 7.),
                    ],
                );
                fan(&mut self.ui, center, &points, color)?;
            }
            Tool::Frame => {
                let points = rel(center, [(-10., -8.), (10., -8.), (10., 8.), (-10., 8.)]);
                stroke_outline(&mut self.ui, &points, 2., color, true)?;
            }
            Tool::Rect => {
                self.ui
                    .canvas()
                    .rect(Rect::new(center.x - 10., center.y - 7., 20., 14.), color)?;
            }
            Tool::Ellipse => {
                let points = ring::<16>(center, 10.);
                fan(&mut self.ui, center, &points, color)?;
            }
            Tool::Line => {
                stroke_segment(
                    &mut self.ui,
                    center + Vec2::new(-10., 7.),
                    center + Vec2::new(10., -7.),
                    3.,
                    color,
                )?;
            }
            Tool::Polygon => {
                let points = ring::<6>(center, 10.);
                fan(&mut self.ui, center, &points, color)?;
            }
            Tool::Star => {
                let points: [Vec2; 10] = std::array::from_fn(|i| {
                    let angle =
                        (i as f32 / 10.) * std::f32::consts::TAU - std::f32::consts::FRAC_PI_2;
                    let radius = if i % 2 == 0 { 11. } else { 5. };
                    center + Vec2::new(angle.cos() * radius, angle.sin() * radius)
                });
                fan(&mut self.ui, center, &points, color)?;
            }
            Tool::Pen => {
                let points = rel(center, [(-7., -9.), (7., -9.), (0., 10.)]);
                fan(&mut self.ui, center, &points, color)?;
                stroke_segment(
                    &mut self.ui,
                    center + Vec2::new(0., -9.),
                    center + Vec2::new(0., -13.),
                    2.5,
                    color,
                )?;
            }
            Tool::Image => {
                let points = rel(center, [(-10., -8.), (10., -8.), (10., 8.), (-10., 8.)]);
                stroke_outline(&mut self.ui, &points, 2., color, true)?;
                let ridge = rel(center, [(-10., 8.), (-2., -3.), (4., 3.), (10., -4.)]);
                for pair in ridge.windows(2) {
                    stroke_segment(&mut self.ui, pair[0], pair[1], 2., color)?;
                }
            }
            Tool::Text => {
                let width = font.measure("T", 2.)?.width;
                font.draw(
                    &mut self.ui,
                    "T",
                    center.x - width * 0.5,
                    center.y - 8.,
                    2.,
                    color,
                )?;
            }
            Tool::Hand => {
                self.ui
                    .canvas()
                    .rect(Rect::new(center.x - 6., center.y - 2., 12., 11.), color)?;
                for offset in [-6., -2., 2., 6.] {
                    self.ui.canvas().rect(
                        Rect::new(center.x + offset - 1.5, center.y - 10., 3., 9.),
                        color,
                    )?;
                }
            }
            Tool::Zoom => {
                let points = ring::<16>(center + Vec2::new(-2., -2.), 7.);
                stroke_outline(&mut self.ui, &points, 2.5, color, true)?;
                stroke_segment(
                    &mut self.ui,
                    center + Vec2::new(3., 3.),
                    center + Vec2::new(10., 10.),
                    3.,
                    color,
                )?;
            }
        }
        Ok(())
    }

    fn draw_snap_guides(
        &mut self,
        editor: &Editor,
        layout_now: crate::layout::Layout,
    ) -> DrawResult {
        let origin = layout_now.canvas_origin();
        let canvas = layout_now.canvas_size();
        for (vertical, coord) in &editor.snap_guides {
            let color = [255, 80, 180, 255];
            if *vertical {
                let sx = editor.camera.to_screen(Vec2::new(*coord, 0.), origin).x;
                self.ui
                    .canvas()
                    .rect(Rect::new(sx, origin.y, 1.5, canvas.y.max(0.)), color)?;
            } else {
                let sy = editor.camera.to_screen(Vec2::new(0., *coord), origin).y;
                self.ui
                    .canvas()
                    .rect(Rect::new(origin.x, sy, canvas.x.max(0.), 1.5), color)?;
            }
        }
        Ok(())
    }

    /// One pen anchor on screen: its square plus a handle line
    /// and square per present handle. Both pen states (in-progress
    /// anchors in world space, a selected path's in local space)
    /// project to screen points first, then share this drawing.
    fn draw_anchor(&mut self, at: Vec2, handles: [Option<Vec2>; 2]) -> DrawResult {
        self.handle_square(at)?;
        for handle_at in handles.into_iter().flatten() {
            stroke_segment(&mut self.ui, at, handle_at, 1.5, SELECT)?;
            self.handle_square(handle_at)?;
        }
        Ok(())
    }

    fn draw_pen_overlay(&mut self, editor: &Editor) -> DrawResult {
        let origin = editor.canvas_origin();
        let camera = editor.camera;
        if let Some(pen) = &editor.pen {
            let mut previous: Option<Vec2> = None;
            for anchor in &pen.anchors {
                let at = camera.to_screen(anchor.pos, origin);
                if let Some(prev) = previous {
                    stroke_segment(&mut self.ui, prev, at, 2., SELECT)?;
                }
                previous = Some(at);
                let handles = [anchor.out_handle, anchor.in_handle]
                    .map(|handle| handle.map(|point| camera.to_screen(point, origin)));
                self.draw_anchor(at, handles)?;
            }
            return Ok(());
        }
        if editor.tool != Tool::Pen {
            return Ok(());
        }
        let Some(node) = editor.single() else {
            return Ok(());
        };
        let Kind::Path { anchors, .. } = &node.kind else {
            return Ok(());
        };
        for anchor in anchors {
            let at = camera.to_screen(node.xform.to_world(anchor.pos), origin);
            let handles = [anchor.out_handle, anchor.in_handle].map(|handle| {
                handle.map(|point| camera.to_screen(node.xform.to_world(point), origin))
            });
            self.draw_anchor(at, handles)?;
        }
        Ok(())
    }

    fn draw_text_overlay(&mut self, editor: &Editor, font: BitmapFont<'_>) -> DrawResult {
        let Some(edit) = &editor.text_edit else {
            return Ok(());
        };
        let Some(node) = editor.doc.get(edit.id) else {
            return Ok(());
        };
        let Kind::Text {
            content,
            size,
            align,
        } = &node.kind
        else {
            return Ok(());
        };
        let camera = editor.camera;
        let origin = editor.canvas_origin();
        let scale = (*size * camera.zoom).max(0.01);
        let box_w = node.xform.size.x * camera.zoom;
        let (range_lo, range_hi) = edit.edit.range(content.len());
        // Overlay rectangles are built in node-local coordinates and
        // projected through the node transform, so caret and
        // selection follow rotated glyph runs instead of staying
        // axis aligned.
        let zoom = camera.zoom.max(0.01);
        let local_rect = |x_px: f32, line: usize, w_px: f32| {
            let at = Vec2::new(
                x_px / zoom,
                line as f32 * (font.height() as f32 + 1.) * size,
            );
            let rect = Vec2::new(w_px / zoom, font.height() as f32 * size);
            rect_corners(rect).map(|corner| proj(camera, origin, node, at + corner))
        };
        let mut line_start = 0usize;
        for (line_index, line) in content.split('\n').enumerate() {
            let line_end = line_start + line.len();
            let line_w = font.measure(line, scale)?.width;
            let offset = align.offset(box_w, line_w);
            if range_hi > range_lo {
                let seg_lo = range_lo.max(line_start);
                let seg_hi = range_hi.min(line_end);
                if seg_hi > seg_lo {
                    let before_w = font.measure(&content[line_start..seg_lo], scale)?.width;
                    let seg_w = font.measure(&content[seg_lo..seg_hi], scale)?.width;
                    quad(
                        &mut self.ui,
                        local_rect(offset + before_w, line_index, seg_w.max(1.)),
                        SELECT_FILL,
                    )?;
                }
            }
            if edit.edit.caret >= line_start && edit.edit.caret <= line_end {
                let before_w = font
                    .measure(&content[line_start..edit.edit.caret], scale)?
                    .width;
                quad(
                    &mut self.ui,
                    local_rect(offset + before_w - 0.75, line_index, 1.5),
                    WHITE,
                )?;
            }
            line_start = line_end + 1;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::demo_document;
    use risco::Batch;

    fn test_image() -> Image {
        Image::from_vec(1, 1, vec![255, 255, 255, 255]).unwrap()
    }

    fn test_font() -> BitmapFont<'static> {
        BitmapFont::new(&GLYPHS_FOR_TEST, Some('?')).unwrap()
    }

    fn harness(doc: Document) -> (Editor, Painter) {
        (Editor::new(doc), Painter::new(test_image()))
    }

    fn add(
        doc: &mut Document,
        name: &str,
        kind: Kind,
        origin: Vec2,
        size: Vec2,
        fill: Option<Color>,
    ) -> NodeId {
        let id = doc.mint().unwrap();
        let mut node = Node::new(id, name, kind, Xform::new(origin, size));
        node.fill = fill;
        doc.add(None, node);
        id
    }

    fn render_frame(painter: &mut Painter, editor: &mut Editor, size: [f32; 2]) {
        painter.render(editor, size, 1., None, test_font()).unwrap();
    }

    /// Triangles of `color` in the flat segment covering `point`
    /// (screen space), by barycentric containment. Single coverage
    /// is what keeps translucent paint from doubling its alpha.
    fn coverage(painter: &Painter, color: Color, point: Vec2) -> usize {
        let inside = |a: [f32; 2], b: [f32; 2], c: [f32; 2]| {
            let barycentric = |p: [f32; 2], u: [f32; 2], v: [f32; 2], w: [f32; 2]| {
                let area = (v[1] - w[1]) * (u[0] - w[0]) + (w[0] - v[0]) * (u[1] - w[1]);
                ((v[1] - w[1]) * (p[0] - w[0]) + (w[0] - v[0]) * (p[1] - w[1])) / area
            };
            let p = [point.x, point.y];
            let alpha = barycentric(p, a, b, c);
            let beta = barycentric(p, b, a, c);
            alpha >= -0.01 && beta >= -0.01 && 1. - alpha - beta >= -0.01
        };
        painter.flat[0]
            .vertices()
            .chunks(3)
            .filter(|triangle| triangle.iter().all(|vertex| vertex.color == color))
            .filter(|triangle| {
                inside(
                    [triangle[0].position[0], triangle[0].position[1]],
                    [triangle[1].position[0], triangle[1].position[1]],
                    [triangle[2].position[0], triangle[2].position[1]],
                )
            })
            .count()
    }

    #[cfg(feature = "soft")]
    fn render_textured(painter: &mut Painter, editor: &mut Editor) {
        let mut offscreen = risco::Offscreen::new(64, 64).unwrap();
        let texture = offscreen.create_texture(painter.image()).unwrap();
        painter
            .render(editor, [400., 300.], 1., Some(texture), test_font())
            .unwrap();
    }

    #[cfg(feature = "soft")]
    fn has_red(batch: &Batch) -> bool {
        batch
            .vertices()
            .iter()
            .any(|vertex| vertex.color == [255, 0, 0, 255])
    }

    #[test]
    fn demo_render_is_stable_and_reuses_storage() {
        let (mut editor, mut painter) = harness(demo_document());
        editor.fit_all([900., 650.]);
        {
            let first = painter
                .render(&mut editor, [900., 650.], 1., None, test_font())
                .unwrap();
            assert_eq!(first.layers.len(), LAYERS);
        }
        let vertices: Vec<_> = painter.flat[0].vertices().to_vec();
        let ptr = painter.flat[0].vertices().as_ptr();
        assert!(!vertices.is_empty());
        assert!(painter.stats.visible > 0);
        render_frame(&mut painter, &mut editor, [900., 650.]);
        assert_eq!(painter.flat[0].vertices(), vertices.as_slice());
        assert_eq!(ptr, painter.flat[0].vertices().as_ptr());
    }

    static GLYPHS_FOR_TEST: [risco::Glyph<'static>; 2] = [
        risco::Glyph::new('?', 3, &[0b111, 0b001, 0b010]),
        risco::Glyph::new('A', 3, &[0b010, 0b101, 0b111]),
    ];

    #[test]
    fn rotated_text_rotates_its_glyph_vertices() {
        let mut doc = Document::empty("t");
        let id = add(
            &mut doc,
            "label",
            Kind::Text {
                content: "AAA".to_string(),
                size: 3.,
                align: Align::Left,
            },
            Vec2::new(100., 100.),
            Vec2::new(300., 40.),
            Some(WHITE),
        );
        let (mut editor, mut painter) = harness(doc);
        render_frame(&mut painter, &mut editor, [800., 600.]);
        let straight: Vec<_> = painter.flat[0].vertices().to_vec();
        assert!(!straight.is_empty());
        editor.doc.get_mut(id).unwrap().xform.rotation = 0.6;
        editor.doc.touch();
        render_frame(&mut painter, &mut editor, [800., 600.]);
        let turned: Vec<_> = painter.flat[0].vertices().to_vec();
        assert_ne!(straight, turned);
        // Every turned vertex stays inside the rotated bounds aabb,
        // expanded by the camera projection of the node center extents.
        let node = editor.doc.get(id).unwrap();
        let (lo, hi) = node.xform.aabb();
        let lo_s = editor.camera.to_screen(lo, Vec2::new(0., 0.));
        let hi_s = editor.camera.to_screen(hi, Vec2::new(0., 0.));
        let glyphs: Vec<_> = turned.iter().filter(|v| v.color == WHITE).collect();
        assert!(!glyphs.is_empty());
        for vertex in glyphs {
            assert!(
                vertex.position[0] >= lo_s.x - 1. && vertex.position[0] <= hi_s.x + 1.,
                "x {} outside {}..{}",
                vertex.position[0],
                lo_s.x,
                hi_s.x
            );
            assert!(
                vertex.position[1] >= lo_s.y - 1. && vertex.position[1] <= hi_s.y + 1.,
                "y {} outside {}..{}",
                vertex.position[1],
                lo_s.y,
                hi_s.y
            );
        }
    }

    const STROKE: Color = [255, 255, 255, 128];

    fn closed_path(points: [(f32, f32); 4], origin: Vec2, size: Vec2) -> (Document, NodeId) {
        let mut doc = Document::empty("t");
        let id = doc.mint().unwrap();
        let anchors = points.map(|(x, y)| Anchor::plain(Vec2::new(x, y))).into();
        let node = Node::new(
            id,
            "path",
            Kind::Path {
                anchors,
                closed: true,
            },
            Xform::new(origin, size),
        );
        doc.add(None, node);
        (doc, id)
    }

    fn stroked_box(width: f32, radius: f32) -> (Editor, Painter) {
        let mut doc = Document::empty("t");
        let id = doc.mint().unwrap();
        let mut node = Node::new(
            id,
            "box",
            Kind::Rect,
            Xform::new(Vec2::new(100., 100.), Vec2::new(100., 100.)),
        );
        node.corner_radius = radius;
        node.stroke = Some(Stroke {
            color: STROKE,
            width,
        });
        doc.add(None, node);
        let (mut editor, mut painter) = harness(doc);
        render_frame(&mut painter, &mut editor, [800., 600.]);
        (editor, painter)
    }

    #[test]
    fn stroke_wider_than_half_the_shape_paints_once() {
        let (editor, painter) = stroked_box(120., 0.);
        let point = editor.to_screen(Vec2::new(145., 151.));
        assert_eq!(coverage(&painter, STROKE, point), 1);
    }

    #[test]
    fn oversized_closed_stroke_paints_without_overlap() {
        let (mut editor, mut painter) = stroked_box(200., 0.);
        // The collapsed clip is cached for plain shapes too: an
        // unchanged redraw reuses the retained triangles.
        let cached = painter
            .stroke_cache
            .values()
            .next()
            .expect("collapsed shape stroke cached")
            .2
            .as_ptr();
        render_frame(&mut painter, &mut editor, [800., 600.]);
        assert_eq!(
            painter.stroke_cache.values().next().unwrap().2.as_ptr(),
            cached
        );
        // Inside the collapsed inner region and near the outer
        // band edge alike, single coverage keeps alpha uniform.
        for world in [Vec2::new(145., 151.), Vec2::new(10., 151.)] {
            assert_eq!(coverage(&painter, STROKE, editor.to_screen(world)), 1);
        }
    }

    #[test]
    fn rounded_corner_collapse_keeps_the_interior_hole() {
        let (editor, painter) = stroked_box(24., 10.);
        let point = editor.to_screen(Vec2::new(150., 150.));
        assert_eq!(
            coverage(&painter, STROKE, point),
            0,
            "center hole must stay unpainted"
        );
    }

    #[test]
    fn collapsed_closed_path_stroke_paints_once() {
        // Flattening subdivides each straight side, so collapse
        // detection must not depend on the sample count: a
        // 100x100 square path with a 120-wide translucent stroke
        // covers its center exactly once.
        let (mut doc, id) = closed_path(
            [(100., 100.), (200., 100.), (200., 200.), (100., 200.)],
            Vec2::new(0., 0.),
            Vec2::new(300., 300.),
        );
        doc.get_mut(id).unwrap().stroke = Some(Stroke {
            color: STROKE,
            width: 120.,
        });
        let (mut editor, mut painter) = harness(doc);
        render_frame(&mut painter, &mut editor, [800., 600.]);
        for world in [Vec2::new(145., 151.), Vec2::new(50., 151.)] {
            assert_eq!(coverage(&painter, STROKE, editor.to_screen(world)), 1);
        }
        // The collapsed clip is cached: an unchanged redraw
        // reuses the retained triangles instead of ear-clipping
        // the outward contour again.
        let cached = painter
            .stroke_cache
            .get(&id)
            .expect("collapsed stroke cached")
            .2
            .as_ptr();
        render_frame(&mut painter, &mut editor, [800., 600.]);
        assert_eq!(painter.stroke_cache.get(&id).unwrap().2.as_ptr(), cached);
        assert_eq!(
            coverage(&painter, STROKE, editor.to_screen(Vec2::new(145., 151.))),
            1
        );
    }

    #[test]
    fn closed_path_tessellation_is_cached_until_geometry_changes() {
        let (mut doc, id) = closed_path(
            [(100., 100.), (200., 100.), (200., 200.), (100., 200.)],
            Vec2::new(0., 0.),
            Vec2::new(300., 300.),
        );
        doc.get_mut(id).unwrap().fill = Some(WHITE);
        let (mut editor, mut painter) = harness(doc);
        render_frame(&mut painter, &mut editor, [800., 600.]);
        let (fingerprint, _, triangles) = painter
            .tess_cache
            .get(&id)
            .cloned()
            .expect("tessellation cached");
        assert!(!triangles.is_empty());
        // A camera-only move reuses the cached triangles: plant a
        // single triangle in the entry and confirm the next render
        // emits exactly it instead of re-clipping the full path.
        painter.tess_cache.get_mut(&id).unwrap().2 = vec![[0, 1, 2]];
        editor.camera.origin.x += 25.;
        render_frame(&mut painter, &mut editor, [800., 600.]);
        let white = painter.flat[0]
            .vertices()
            .iter()
            .filter(|vertex| vertex.color == WHITE)
            .count();
        assert_eq!(white, 3, "cached triangles must be re-emitted as-is");
        let cached_after_pan = painter.tess_cache.get(&id).cloned().expect("cache kept");
        assert_eq!(cached_after_pan.0, fingerprint);
        // Moving an anchor changes the fingerprint and forces a
        // fresh tessellation on the next render.
        if let Some(node) = editor.doc.get_mut(id)
            && let Kind::Path { anchors, .. } = &mut node.kind
        {
            anchors[0].pos = Vec2::new(400., 400.);
        }
        editor.doc.touch();
        render_frame(&mut painter, &mut editor, [800., 600.]);
        let recached = painter.tess_cache.get(&id).expect("cache kept");
        assert_ne!(recached.0, fingerprint);
    }

    #[test]
    fn tiny_path_fill_tessellates_at_any_zoom() {
        // First rendered zoomed out, the cached fill must not
        // be the empty screen-space clip: zooming in reuses it.
        let (mut doc, id) = closed_path(
            [(0., 0.), (1., 0.), (1., 1.), (0., 1.)],
            Vec2::new(300., 300.),
            Vec2::new(1., 1.),
        );
        doc.get_mut(id).unwrap().fill = Some(WHITE);
        let (mut editor, mut painter) = harness(doc);
        editor.sync_layout([800., 600.]);
        editor.camera.zoom = 0.05;
        render_frame(&mut painter, &mut editor, [800., 600.]);
        assert!(
            painter
                .tess_cache
                .get(&id)
                .is_some_and(|(_, _, triangles)| !triangles.is_empty()),
            "zoomed-out clip must not cache empty"
        );
        editor.camera.zoom = 16.;
        editor.camera.origin = Vec2::new(290., 290.);
        render_frame(&mut painter, &mut editor, [800., 600.]);
        assert_eq!(
            coverage(&painter, WHITE, editor.to_screen(Vec2::new(300.4, 300.6))),
            1
        );
    }

    #[test]
    fn fill_survives_beneath_a_translucent_stroke() {
        let mut doc = Document::empty("t");
        let id = add(
            &mut doc,
            "box",
            Kind::Rect,
            Vec2::new(100., 100.),
            Vec2::new(100., 100.),
            Some(WHITE),
        );
        let node = doc.get_mut(id).unwrap();
        node.stroke = Some(Stroke {
            color: [255, 255, 255, 0],
            width: 20.,
        });
        node.opacity = 128;
        let (mut editor, mut painter) = harness(doc);
        render_frame(&mut painter, &mut editor, [800., 600.]);
        let fill: Color = [255, 255, 255, 128];
        // The stroke's outer edge sits half its width outside
        // the rect, so 15px right of it is 5px inside the fill
        // edge, under the stroke band. The y center comes from
        // the fill bounds so canvas offsets cannot drift it.
        let stroke_min_x = painter.flat[0]
            .vertices()
            .iter()
            .filter(|vertex| vertex.color == [255, 255, 255, 0])
            .map(|vertex| vertex.position[0])
            .fold(f32::INFINITY, f32::min);
        let (mut min_y, mut max_y) = (f32::INFINITY, f32::NEG_INFINITY);
        for vertex in painter.flat[0]
            .vertices()
            .iter()
            .filter(|vertex| vertex.color == fill)
        {
            min_y = min_y.min(vertex.position[1]);
            max_y = max_y.max(vertex.position[1]);
        }
        let point = Vec2::new(stroke_min_x + 15., (min_y + max_y) * 0.5);
        assert!(
            coverage(&painter, fill, point) > 0,
            "fill must paint under the stroke band"
        );
    }

    #[test]
    fn culled_shapes_stay_out_of_the_batch() {
        let mut doc = Document::empty("far");
        add(
            &mut doc,
            "far",
            Kind::Rect,
            Vec2::new(100_000., 100_000.),
            Vec2::new(50., 50.),
            Some(WHITE),
        );
        let (mut editor, mut painter) = harness(doc);
        editor.camera = Camera2 {
            origin: Vec2::new(0., 0.),
            zoom: 1.,
        };
        render_frame(&mut painter, &mut editor, [800., 600.]);
        assert_eq!(painter.stats.visible, 0);
        assert_eq!(painter.stats.culled, 1);
    }

    #[cfg(feature = "soft")]
    #[test]
    fn shapes_after_an_image_paint_in_a_later_segment() {
        let mut doc = Document::empty("t");
        add(
            &mut doc,
            "photo",
            Kind::Image,
            Vec2::new(0., 0.),
            Vec2::new(100., 100.),
            Some(WHITE),
        );
        add(
            &mut doc,
            "cover",
            Kind::Rect,
            Vec2::new(10., 10.),
            Vec2::new(50., 50.),
            Some([255, 0, 0, 255]),
        );
        let (mut editor, mut painter) = harness(doc);
        render_textured(&mut painter, &mut editor);
        assert!(!painter.textured[0].vertices().is_empty());
        // The cover rect sits above the image in document order, so
        // its vertices land in the flat segment after textured[0].
        assert!(!has_red(&painter.flat[0]));
        assert!(has_red(&painter.flat[1]));
    }

    #[test]
    fn triangulate_treats_vertices_on_the_ear_diagonal_as_blocking() {
        // CodeRabbit's ring: strict containment emitted overlapping
        // triangles totalling area 5 for a polygon of area 3.
        let points = [
            Vec2::new(0., 0.),
            Vec2::new(2., 0.),
            Vec2::new(2., 2.),
            Vec2::new(1., 1.),
            Vec2::new(0., 2.),
        ];
        let mut batch = Batch::default();
        let mut indices = Vec::new();
        triangulate(&mut batch, &points, &mut indices, WHITE).unwrap();
        let mut area = 0f32;
        for tri in batch.vertices().as_chunks::<3>().0 {
            let (a, b, c) = (tri[0].position, tri[1].position, tri[2].position);
            area += ((b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])).abs() * 0.5;
        }
        assert!((area - 3.).abs() < 1e-6, "area {area}");
    }

    #[cfg(feature = "soft")]
    #[test]
    fn non_drawing_nodes_do_not_advance_the_segment_cursor() {
        let mut doc = Document::empty("t");
        let origin = Vec2::new(0., 0.);
        let size = Vec2::new(100., 100.);
        add(&mut doc, "photo", Kind::Image, origin, size, Some(WHITE));
        for _ in 0..5 {
            add(
                &mut doc,
                "ghost",
                Kind::Text {
                    content: "x".to_string(),
                    size: 2.,
                    align: Align::Left,
                },
                origin,
                size,
                None,
            );
        }
        add(
            &mut doc,
            "cover",
            Kind::Rect,
            origin,
            size,
            Some([255, 0, 0, 255]),
        );
        let (mut editor, mut painter) = harness(doc);
        render_textured(&mut painter, &mut editor);
        assert!(has_red(&painter.flat[1]), "cover must sit in segment 1");
        assert!(!has_red(&painter.flat[5]));
    }

    #[test]
    fn render_scales_vertices_by_buffer_scale() {
        // Same logical layout at scale 1, 1.5 and 2: identical
        // vertex counts, bounds multiplied by the scale, so the
        // chrome keeps its logical size instead of shrinking.
        let mut bounds = Vec::new();
        for scale in [1., 1.5, 2.] {
            let (mut editor, mut painter) = harness(demo_document());
            editor.fit_all([900., 650.]);
            painter
                .render(&mut editor, [900., 650.], scale, None, test_font())
                .unwrap();
            let mut count = 0usize;
            let mut max = [0f32; 2];
            for batch in painter.flat.iter().chain([&painter.ui]) {
                for vertex in batch.vertices() {
                    count += 1;
                    max[0] = max[0].max(vertex.position[0]);
                    max[1] = max[1].max(vertex.position[1]);
                }
            }
            bounds.push((count, max));
        }
        assert_eq!(bounds[0].0, bounds[1].0);
        assert_eq!(bounds[0].0, bounds[2].0);
        for (scale, (_, max)) in [1.5, 2.].iter().zip(&bounds[1..]) {
            assert!(
                (max[0] - bounds[0].1[0] * scale).abs() < 0.01
                    && (max[1] - bounds[0].1[1] * scale).abs() < 0.01,
                "bounds scale by {scale}: {max:?} vs {:?}",
                bounds[0].1
            );
        }
        // The logical window edge is covered at scale 2: chrome
        // reaches the 1800px buffer edge, not the 900px mark.
        assert!(bounds[2].1[0] > 1700., "scale 2 bounds {:?}", bounds[2].1);
    }

    #[test]
    fn stroke_outline_covers_closed_corners() {
        // A 20px stroke on a rect corner at (100,100) must reach
        // the miter point (90,90); per-edge quads left it clear.
        let mut batch = Batch::default();
        let corners = [
            Vec2::new(100., 100.),
            Vec2::new(200., 100.),
            Vec2::new(200., 200.),
            Vec2::new(100., 200.),
        ];
        stroke_outline(&mut batch, &corners, 20., WHITE, true).unwrap();
        assert!(
            batch
                .vertices()
                .iter()
                .any(|v| (v.position[0] - 90.).abs() < 0.01 && (v.position[1] - 90.).abs() < 0.01),
            "no miter vertex at the corner"
        );
    }

    #[test]
    fn sixth_image_run_still_has_a_flat_segment_above_it() {
        let mut cursor = SegmentCursor::default();
        for run in 0..SEGMENTS {
            assert_eq!(cursor.next(false), run);
            assert_eq!(cursor.next(true), run);
        }
        assert_eq!(cursor.next(false), SEGMENTS);
    }
}
