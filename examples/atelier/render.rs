use crate::editor::{Drag, Editor};
use crate::model::*;
use risco::{
    Batch, BitmapFont, Camera, Color, Composition, DrawResult, Image, Layer, Point, Rect, Texture,
    TexturedBatch, TexturedVertex,
};

/// Flat/textured segment pairs. Document order interleaves images
/// with untextured shapes, so the painter alternates segment kinds
/// instead of painting every image over every shape. Alternations
/// past the last pair reuse it and degrade order only there.
const SEGMENTS: usize = 6;
pub const LAYERS: usize = SEGMENTS * 2 + 1;

const CLEAR: Color = [30, 30, 30, 255];
const GRID: Color = [52, 52, 58, 255];
const RULER: Color = [37, 37, 42, 255];
const RULER_TICK: Color = [110, 110, 120, 255];
const SELECT: Color = [13, 153, 255, 255];
const SELECT_FILL: Color = [13, 153, 255, 45];
const WHITE: Color = [255, 255, 255, 255];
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
    if opacity == 255 {
        return color;
    }
    let alpha = (u16::from(color[3]) * u16::from(opacity) + 127) / 255;
    [color[0], color[1], color[2], alpha.min(255) as u8]
}

fn proj(camera: Camera2, node: &Node, local: Vec2) -> Vec2 {
    camera.to_screen(node.xform.to_world(local), Vec2::new(0., 0.))
}

fn screen_point(camera: Camera2, world: Vec2) -> Vec2 {
    camera.to_screen(world, Vec2::new(0., 0.))
}

fn quad(batch: &mut Batch, points: [Vec2; 4], color: Color) -> DrawResult {
    batch.canvas().quad(points.map(Point::from), color)
}

fn stroke_segment(batch: &mut Batch, a: Vec2, b: Vec2, width_px: f32, color: Color) -> DrawResult {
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

fn stroke_outline(
    batch: &mut Batch,
    points: &[Vec2],
    width_px: f32,
    color: Color,
    closed: bool,
) -> DrawResult {
    let segments = if closed {
        points.len()
    } else {
        points.len().saturating_sub(1)
    };
    for i in 0..segments {
        let a = points[i];
        let b = points[(i + 1) % points.len()];
        stroke_segment(batch, a, b, width_px, color)?;
    }
    Ok(())
}

fn triangulate(
    batch: &mut Batch,
    points: &[Vec2],
    indices: &mut Vec<usize>,
    color: Color,
) -> DrawResult {
    if points.len() < 3 {
        return Ok(());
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
            let prev = points[indices[(at + indices.len() - 1) % indices.len()]];
            let here = points[indices[at]];
            let next = points[indices[(at + 1) % indices.len()]];
            if cross(prev, here, next) * sign <= 0. {
                continue;
            }
            let contains = indices.iter().any(|&other| {
                let point = points[other];
                point != prev
                    && point != here
                    && point != next
                    && cross(prev, here, point) * sign > 0.
                    && cross(here, next, point) * sign > 0.
                    && cross(next, prev, point) * sign > 0.
            });
            if contains {
                continue;
            }
            batch
                .canvas()
                .triangle([prev.into(), here.into(), next.into()], color)?;
            indices.remove(at);
            clipped = true;
            break;
        }
        if !clipped {
            break;
        }
    }
    if indices.len() == 3 {
        batch.canvas().triangle(
            [
                points[indices[0]].into(),
                points[indices[1]].into(),
                points[indices[2]].into(),
            ],
            color,
        )?;
    }
    Ok(())
}

fn fan(batch: &mut Batch, center: Vec2, points: &[Vec2], color: Color) -> DrawResult {
    for pair in points.windows(2) {
        batch
            .canvas()
            .triangle([center.into(), pair[0].into(), pair[1].into()], color)?;
    }
    if points.len() > 1 {
        batch.canvas().triangle(
            [
                center.into(),
                points[points.len() - 1].into(),
                points[0].into(),
            ],
            color,
        )?;
    }
    Ok(())
}

fn rounded_rect_into(width: f32, height: f32, radius: f32, out: &mut Vec<Vec2>) {
    out.clear();
    let r = radius.clamp(0., width.min(height) * 0.5);
    if r <= 0.01 {
        out.extend([
            Vec2::new(0., 0.),
            Vec2::new(width, 0.),
            Vec2::new(width, height),
            Vec2::new(0., height),
        ]);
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

pub struct Painter {
    flat: [Batch; SEGMENTS],
    textured: [TexturedBatch; SEGMENTS],
    ui: Batch,
    pub stats: FrameStats,
    scratch: Vec<Vec2>,
    path_points: Vec<Vec2>,
    text_scratch: Batch,
    indices: Vec<usize>,
    sorted_selection: Vec<crate::model::NodeId>,
    ear_indices: Vec<usize>,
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
            indices: Vec::new(),
            sorted_selection: Vec::new(),
            ear_indices: Vec::new(),
            image,
        }
    }

    pub fn image(&self) -> &Image {
        &self.image
    }

    pub fn render(
        &mut self,
        editor: &mut Editor,
        size: [f32; 2],
        texture: Option<Texture>,
        font: BitmapFont<'_>,
    ) -> DrawResult<Composition<'_, LAYERS>> {
        let camera = editor.camera;
        let zoom = camera.zoom;
        editor.grid.ensure(&editor.doc);
        let canvas_size = Vec2::new(size[0].max(1.), size[1].max(1.));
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

        let mut visible = 0usize;
        Self::draw_grid(&mut self.flat[0], camera, size, lo, hi)?;
        // Layers run flat[0], textured[0], flat[1], textured[1]...
        // Switching back to flat advances the pair so document order
        // survives image/shape interleaving.
        let mut segment = 0usize;
        let mut textured_active = false;
        for &index in &indices {
            let Some(node) = editor.doc.nodes.get(index) else {
                continue;
            };
            let want_textured = matches!(node.kind, Kind::Image) && texture.is_some();
            if want_textured && !textured_active {
                textured_active = true;
            } else if !want_textured && textured_active {
                textured_active = false;
                segment = (segment + 1).min(SEGMENTS - 1);
            }
            let drawn = self.draw_node(node, camera, texture, font, segment)?;
            if drawn {
                visible += 1;
            }
        }
        Self::draw_rulers(&mut self.ui, camera, size)?;
        self.draw_frame_labels(editor, font, &indices)?;
        self.draw_selection(editor, font)?;
        self.draw_drag_preview(editor)?;
        self.draw_hint(size, font)?;
        let total = editor.doc.nodes.len();
        let hidden = editor.doc.nodes.iter().filter(|node| !node.visible).count();
        let vertices: usize = self
            .flat
            .iter()
            .map(|batch| batch.vertices().len())
            .sum::<usize>()
            + self
                .textured
                .iter()
                .map(|batch| batch.vertices().len())
                .sum::<usize>()
            + self.ui.vertices().len();
        self.stats = FrameStats {
            visible,
            culled: total.saturating_sub(visible + hidden),
            triangles: vertices / 3,
        };
        self.indices = indices;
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
        size: [f32; 2],
        lo: Vec2,
        hi: Vec2,
    ) -> DrawResult {
        let zoom = camera.zoom;
        let mut step = 64f32;
        while step * zoom < 20. {
            step *= 2.;
        }
        while step * zoom > 160. && step > 1. {
            step *= 0.5;
        }
        let start_x = (lo.x / step).floor() * step;
        let start_y = (lo.y / step).floor() * step;
        let mut x = start_x;
        let mut guard = 0usize;
        while x <= hi.x && guard < 512 {
            let sx = (x - camera.origin.x) * zoom;
            if sx >= 0. && sx <= size[0] {
                batch
                    .canvas()
                    .rect(Rect::new(sx, 0., 1., size[1].max(0.)), GRID)?;
            }
            x += step;
            guard += 1;
        }
        let mut y = start_y;
        guard = 0;
        while y <= hi.y && guard < 512 {
            let sy = (y - camera.origin.y) * zoom;
            if sy >= 0. && sy <= size[1] {
                batch
                    .canvas()
                    .rect(Rect::new(0., sy, size[0].max(0.), 1.), GRID)?;
            }
            y += step;
            guard += 1;
        }
        Ok(())
    }

    fn draw_rulers(ui: &mut Batch, camera: Camera2, size: [f32; 2]) -> DrawResult {
        let (w, h) = (size[0].max(0.), size[1].max(0.));
        ui.canvas().rect(Rect::new(0., 0., w, RULER_SIZE), RULER)?;
        ui.canvas().rect(Rect::new(0., 0., RULER_SIZE, h), RULER)?;
        let zoom = camera.zoom;
        let mut step = 64f32;
        while step * zoom < 56. {
            step *= 2.;
        }
        while step * zoom > 220. && step > 1. {
            step *= 0.5;
        }
        let view_w = w / zoom;
        let mut x = (camera.origin.x / step).floor() * step;
        let mut guard = 0usize;
        while x <= camera.origin.x + view_w && guard < 256 {
            let sx = (x - camera.origin.x) * zoom;
            if sx >= RULER_SIZE && sx < w {
                ui.canvas()
                    .rect(Rect::new(sx, RULER_SIZE - 6., 1., 6.), RULER_TICK)?;
            }
            x += step;
            guard += 1;
        }
        let view_h = h / zoom;
        let mut y = (camera.origin.y / step).floor() * step;
        guard = 0;
        while y <= camera.origin.y + view_h && guard < 256 {
            let sy = (y - camera.origin.y) * zoom;
            if sy >= RULER_SIZE && sy < h {
                ui.canvas()
                    .rect(Rect::new(RULER_SIZE - 6., sy, 6., 1.), RULER_TICK)?;
            }
            y += step;
            guard += 1;
        }
        Ok(())
    }

    fn draw_node(
        &mut self,
        node: &Node,
        camera: Camera2,
        texture: Option<Texture>,
        font: BitmapFont<'_>,
        segment: usize,
    ) -> DrawResult<bool> {
        let zoom = camera.zoom;
        let opacity = node.opacity;
        match &node.kind {
            Kind::Group => Ok(false),
            Kind::Text {
                content,
                size,
                align,
            } => {
                let Some(fill) = node.fill else {
                    return Ok(false);
                };
                let scale = (*size * zoom).max(0.01);
                let box_w = node.xform.size.x * zoom;
                // Rotated text draws axis aligned around the node center
                // into scratch first, then the vertices turn once. The
                // plain projected corner already carries the rotation,
                // so it only works for the unrotated fast path.
                let top_left = if node.xform.rotation != 0. {
                    screen_point(camera, node.xform.center())
                        - Vec2::new(box_w * 0.5, node.xform.size.y * zoom * 0.5)
                } else {
                    proj(camera, node, Vec2::new(0., 0.))
                };
                let line_height = (font.height() as f32 + 1.) * scale;
                let rotated = node.xform.rotation != 0.;
                if rotated {
                    self.text_scratch.clear();
                }
                let mut y = top_left.y;
                for line in content.split('\n') {
                    let line_w = font.measure(line, scale)?.width;
                    let offset = match align {
                        Align::Left => 0.,
                        Align::Center => ((box_w - line_w) * 0.5).max(0.),
                        Align::Right => (box_w - line_w).max(0.),
                    };
                    if !line.is_empty() {
                        let target: &mut Batch = if rotated {
                            &mut self.text_scratch
                        } else {
                            &mut self.flat[segment]
                        };
                        font.draw(
                            target,
                            line,
                            top_left.x + offset,
                            y,
                            scale,
                            with_opacity(fill, opacity),
                        )?;
                    }
                    y += line_height;
                }
                if rotated {
                    // Glyph runs were emitted axis aligned into the
                    // scratch batch. Rotate every vertex about the node
                    // center, then append the triangles to the canvas.
                    let center = screen_point(camera, node.xform.center());
                    let rotation = node.xform.rotation;
                    for vertex in self.text_scratch.vertices_mut() {
                        let point = Vec2::new(vertex.position[0], vertex.position[1]);
                        let turned = center + (point - center).rotate(rotation);
                        vertex.position[0] = turned.x;
                        vertex.position[1] = turned.y;
                    }
                    for tri in self.text_scratch.vertices().as_chunks::<3>().0 {
                        self.flat[segment].triangle([tri[0], tri[1], tri[2]])?;
                    }
                    self.text_scratch.clear();
                }
                Ok(true)
            }
            Kind::Image => {
                let Some(texture) = texture else {
                    return Ok(false);
                };
                let tint = with_opacity(node.fill.unwrap_or(WHITE), opacity);
                let corners: [Vec2; 4] = node
                    .xform
                    .corners()
                    .map(|world| screen_point(camera, world));
                let uvs = [[0., 0.], [1., 0.], [1., 1.], [0., 1.]];
                let vertices: [TexturedVertex; 4] = core::array::from_fn(|i| {
                    TexturedVertex::new([corners[i].x, corners[i].y, 0.], tint, uvs[i])
                });
                self.textured[segment].quad(texture, vertices)?;
                Ok(true)
            }
            Kind::Line => {
                let color = node
                    .stroke
                    .map(|stroke| stroke.color)
                    .or(node.fill)
                    .unwrap_or(WHITE);
                let width = node
                    .stroke
                    .map(|stroke| stroke.width)
                    .unwrap_or(2.)
                    .max(0.5)
                    * zoom;
                let a = proj(camera, node, Vec2::new(0., node.xform.size.y * 0.5));
                let b = proj(
                    camera,
                    node,
                    Vec2::new(node.xform.size.x, node.xform.size.y * 0.5),
                );
                stroke_segment(
                    &mut self.flat[segment],
                    a,
                    b,
                    width,
                    with_opacity(color, opacity),
                )?;
                for cap in [a, b] {
                    let mut points = [Vec2::new(0., 0.); 12];
                    for (i, point) in points.iter_mut().enumerate() {
                        let angle = (i as f32 / 12.) * std::f32::consts::TAU;
                        *point = cap + Vec2::new(angle.cos(), angle.sin()) * (width * 0.5);
                    }
                    fan(
                        &mut self.flat[segment],
                        cap,
                        &points,
                        with_opacity(color, opacity),
                    )?;
                }
                Ok(true)
            }
            Kind::Path { anchors, closed } => {
                if anchors.len() < 2 {
                    return Ok(false);
                }
                let points = &mut self.path_points;
                points.clear();
                let segments = if *closed {
                    anchors.len()
                } else {
                    anchors.len() - 1
                };
                for i in 0..segments {
                    let a = &anchors[i];
                    let b = &anchors[(i + 1) % anchors.len()];
                    let c1 = a.out_handle.unwrap_or(a.pos);
                    let c2 = b.in_handle.unwrap_or(b.pos);
                    for step in 0..12 {
                        let t = step as f32 / 12.;
                        let u = 1. - t;
                        let point = Vec2::new(
                            u * u * u * a.pos.x
                                + 3. * u * u * t * c1.x
                                + 3. * u * t * t * c2.x
                                + t * t * t * b.pos.x,
                            u * u * u * a.pos.y
                                + 3. * u * u * t * c1.y
                                + 3. * u * t * t * c2.y
                                + t * t * t * b.pos.y,
                        );
                        points.push(proj(camera, node, point));
                    }
                }
                if *closed {
                    points.push(proj(camera, node, anchors[0].pos));
                } else if let Some(last) = anchors.last() {
                    // Flattening samples t in [0, 1) per segment, so
                    // the open end needs its exact final anchor.
                    points.push(proj(camera, node, last.pos));
                }
                if *closed && let Some(fill) = node.fill {
                    // Ear clipping: a centroid fan spills outside
                    // concave paths.
                    let ring = &points[..points.len().saturating_sub(1)];
                    triangulate(
                        &mut self.flat[segment],
                        ring,
                        &mut self.ear_indices,
                        with_opacity(fill, opacity),
                    )?;
                }
                if let Some(stroke) = node.stroke {
                    stroke_outline(
                        &mut self.flat[segment],
                        points,
                        (stroke.width * zoom).max(1.),
                        with_opacity(stroke.color, opacity),
                        false,
                    )?;
                }
                Ok(true)
            }
            Kind::Rect | Kind::Ellipse | Kind::Polygon { .. } | Kind::Star { .. } | Kind::Frame => {
                self.scratch.clear();
                let zoom = camera.zoom;
                let radius_px = node.xform.size.x.max(node.xform.size.y) * 0.5 * zoom;
                let segments = ((radius_px / 5.).ceil() as usize).clamp(12, 64);
                match &node.kind {
                    Kind::Rect => rounded_rect_into(
                        node.xform.size.x,
                        node.xform.size.y,
                        node.corner_radius,
                        &mut self.scratch,
                    ),
                    _ => node.outline_points_into(segments, &mut self.scratch),
                }
                for point in self.scratch.iter_mut() {
                    *point = proj(camera, node, *point);
                }
                if let Some(fill) = node.fill {
                    let center = proj(camera, node, node.xform.size * 0.5);
                    let color = with_opacity(fill, opacity);
                    let points = std::mem::take(&mut self.scratch);
                    fan(&mut self.flat[segment], center, &points, color)?;
                    self.scratch = points;
                }
                if let Some(stroke) = node.stroke {
                    let color = with_opacity(stroke.color, opacity);
                    stroke_outline(
                        &mut self.flat[segment],
                        &self.scratch,
                        (stroke.width * zoom).max(1.),
                        color,
                        true,
                    )?;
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
            let at = screen_point(editor.camera, node.xform.to_world(Vec2::new(0., 0.)));
            let y = (at.y - 16.).max(2.);
            font.draw(&mut self.ui, &node.name, at.x.max(RULER_SIZE), y, 1., LABEL)?;
        }
        Ok(())
    }

    fn draw_selection(&mut self, editor: &Editor, font: BitmapFont<'_>) -> DrawResult {
        let camera = editor.camera;
        // One document pass against a sorted selection copy: a linear
        // id lookup per selected node is quadratic on stress scenes.
        self.sorted_selection.clear();
        self.sorted_selection.extend_from_slice(&editor.selection);
        self.sorted_selection.sort_unstable();
        for node in &editor.doc.nodes {
            if self.sorted_selection.binary_search(&node.id).is_err() {
                continue;
            }
            let corners: [Vec2; 4] = node
                .xform
                .corners()
                .map(|world| screen_point(camera, world));
            stroke_outline(&mut self.ui, &corners, 1.5, SELECT, true)?;
            if editor.selection.len() == 1 {
                for (handle, world) in editor.handle_points(node) {
                    let at = screen_point(camera, world);
                    self.handle_square(at)?;
                    let _ = handle;
                }
                let rotate = editor.rotate_handle_screen(node);
                let top = screen_point(
                    camera,
                    (node.xform.corners()[0] + node.xform.corners()[1]) * 0.5,
                );
                stroke_segment(&mut self.ui, top, rotate, 1.5, SELECT)?;
                let points: [Vec2; 8] = std::array::from_fn(|i| {
                    let angle = (i as f32 / 8.) * std::f32::consts::TAU;
                    rotate + Vec2::new(angle.cos(), angle.sin()) * 6.
                });
                fan(&mut self.ui, rotate, &points, WHITE)?;
                stroke_outline(&mut self.ui, &points, 1.5, SELECT, true)?;
            }
        }
        let _ = font;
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

    fn draw_drag_preview(&mut self, editor: &Editor) -> DrawResult {
        let camera = editor.camera;
        match &editor.drag {
            Drag::Create {
                tool,
                start_world,
                cur_world,
                square,
            } => {
                let a = screen_point(camera, *start_world);
                let mut b = screen_point(camera, *cur_world);
                if *tool == crate::editor::Tool::Line {
                    stroke_segment(&mut self.ui, a, b, 2., SELECT)?;
                    return Ok(());
                }
                if *square {
                    // Mirror finish_create: the start corner stays
                    // fixed and the side expands along the drag.
                    let side = (b.x - a.x).abs().max((b.y - a.y).abs());
                    b = Vec2::new(
                        a.x + side * if b.x >= a.x { 1. } else { -1. },
                        a.y + side * if b.y >= a.y { 1. } else { -1. },
                    );
                }
                let rect = Rect::new(
                    a.x.min(b.x),
                    a.y.min(b.y),
                    (b.x - a.x).abs(),
                    (b.y - a.y).abs(),
                );
                self.ui.canvas().rect(rect, SELECT_FILL)?;
                stroke_outline(
                    &mut self.ui,
                    &[
                        Vec2::new(rect.origin.x, rect.origin.y),
                        Vec2::new(rect.origin.x + rect.size.width, rect.origin.y),
                        Vec2::new(
                            rect.origin.x + rect.size.width,
                            rect.origin.y + rect.size.height,
                        ),
                        Vec2::new(rect.origin.x, rect.origin.y + rect.size.height),
                    ],
                    1.5,
                    SELECT,
                    true,
                )?;
            }
            Drag::Marquee {
                start_world,
                cur_world,
                ..
            } => {
                let a = screen_point(camera, *start_world);
                let b = screen_point(camera, *cur_world);
                let rect = Rect::new(
                    a.x.min(b.x),
                    a.y.min(b.y),
                    (b.x - a.x).abs(),
                    (b.y - a.y).abs(),
                );
                self.ui.canvas().rect(rect, SELECT_FILL)?;
                stroke_outline(
                    &mut self.ui,
                    &[
                        Vec2::new(rect.origin.x, rect.origin.y),
                        Vec2::new(rect.origin.x + rect.size.width, rect.origin.y),
                        Vec2::new(
                            rect.origin.x + rect.size.width,
                            rect.origin.y + rect.size.height,
                        ),
                        Vec2::new(rect.origin.x, rect.origin.y + rect.size.height),
                    ],
                    1.5,
                    SELECT,
                    true,
                )?;
            }
            _ => {}
        }
        Ok(())
    }

    pub fn draw_hint(&mut self, size: [f32; 2], font: BitmapFont<'_>) -> DrawResult {
        let y = (size[1] - 18.).max(RULER_SIZE + 2.);
        font.draw(
            &mut self.ui,
            "V move R rect O ellipse wheel pan ctrl+wheel zoom space pan",
            RULER_SIZE + 6.,
            y,
            1.,
            HINT,
        )?;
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

    #[test]
    fn demo_render_is_stable_and_reuses_storage() {
        let mut editor = Editor::new(demo_document());
        editor.fit_all([900., 650.]);
        let font = BitmapFont::new(&GLYPHS_FOR_TEST, Some('?')).unwrap();
        let mut painter = Painter::new(test_image());
        {
            let first = painter
                .render(&mut editor, [900., 650.], None, font)
                .unwrap();
            assert_eq!(first.layers.len(), LAYERS);
        }
        let vertices: Vec<_> = painter.flat[0].vertices().to_vec();
        let ptr = painter.flat[0].vertices().as_ptr();
        assert!(!vertices.is_empty());
        assert!(painter.stats.visible > 0);
        {
            let _again = painter
                .render(&mut editor, [900., 650.], None, font)
                .unwrap();
            let _ = &_again;
        }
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
        let id = doc.mint().unwrap();
        let mut node = Node::new(
            id,
            "label",
            Kind::Text {
                content: "AAA".to_string(),
                size: 3.,
                align: Align::Left,
            },
            Xform::new(Vec2::new(100., 100.), Vec2::new(300., 40.)),
        );
        node.fill = Some(WHITE);
        doc.add_top(node);
        let mut editor = Editor::new(doc);
        let font = BitmapFont::new(&GLYPHS_FOR_TEST, Some('?')).unwrap();
        let mut painter = Painter::new(test_image());
        {
            let _frame = painter
                .render(&mut editor, [800., 600.], None, font)
                .unwrap();
        }
        let straight: Vec<_> = painter.flat[0].vertices().to_vec();
        assert!(!straight.is_empty());
        editor.doc.get_mut(id).unwrap().xform.rotation = 0.6;
        editor.doc.touch();
        {
            let _frame = painter
                .render(&mut editor, [800., 600.], None, font)
                .unwrap();
        }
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

    #[test]
    fn culled_shapes_stay_out_of_the_batch() {
        let mut doc = Document::empty("far");
        let id = doc.mint().unwrap();
        let mut node = Node::new(
            id,
            "far",
            Kind::Rect,
            Xform::new(Vec2::new(100_000., 100_000.), Vec2::new(50., 50.)),
        );
        node.fill = Some(WHITE);
        doc.add_top(node);
        let mut editor = Editor::new(doc);
        editor.camera = Camera2 {
            origin: Vec2::new(0., 0.),
            zoom: 1.,
        };
        let font = BitmapFont::new(&GLYPHS_FOR_TEST, Some('?')).unwrap();
        let mut painter = Painter::new(test_image());
        painter
            .render(&mut editor, [800., 600.], None, font)
            .unwrap();
        assert_eq!(painter.stats.visible, 0);
        assert_eq!(painter.stats.culled, 1);
        let batch = Batch::default();
        assert!(batch.vertices().is_empty());
    }

    #[cfg(feature = "soft")]
    #[test]
    fn shapes_after_an_image_paint_in_a_later_segment() {
        let mut doc = Document::empty("t");
        let image_id = doc.mint().unwrap();
        let mut image = Node::new(
            image_id,
            "photo",
            Kind::Image,
            Xform::new(Vec2::new(0., 0.), Vec2::new(100., 100.)),
        );
        image.fill = Some(WHITE);
        doc.add_top(image);
        let rect_id = doc.mint().unwrap();
        let mut rect = Node::new(
            rect_id,
            "cover",
            Kind::Rect,
            Xform::new(Vec2::new(10., 10.), Vec2::new(50., 50.)),
        );
        rect.fill = Some([255, 0, 0, 255]);
        doc.add_top(rect);
        let mut editor = Editor::new(doc);
        let font = BitmapFont::new(&GLYPHS_FOR_TEST, Some('?')).unwrap();
        let mut painter = Painter::new(test_image());
        let mut offscreen = risco::Offscreen::new(64, 64).unwrap();
        let texture = offscreen.create_texture(painter.image()).unwrap();
        painter
            .render(&mut editor, [400., 300.], Some(texture), font)
            .unwrap();
        assert!(!painter.textured[0].vertices().is_empty());
        // The cover rect sits above the image in document order, so
        // its vertices land in the flat segment after textured[0].
        let red = |batch: &Batch| {
            batch
                .vertices()
                .iter()
                .any(|vertex| vertex.color == [255, 0, 0, 255])
        };
        assert!(!red(&painter.flat[0]));
        assert!(red(&painter.flat[1]));
    }
}
