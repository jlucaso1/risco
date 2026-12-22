use risco::{Color, Point};
use std::collections::BTreeMap;

pub const MIN_SIZE: f32 = 1.0;
pub const GRID_CELL: f32 = 256.0;
/// Live geometry stays inside the range the file parser accepts, so
/// a successful save always reopens with the same geometry.
pub const ORIGIN_LIMIT: f32 = 10_000_000.0;
pub const SIZE_LIMIT: f32 = 10_000_000.0;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vec2 {
    pub x: f32,
    pub y: f32,
}

impl Vec2 {
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }

    pub fn len(self) -> f32 {
        (self.x * self.x + self.y * self.y).sqrt()
    }

    pub fn rotate(self, radians: f32) -> Self {
        let (sin, cos) = radians.sin_cos();
        Self {
            x: cos * self.x - sin * self.y,
            y: sin * self.x + cos * self.y,
        }
    }
}

impl core::ops::Add for Vec2 {
    type Output = Self;
    fn add(self, rhs: Self) -> Self {
        Self {
            x: self.x + rhs.x,
            y: self.y + rhs.y,
        }
    }
}

impl core::ops::Sub for Vec2 {
    type Output = Self;
    fn sub(self, rhs: Self) -> Self {
        Self {
            x: self.x - rhs.x,
            y: self.y - rhs.y,
        }
    }
}

impl core::ops::Neg for Vec2 {
    type Output = Self;
    fn neg(self) -> Self {
        Self {
            x: -self.x,
            y: -self.y,
        }
    }
}

impl core::ops::Mul<f32> for Vec2 {
    type Output = Self;
    fn mul(self, rhs: f32) -> Self {
        Self {
            x: self.x * rhs,
            y: self.y * rhs,
        }
    }
}

impl From<Vec2> for Point {
    fn from(value: Vec2) -> Self {
        Self {
            x: value.x,
            y: value.y,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId(pub std::num::NonZeroU32);

impl NodeId {
    pub fn new(raw: u32) -> Option<Self> {
        std::num::NonZeroU32::new(raw).map(Self)
    }

    pub fn get(self) -> u32 {
        self.0.get()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stroke {
    pub color: Color,
    pub width: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Sides(pub u8);

impl Sides {
    pub const MIN: u8 = 3;
    pub const MAX: u8 = 64;

    pub fn new(value: u8) -> Self {
        Self(value.clamp(Self::MIN, Self::MAX))
    }

    pub fn get(self) -> u8 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Anchor {
    pub pos: Vec2,
    pub in_handle: Option<Vec2>,
    pub out_handle: Option<Vec2>,
}

impl Anchor {
    pub fn plain(pos: Vec2) -> Self {
        Self {
            pos,
            in_handle: None,
            out_handle: None,
        }
    }
}

/// Shape payload. Invalid combinations stay unrepresentable because the
/// payload lives inside the variant that reads it.
#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Rect,
    Ellipse,
    Line,
    Polygon {
        sides: Sides,
    },
    Star {
        points: Sides,
        inner_ratio: f32,
    },
    Path {
        anchors: Vec<Anchor>,
        closed: bool,
    },
    Text {
        content: String,
        size: f32,
        align: Align,
    },
    Image,
    Frame,
    Group,
}

impl Kind {
    pub fn is_container(&self) -> bool {
        matches!(self, Self::Frame | Self::Group)
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Rect => "Rectangle",
            Self::Ellipse => "Ellipse",
            Self::Line => "Line",
            Self::Polygon { .. } => "Polygon",
            Self::Star { .. } => "Star",
            Self::Path { .. } => "Path",
            Self::Text { .. } => "Text",
            Self::Image => "Image",
            Self::Frame => "Frame",
            Self::Group => "Group",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Xform {
    /// Top-left corner before rotation, in document coordinates.
    pub origin: Vec2,
    pub size: Vec2,
    pub rotation: f32,
}

impl Xform {
    pub fn new(origin: Vec2, size: Vec2) -> Self {
        Self {
            origin,
            size: Vec2::new(size.x.max(MIN_SIZE), size.y.max(MIN_SIZE)),
            rotation: 0.,
        }
    }

    pub fn center(self) -> Vec2 {
        self.origin + self.size * 0.5
    }

    pub fn corners(self) -> [Vec2; 4] {
        let c = self.center();
        let half = self.size * 0.5;
        [
            Vec2::new(-half.x, -half.y),
            Vec2::new(half.x, -half.y),
            Vec2::new(half.x, half.y),
            Vec2::new(-half.x, half.y),
        ]
        .map(|offset| c + offset.rotate(self.rotation))
    }

    pub fn aabb(self) -> (Vec2, Vec2) {
        let corners = self.corners();
        let mut lo = corners[0];
        let mut hi = corners[0];
        for corner in corners {
            lo.x = lo.x.min(corner.x);
            lo.y = lo.y.min(corner.y);
            hi.x = hi.x.max(corner.x);
            hi.y = hi.y.max(corner.y);
        }
        (lo, hi)
    }

    pub fn to_world(self, local: Vec2) -> Vec2 {
        self.center() + (local - self.size * 0.5).rotate(self.rotation)
    }

    pub fn to_local(self, world: Vec2) -> Vec2 {
        (world - self.center()).rotate(-self.rotation) + self.size * 0.5
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub id: NodeId,
    pub name: String,
    pub parent: Option<NodeId>,
    pub kind: Kind,
    pub xform: Xform,
    pub fill: Option<Color>,
    pub stroke: Option<Stroke>,
    pub opacity: u8,
    pub corner_radius: f32,
    pub visible: bool,
    pub locked: bool,
}

impl Node {
    pub fn new(id: NodeId, name: impl Into<String>, kind: Kind, xform: Xform) -> Self {
        Self {
            id,
            name: name.into(),
            parent: None,
            kind,
            xform,
            fill: None,
            stroke: None,
            opacity: 255,
            corner_radius: 0.,
            visible: true,
            locked: false,
        }
    }

    pub fn contains(&self, world: Vec2, hit_tol: f32) -> bool {
        if !self.visible || self.locked {
            return false;
        }
        let local = self.xform.to_local(world);
        // Painted strokes extend half their width past the
        // geometry; closed-shape hit tests include that extent
        // plus the picking tolerance, like the line branch.
        let pad = hit_tol + self.stroke.map_or(0., |stroke| stroke.width * 0.5);
        match &self.kind {
            Kind::Ellipse => {
                let rx = self.xform.size.x * 0.5 + pad;
                let ry = self.xform.size.y * 0.5 + pad;
                if rx <= 0. || ry <= 0. {
                    return false;
                }
                let nx = (local.x - self.xform.size.x * 0.5) / rx;
                let ny = (local.y - self.xform.size.y * 0.5) / ry;
                nx * nx + ny * ny <= 1.
            }
            Kind::Line | Kind::Path { .. } => {
                // The painted stroke extends half its width past the
                // centerline; hit testing must cover it too.
                let hit_tol = hit_tol + self.stroke.map_or(0., |stroke| stroke.width * 0.5);
                let points = self.outline_points(24);
                let closed = matches!(&self.kind, Kind::Path { closed: true, .. });
                points
                    .windows(2)
                    .any(|pair| segment_distance(local, pair[0], pair[1]) <= hit_tol)
                    || join_hit(
                        local,
                        &points,
                        self.stroke.map_or(0., |stroke| stroke.width * 0.5),
                        closed,
                    )
                    || closed
                        && points.len() > 2
                        && (segment_distance(local, points[points.len() - 1], points[0]) <= hit_tol
                            || point_in_polygon(local, &points))
            }
            Kind::Polygon { .. } | Kind::Star { .. } => {
                let points = self.outline_points(0);
                point_in_polygon(local, &points)
                    || points
                        .windows(2)
                        .any(|pair| segment_distance(local, pair[0], pair[1]) <= pad)
                    || points.len() > 2
                        && segment_distance(local, points[points.len() - 1], points[0]) <= pad
                    || join_hit(
                        local,
                        &points,
                        self.stroke.map_or(0., |stroke| stroke.width * 0.5),
                        true,
                    )
            }
            Kind::Group => false,
            Kind::Text { content, size, .. } => {
                // Glyphs overflow a shrunken box; hit the rendered
                // extent, matching bounds().
                let mut widest = 0usize;
                let mut lines = 1usize;
                let mut current = 0usize;
                for ch in content.chars() {
                    if ch == '\n' {
                        widest = widest.max(current);
                        current = 0;
                        lines += 1;
                    } else {
                        current += 1;
                    }
                }
                widest = widest.max(current);
                let extent = Vec2::new(
                    (widest as f32 * 6. * size).max(self.xform.size.x),
                    (lines as f32 * 9. * size).max(self.xform.size.y),
                );
                local.x >= -hit_tol
                    && local.y >= -hit_tol
                    && local.x <= extent.x + hit_tol
                    && local.y <= extent.y + hit_tol
            }
            Kind::Rect | Kind::Frame => {
                // Signed distance to the rounded rectangle:
                // transparent corners stay excluded while the
                // painted stroke extent (pad) is included.
                let size = self.xform.size;
                let r = self.corner_radius.clamp(0., size.x.min(size.y) * 0.5);
                let qx = (local.x - size.x * 0.5).abs() - (size.x * 0.5 - r);
                let qy = (local.y - size.y * 0.5).abs() - (size.y * 0.5 - r);
                let outside = Vec2::new(qx.max(0.), qy.max(0.)).len();
                let inside = qx.max(qy).min(0.);
                outside + inside - r <= pad
                    || r <= 0.
                        && join_hit(
                            local,
                            &[
                                Vec2::new(0., 0.),
                                Vec2::new(size.x, 0.),
                                Vec2::new(size.x, size.y),
                                Vec2::new(0., size.y),
                            ],
                            self.stroke.map_or(0., |stroke| stroke.width * 0.5),
                            true,
                        )
            }
            _ => {
                local.x >= 0.
                    && local.y >= 0.
                    && local.x <= self.xform.size.x
                    && local.y <= self.xform.size.y
            }
        }
    }

    /// Bounds covering everything the painter can emit for this node.
    /// Text glyphs overflow a shrunken box, so the grid indexes the
    /// rendered extent: the embedded font advances at most six units
    /// per glyph and nine per line at the node text size.
    pub fn bounds(&self) -> (Vec2, Vec2) {
        let (lo, hi) = self.xform.aabb();
        // Painted strokes extend past the geometry box; the grid and
        // culling must index that extent or thick strokes vanish at
        // cell and viewport edges. Most kinds paint at least one
        // screen pixel wide, which is 1 / MIN_ZOOM document units at
        // the lowest zoom, so the pad covers that minimum too. A
        // line without a stroke still paints its two-unit fallback.
        let min_pad = 0.5 / Camera2::MIN_ZOOM;
        let pad = match (&self.kind, self.stroke) {
            (Kind::Line, None) => 1.,
            (Kind::Line, Some(stroke)) => stroke.width * 0.5,
            // Miter joins reach one full stroke width past a
            // vertex; indexing only half would cull visible tips.
            (_, Some(stroke)) => stroke.width.max(min_pad),
            (_, None) => 0.,
        };
        let (lo, hi) = (lo - Vec2::new(pad, pad), hi + Vec2::new(pad, pad));
        if let Kind::Path { anchors, .. } = &self.kind {
            let mut lo = lo;
            let mut hi = hi;
            for anchor in anchors {
                for local in [Some(anchor.pos), anchor.in_handle, anchor.out_handle]
                    .into_iter()
                    .flatten()
                {
                    let world = self.xform.to_world(local);
                    lo.x = lo.x.min(world.x - pad);
                    lo.y = lo.y.min(world.y - pad);
                    hi.x = hi.x.max(world.x + pad);
                    hi.y = hi.y.max(world.y + pad);
                }
            }
            return (lo, hi);
        }
        let Kind::Text { content, size, .. } = &self.kind else {
            return (lo, hi);
        };
        let mut widest = 0usize;
        let mut lines = 1usize;
        let mut current = 0usize;
        for ch in content.chars() {
            if ch == '\n' {
                widest = widest.max(current);
                current = 0;
                lines += 1;
            } else {
                current += 1;
            }
        }
        widest = widest.max(current);
        let extent = Vec2::new(
            (widest as f32 * 6. * size).max(self.xform.size.x),
            (lines as f32 * 9. * size).max(self.xform.size.y),
        );
        let corners = [
            Vec2::new(0., 0.),
            Vec2::new(extent.x, 0.),
            extent,
            Vec2::new(0., extent.y),
        ]
        .map(|local| self.xform.to_world(local));
        let mut lo = lo;
        let mut hi = hi;
        for corner in corners {
            lo.x = lo.x.min(corner.x);
            lo.y = lo.y.min(corner.y);
            hi.x = hi.x.max(corner.x);
            hi.y = hi.y.max(corner.y);
        }
        (lo, hi)
    }

    /// Boundary points in local coordinates written into `out`, which
    /// keeps its allocation. `segments` only scales the ellipse fan.
    /// Path flattening lives in the renderer.
    pub fn outline_points_into(&self, segments: usize, out: &mut Vec<Vec2>) {
        out.clear();
        let (w, h) = (self.xform.size.x, self.xform.size.y);
        match &self.kind {
            Kind::Ellipse => {
                let count = segments.clamp(12, 72).max(12);
                out.extend((0..count).map(|i| {
                    let angle = (i as f32 / count as f32) * std::f32::consts::TAU;
                    Vec2::new(
                        w * 0.5 + (w * 0.5) * angle.cos(),
                        h * 0.5 + (h * 0.5) * angle.sin(),
                    )
                }));
            }
            Kind::Polygon { sides } => out.extend((0..sides.get()).map(|i| {
                let angle = (i as f32 / sides.get() as f32) * std::f32::consts::TAU
                    - std::f32::consts::FRAC_PI_2;
                Vec2::new(
                    w * 0.5 + (w * 0.5) * angle.cos(),
                    h * 0.5 + (h * 0.5) * angle.sin(),
                )
            })),
            Kind::Star {
                points,
                inner_ratio,
            } => {
                let ratio = inner_ratio.clamp(0.05, 0.95);
                out.extend((0..points.get() * 2).map(|i| {
                    let angle = (i as f32 / (points.get() * 2) as f32) * std::f32::consts::TAU
                        - std::f32::consts::FRAC_PI_2;
                    let radius = if i % 2 == 0 { 1. } else { ratio };
                    Vec2::new(
                        w * 0.5 + (w * 0.5) * radius * angle.cos(),
                        h * 0.5 + (h * 0.5) * radius * angle.sin(),
                    )
                }));
            }
            Kind::Line => out.extend([Vec2::new(0., h * 0.5), Vec2::new(w, h * 0.5)]),
            Kind::Path { anchors, closed } => {
                // Flatten the rendered cubic segments, not the anchor
                // chords, so hit testing follows the visible curve.
                if anchors.len() < 2 {
                    out.extend(anchors.iter().map(|anchor| anchor.pos));
                } else {
                    let count = if *closed {
                        anchors.len()
                    } else {
                        anchors.len() - 1
                    };
                    for i in 0..count {
                        let a = &anchors[i];
                        let b = &anchors[(i + 1) % anchors.len()];
                        let c1 = a.out_handle.unwrap_or(a.pos);
                        let c2 = b.in_handle.unwrap_or(b.pos);
                        for step in 0..12 {
                            let t = step as f32 / 12.;
                            let u = 1. - t;
                            out.push(Vec2::new(
                                u * u * u * a.pos.x
                                    + 3. * u * u * t * c1.x
                                    + 3. * u * t * t * c2.x
                                    + t * t * t * b.pos.x,
                                u * u * u * a.pos.y
                                    + 3. * u * u * t * c1.y
                                    + 3. * u * t * t * c2.y
                                    + t * t * t * b.pos.y,
                            ));
                        }
                    }
                    if !closed {
                        out.push(anchors[anchors.len() - 1].pos);
                    }
                }
            }
            Kind::Rect | Kind::Text { .. } | Kind::Image | Kind::Frame | Kind::Group => {
                out.extend([
                    Vec2::new(0., 0.),
                    Vec2::new(w, 0.),
                    Vec2::new(w, h),
                    Vec2::new(0., h),
                ]);
            }
        }
    }

    /// Allocating wrapper over [`Self::outline_points_into`] for hit
    /// tests and one-off callers. Steady rendering uses the into form.
    pub fn outline_points(&self, segments: usize) -> Vec<Vec2> {
        let mut out = Vec::new();
        self.outline_points_into(segments, &mut out);
        out
    }
}

/// Whether `p` lies in a painted miter join triangle at any
/// vertex of the ring, mirroring the renderer's stroke_outline
/// offsets (miter clamped to one full stroke width). Edge-distance
/// tests alone miss the join tip past half the stroke width.
pub fn join_hit(p: Vec2, points: &[Vec2], half: f32, closed: bool) -> bool {
    if points.len() < 2 || half <= 0. {
        return false;
    }
    let dir = |from: Vec2, to: Vec2| -> Option<Vec2> {
        let delta = to - from;
        let len = delta.len();
        (len > 0. && len.is_finite()).then(|| delta * (1. / len))
    };
    let in_triangle = |a: Vec2, b: Vec2, c: Vec2| {
        let cross = |u: Vec2, v: Vec2| u.x * v.y - u.y * v.x;
        let (d1, d2, d3) = (
            cross(b - a, p - a),
            cross(c - b, p - b),
            cross(a - c, p - c),
        );
        (d1 >= 0. && d2 >= 0. && d3 >= 0.) || (d1 <= 0. && d2 <= 0. && d3 <= 0.)
    };
    for index in 0..points.len() {
        let point = points[index];
        let prev = if index > 0 {
            dir(points[index - 1], point)
        } else if closed {
            dir(points[points.len() - 1], point)
        } else {
            None
        };
        let next = if index + 1 < points.len() {
            dir(point, points[index + 1])
        } else if closed {
            dir(point, points[0])
        } else {
            None
        };
        let (Some(prev), Some(next)) = (prev, next) else {
            continue;
        };
        let normal = |d: Vec2| Vec2::new(-d.y, d.x);
        let (np, nn) = (normal(prev), normal(next));
        for sign in [1., -1.] {
            let miter = (np + nn) * sign;
            let len = miter.len();
            if len <= 0.001 {
                continue;
            }
            let miter = miter * (1. / len);
            let dot = (miter.x * nn.x + miter.y * nn.y) * sign;
            let scale = (half / dot.max(0.25)).min(half * 2.);
            let tip = point + miter * scale;
            if in_triangle(point, tip, point + np * (half * sign))
                || in_triangle(point, tip, point + nn * (half * sign))
            {
                return true;
            }
        }
    }
    false
}

pub fn segment_distance(p: Vec2, a: Vec2, b: Vec2) -> f32 {
    let ab = b - a;
    let len2 = ab.x * ab.x + ab.y * ab.y;
    if len2 <= 0. {
        return (p - a).len();
    }
    let t = ((p - a).x * ab.x + (p - a).y * ab.y) / len2;
    let closest = a + ab * t.clamp(0., 1.);
    (p - closest).len()
}

pub fn point_in_polygon(p: Vec2, polygon: &[Vec2]) -> bool {
    let mut inside = false;
    if polygon.len() < 3 {
        return false;
    }
    let mut j = polygon.len() - 1;
    for i in 0..polygon.len() {
        let (a, b) = (polygon[i], polygon[j]);
        if (a.y > p.y) != (b.y > p.y) {
            let x = a.x + (p.y - a.y) * (b.x - a.x) / (b.y - a.y);
            if p.x < x {
                inside = !inside;
            }
        }
        j = i;
    }
    inside
}

#[derive(Clone, Debug, PartialEq)]
pub struct Document {
    pub name: String,
    /// Flat draw order. Children follow their parent contiguously, so a
    /// subtree is one slice and draw order is slice order.
    pub nodes: Vec<Node>,
    pub next_id: u32,
    pub version: u64,
}

impl Document {
    pub fn empty(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            nodes: Vec::new(),
            next_id: 1,
            version: 1,
        }
    }

    pub fn touch(&mut self) {
        self.version = self.version.wrapping_add(1).max(1);
    }

    pub fn mint(&mut self) -> Option<NodeId> {
        let id = NodeId::new(self.next_id)?;
        self.next_id = self.next_id.checked_add(1)?;
        Some(id)
    }

    pub fn index(&self, id: NodeId) -> Option<usize> {
        self.nodes.iter().position(|node| node.id == id)
    }

    pub fn get(&self, id: NodeId) -> Option<&Node> {
        self.nodes.iter().find(|node| node.id == id)
    }

    pub fn get_mut(&mut self, id: NodeId) -> Option<&mut Node> {
        self.nodes.iter_mut().find(|node| node.id == id)
    }

    /// Subtree spans for the given sorted ids in one ancestor-stack
    /// traversal. Resolving each boundary through depth() searched
    /// the document for every ancestor of every descendant, which
    /// is quadratic for a late container with many children.
    pub fn subtree_spans(&self, sorted_ids: &[NodeId]) -> Vec<(usize, usize)> {
        let mut spans = Vec::new();
        let mut stack: Vec<(NodeId, Option<usize>)> = Vec::new();
        for (index, node) in self.nodes.iter().enumerate() {
            while stack.last().is_some_and(|(id, _)| Some(*id) != node.parent) {
                if let Some((_, Some(start))) = stack.pop() {
                    spans.push((start, index));
                }
            }
            let selected = sorted_ids.binary_search(&node.id).is_ok();
            stack.push((node.id, selected.then_some(index)));
        }
        while let Some((_, start)) = stack.pop() {
            if let Some(start) = start {
                spans.push((start, self.nodes.len()));
            }
        }
        spans.sort_unstable();
        spans
    }

    /// Slice holding `index` and its descendants in draw order.
    pub fn subtree_range(&self, index: usize) -> (usize, usize) {
        let id = self.nodes[index].id;
        self.subtree_spans(&[id])
            .into_iter()
            .next()
            .unwrap_or((index, index + 1))
    }

    #[cfg(test)]
    pub fn descendants(&self, id: NodeId) -> Vec<NodeId> {
        match self.index(id) {
            Some(index) => {
                let (start, end) = self.subtree_range(index);
                self.nodes[start + 1..end]
                    .iter()
                    .map(|node| node.id)
                    .collect()
            }
            None => Vec::new(),
        }
    }

    pub fn add_top(&mut self, mut node: Node) -> NodeId {
        node.parent = None;
        let id = node.id;
        self.nodes.push(node);
        self.touch();
        id
    }

    pub fn add_child(&mut self, parent: NodeId, mut node: Node) -> Option<NodeId> {
        let parent_index = self.index(parent)?;
        if !self.nodes[parent_index].kind.is_container() {
            return None;
        }
        node.parent = Some(parent);
        let id = node.id;
        let (_, end) = self.subtree_range(parent_index);
        self.nodes.insert(end, node);
        self.touch();
        Some(id)
    }

    pub fn remove_many(&mut self, ids: &[NodeId]) {
        if ids.is_empty() {
            return;
        }
        // One pass: draining each subtree shifts the tail every
        // time, which is quadratic when deleting a large selection.
        let mut sorted: Vec<NodeId> = ids.to_vec();
        sorted.sort_unstable();
        let mut stack: Vec<NodeId> = Vec::new();
        let mut covered_depth: Option<usize> = None;
        let mut removed = false;
        self.nodes.retain(|node| {
            while stack.last().copied() != node.parent {
                if stack.pop().is_none() {
                    break;
                }
            }
            let depth = stack.len();
            if covered_depth.is_some_and(|root| depth <= root) {
                covered_depth = None;
            }
            if covered_depth.is_none() && sorted.binary_search(&node.id).is_ok() {
                covered_depth = Some(depth);
            }
            stack.push(node.id);
            let keep = covered_depth.is_none();
            removed |= !keep;
            keep
        });
        if removed {
            self.touch();
        }
    }

    /// Union of every node bounds in one pass over the slice.
    /// Union of painted bounds (strokes, text overflow) over
    /// effectively visible nodes, for fit-to-view: transform
    /// boxes alone crop artwork that extends past them.
    pub fn union_all_aabb(&self) -> Option<(Vec2, Vec2)> {
        let visible = self.effective_visible();
        let mut lo: Option<Vec2> = None;
        let mut hi: Option<Vec2> = None;
        for (node, shown) in self.nodes.iter().zip(&visible) {
            if !shown || matches!(node.kind, Kind::Group) {
                continue;
            }
            let (node_lo, node_hi) = node.bounds();
            lo = Some(match lo {
                Some(current) => Vec2::new(current.x.min(node_lo.x), current.y.min(node_lo.y)),
                None => node_lo,
            });
            hi = Some(match hi {
                Some(current) => Vec2::new(current.x.max(node_hi.x), current.y.max(node_hi.y)),
                None => node_hi,
            });
        }
        match (lo, hi) {
            (Some(lo), Some(hi)) => Some((lo, hi)),
            _ => None,
        }
    }

    /// Per-node effective visibility: a node is hidden when it or
    /// any ancestor is invisible, matching the spatial grid, the
    /// painter and SVG export. One traversal over the contiguous
    /// subtree layout.
    pub fn effective_visible(&self) -> Vec<bool> {
        let mut out = Vec::with_capacity(self.nodes.len());
        let mut stack: Vec<(NodeId, bool)> = Vec::new();
        for node in &self.nodes {
            while stack.last().is_some_and(|(id, _)| Some(*id) != node.parent) {
                stack.pop();
            }
            let hidden = stack.last().is_some_and(|(_, hidden)| *hidden) || !node.visible;
            stack.push((node.id, hidden));
            out.push(!hidden);
        }
        out
    }

    /// Wrap nodes that share a parent in a new group inserted at the
    /// first selected position. Returns the group id. The caller picks
    /// the group bounds and rotation.
    pub fn group_nodes(&mut self, ids: &[NodeId], group: Node) -> Option<NodeId> {
        if ids.len() < 2 || !group.kind.is_container() {
            return None;
        }
        // Resolve the selected roots in one scan: repeated linear
        // get/index/contains per root is quadratic on stress
        // documents. Sorted ids give binary-search membership.
        let mut sorted: Vec<NodeId> = ids.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        let mut roots: Vec<usize> = Vec::with_capacity(sorted.len());
        for (index, node) in self.nodes.iter().enumerate() {
            if sorted.binary_search(&node.id).is_ok() {
                roots.push(index);
            }
        }
        if roots.len() != sorted.len() {
            return None;
        }
        let parent = self.nodes[roots[0]].parent;
        if roots
            .iter()
            .any(|&index| self.nodes[index].parent != parent)
        {
            return None;
        }
        // Complete subtrees move, not just the roots. Collecting only
        // roots would leave descendants behind and break the
        // contiguous subtree invariant.
        let mut moving: Vec<usize> = Vec::new();
        for (start, end) in self.subtree_spans(&sorted) {
            moving.extend(start..end);
        }
        moving.sort_unstable();
        moving.dedup();
        let group_id = group.id;
        let mut group = group;
        group.parent = parent;
        let mut out: Vec<Node> = Vec::with_capacity(self.nodes.len() + 1);
        let mut kids: Vec<Node> = Vec::new();
        let mut placed = false;
        for (position, mut node) in std::mem::take(&mut self.nodes).into_iter().enumerate() {
            if moving.binary_search(&position).is_ok() {
                if !placed {
                    out.push(group.clone());
                    placed = true;
                }
                if sorted.binary_search(&node.id).is_ok() {
                    node.parent = Some(group_id);
                }
                kids.push(node);
            } else {
                out.push(node);
            }
        }
        let at = out.iter().position(|node| node.id == group_id)? + 1;
        // One splice memmove, not one insert (suffix shift) per kid.
        out.splice(at..at, kids);
        self.nodes = out;
        self.touch();
        Some(group_id)
    }

    /// Dissolve many groups in one traversal. Per-group ungroup
    /// searches, rescans subtree spans and shifts the node vector
    /// each time, which is quadratic for bulk ungrouping. Children
    /// of dissolved groups reparent to the nearest surviving
    /// ancestor; returns surviving direct children in order.
    pub fn ungroup_many(&mut self, ids: &[NodeId]) -> Vec<NodeId> {
        let mut sorted = ids.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        let mut children = Vec::new();
        let mut out: Vec<Node> = Vec::with_capacity(self.nodes.len());
        // (id, effective parent for its children, dissolved)
        let mut stack: Vec<(NodeId, Option<NodeId>, bool)> = Vec::new();
        let mut dissolved_any = false;
        for mut node in std::mem::take(&mut self.nodes) {
            while stack
                .last()
                .is_some_and(|(id, _, _)| Some(*id) != node.parent)
            {
                stack.pop();
            }
            let (parent_effective, parent_dissolved) = match stack.last() {
                Some((_, effective, dissolved)) => (*effective, *dissolved),
                None => (None, false),
            };
            let dissolved =
                sorted.binary_search(&node.id).is_ok() && matches!(node.kind, Kind::Group);
            let child_effective = if dissolved {
                dissolved_any = true;
                parent_effective
            } else {
                Some(node.id)
            };
            stack.push((node.id, child_effective, dissolved));
            if dissolved {
                continue;
            }
            if parent_dissolved {
                children.push(node.id);
            }
            node.parent = parent_effective;
            out.push(node);
        }
        self.nodes = out;
        if dissolved_any {
            self.touch();
        }
        children
    }

    /// Union of the axis aligned bounds of the given nodes.
    pub fn union_aabb(&self, ids: &[NodeId]) -> Option<(Vec2, Vec2)> {
        let mut sorted: Vec<NodeId> = ids.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        let mut lo: Option<Vec2> = None;
        let mut hi: Option<Vec2> = None;
        for node in &self.nodes {
            if sorted.binary_search(&node.id).is_err() {
                continue;
            }
            let (node_lo, node_hi) = node.xform.aabb();
            lo = Some(match lo {
                Some(current) => Vec2::new(current.x.min(node_lo.x), current.y.min(node_lo.y)),
                None => node_lo,
            });
            hi = Some(match hi {
                Some(current) => Vec2::new(current.x.max(node_hi.x), current.y.max(node_hi.y)),
                None => node_hi,
            });
        }
        match (lo, hi) {
            (Some(lo), Some(hi)) => Some((lo, hi)),
            _ => None,
        }
    }
}

/// Uniform grid over live node indices. Rebuilt only when the document
/// version moves, so steady pan and zoom pay no indexing cost.
#[derive(Default)]
pub struct SpatialGrid {
    cells: BTreeMap<(i32, i32), Vec<usize>>,
    /// Nodes whose bounds cover too many cells to index one by one.
    /// They join every query and the caller's exact test filters
    /// them, so oversized geometry cannot exhaust memory here.
    overflow: Vec<usize>,
    stack: Vec<(NodeId, bool)>,
    built_version: u64,
}

impl SpatialGrid {
    pub fn ensure(&mut self, doc: &Document) {
        if self.built_version == doc.version {
            return;
        }
        // Keep cell storage: dragging touches the version on every
        // motion event, and dropping every cell vector would
        // reallocate the whole index each time. Retained storage
        // is bounded after the rebuild below by pruning empty
        // cells, never by discarding active ones.
        for cell in self.cells.values_mut() {
            cell.clear();
        }
        self.overflow.clear();
        // Container visibility hides the whole subtree from render
        // culling and hit testing alike. The ancestor stack is
        // retained scratch: rebuilding on every drag motion must not
        // allocate it again.
        self.stack.clear();
        for (index, node) in doc.nodes.iter().enumerate() {
            while self
                .stack
                .last()
                .is_some_and(|(id, _)| Some(*id) != node.parent)
            {
                self.stack.pop();
            }
            let ancestor_hidden = self.stack.last().is_some_and(|(_, hidden)| *hidden);
            self.stack.push((node.id, ancestor_hidden || !node.visible));
            if ancestor_hidden || !node.visible || matches!(node.kind, Kind::Group) {
                continue;
            }
            let (lo, hi) = node.bounds();
            let (x0, y0) = cell_of(lo);
            let (x1, y1) = cell_of(hi);
            let span_x = i64::from(x1) - i64::from(x0) + 1;
            let span_y = i64::from(y1) - i64::from(y0) + 1;
            if span_x > 512 || span_y > 512 || span_x * span_y > 16_384 {
                self.overflow.push(index);
                continue;
            }
            for cy in y0..=y1 {
                for cx in x0..=x1 {
                    self.cells.entry((cx, cy)).or_default().push(index);
                }
            }
        }
        if self.cells.len() > 8192 {
            // Bound retained storage without sacrificing reuse:
            // keep every active cell plus a small spare pool, drop
            // the rest of the empty cells a formerly larger
            // document left behind.
            let mut spare = 0usize;
            self.cells.retain(|_, cell| {
                if !cell.is_empty() {
                    return true;
                }
                spare += 1;
                spare <= 1024
            });
        }
        self.built_version = doc.version;
    }

    pub fn query_rect(&self, lo: Vec2, hi: Vec2, out: &mut Vec<usize>) {
        out.clear();
        let (x0, y0) = cell_of(lo);
        let (x1, y1) = cell_of(hi);
        // A query spanning the whole map (fit-all marquee over a
        // huge document) must not walk billions of empty cells:
        // past a bounded span, scan the populated cells instead.
        let span_x = i64::from(x1) - i64::from(x0) + 1;
        let span_y = i64::from(y1) - i64::from(y0) + 1;
        if span_x > 1024 || span_y > 1024 || span_x * span_y > 262_144 {
            for ((cx, cy), cell) in &self.cells {
                if *cx >= x0 && *cx <= x1 && *cy >= y0 && *cy <= y1 {
                    out.extend_from_slice(cell);
                }
            }
        } else {
            for cy in y0..=y1 {
                for cx in x0..=x1 {
                    if let Some(cell) = self.cells.get(&(cx, cy)) {
                        out.extend_from_slice(cell);
                    }
                }
            }
        }
        out.extend_from_slice(&self.overflow);
        out.sort_unstable();
        out.dedup();
    }
}

pub fn cell_of(world: Vec2) -> (i32, i32) {
    (
        (world.x / GRID_CELL).floor() as i32,
        (world.y / GRID_CELL).floor() as i32,
    )
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera2 {
    /// Document point shown at the canvas origin.
    pub origin: Vec2,
    pub zoom: f32,
}

impl Default for Camera2 {
    fn default() -> Self {
        Self {
            origin: Vec2::new(0., 0.),
            zoom: 1.,
        }
    }
}

impl Camera2 {
    pub const MIN_ZOOM: f32 = 0.05;
    pub const MAX_ZOOM: f32 = 16.;

    pub fn to_world(self, screen: Vec2, canvas_origin: Vec2) -> Vec2 {
        Vec2::new(
            (screen.x - canvas_origin.x) / self.zoom + self.origin.x,
            (screen.y - canvas_origin.y) / self.zoom + self.origin.y,
        )
    }

    pub fn to_screen(self, world: Vec2, canvas_origin: Vec2) -> Vec2 {
        Vec2::new(
            (world.x - self.origin.x) * self.zoom + canvas_origin.x,
            (world.y - self.origin.y) * self.zoom + canvas_origin.y,
        )
    }

    pub fn clamp_zoom(&mut self) {
        if self.zoom.is_finite() {
            self.zoom = self.zoom.clamp(Self::MIN_ZOOM, Self::MAX_ZOOM);
        } else {
            self.zoom = 1.;
        }
        if !self.origin.x.is_finite() {
            self.origin.x = 0.;
        }
        if !self.origin.y.is_finite() {
            self.origin.y = 0.;
        }
    }

    /// Zoom while the document point under `screen` stays under `screen`.
    pub fn zoom_at(&mut self, screen: Vec2, canvas_origin: Vec2, canvas_size: Vec2, factor: f32) {
        if !factor.is_finite() || factor <= 0. || canvas_size.x <= 0. || canvas_size.y <= 0. {
            return;
        }
        let anchor = self.to_world(screen, canvas_origin);
        self.zoom = (self.zoom * factor).clamp(Self::MIN_ZOOM, Self::MAX_ZOOM);
        let offset = screen - canvas_origin;
        self.origin = Vec2::new(
            anchor.x - offset.x / self.zoom,
            anchor.y - offset.y / self.zoom,
        );
        self.clamp_zoom();
    }

    pub fn fit(&mut self, lo: Vec2, hi: Vec2, canvas_size: Vec2) {
        let size = Vec2::new((hi.x - lo.x).max(1.), (hi.y - lo.y).max(1.));
        if canvas_size.x <= 0. || canvas_size.y <= 0. {
            return;
        }
        let zoom = (canvas_size.x / size.x).min(canvas_size.y / size.y) * 0.92;
        self.zoom = zoom.clamp(Self::MIN_ZOOM, Self::MAX_ZOOM);
        let center = Vec2::new((lo.x + hi.x) * 0.5, (lo.y + hi.y) * 0.5);
        self.origin = Vec2::new(
            center.x - (canvas_size.x * 0.5) / self.zoom,
            center.y - (canvas_size.y * 0.5) / self.zoom,
        );
        self.clamp_zoom();
    }
}

const DEMO_FILL: [Color; 6] = [
    [87, 248, 206, 255],
    [37, 168, 229, 255],
    [255, 193, 109, 255],
    [255, 134, 120, 255],
    [163, 126, 248, 255],
    [238, 245, 255, 255],
];

fn top(
    doc: &mut Document,
    name: &str,
    kind: Kind,
    origin: Vec2,
    size: Vec2,
    fill: Color,
) -> NodeId {
    let id = doc.mint().expect("demo node ids fit u32");
    let mut node = Node::new(id, name, kind, Xform::new(origin, size));
    node.fill = Some(fill);
    doc.add_top(node);
    id
}

fn child(
    doc: &mut Document,
    parent: NodeId,
    name: &str,
    kind: Kind,
    origin: Vec2,
    size: Vec2,
    fill: Color,
) -> NodeId {
    let id = doc.mint().expect("demo node ids fit u32");
    let mut node = Node::new(id, name, kind, Xform::new(origin, size));
    node.fill = Some(fill);
    doc.add_child(parent, node)
        .expect("demo parent is a container");
    id
}

/// Rich starter scene. Two frames with shapes, text, a star, a line and a
/// free path inside, plus one shape outside any frame.
pub fn demo_document() -> Document {
    let mut doc = Document::empty("Atelier demo");
    let white = [255, 255, 255, 255];
    let ink = [24, 24, 28, 255];

    let home = {
        let id = doc.mint().expect("demo node ids fit u32");
        let mut node = Node::new(
            id,
            "Home",
            Kind::Frame,
            Xform::new(Vec2::new(0., 0.), Vec2::new(1100., 760.)),
        );
        node.fill = Some(white);
        node.stroke = Some(Stroke {
            color: [160, 160, 165, 255],
            width: 1.,
        });
        doc.add_top(node);
        id
    };
    let hero = child(
        &mut doc,
        home,
        "Hero",
        Kind::Rect,
        Vec2::new(64., 120.),
        Vec2::new(560., 300.),
        DEMO_FILL[1],
    );
    if let Some(node) = doc.get_mut(hero) {
        node.corner_radius = 24.;
    }
    let sun = child(
        &mut doc,
        home,
        "Sun",
        Kind::Ellipse,
        Vec2::new(690., 130.),
        Vec2::new(180., 180.),
        DEMO_FILL[2],
    );
    let _ = sun;
    child(
        &mut doc,
        home,
        "Title",
        Kind::Text {
            content: "Atelier demo".to_string(),
            size: 4.,
            align: Align::Center,
        },
        Vec2::new(64., 56.),
        Vec2::new(420., 44.),
        ink,
    );
    child(
        &mut doc,
        home,
        "Body",
        Kind::Text {
            content: "Pan, zoom, drag shapes.\nHandles resize, top knob rotates.".to_string(),
            size: 2.,
            align: Align::Right,
        },
        Vec2::new(64., 452.),
        Vec2::new(560., 80.),
        [70, 70, 78, 255],
    );
    let star = child(
        &mut doc,
        home,
        "Star",
        Kind::Star {
            points: Sides::new(5),
            inner_ratio: 0.45,
        },
        Vec2::new(740., 400.),
        Vec2::new(150., 150.),
        DEMO_FILL[4],
    );
    if let Some(node) = doc.get_mut(star) {
        node.xform.rotation = 0.18;
    }
    let card = child(
        &mut doc,
        home,
        "Card",
        Kind::Rect,
        Vec2::new(64., 560.),
        Vec2::new(300., 140.),
        DEMO_FILL[0],
    );
    if let Some(node) = doc.get_mut(card) {
        node.corner_radius = 16.;
        node.stroke = Some(Stroke {
            color: ink,
            width: 3.,
        });
    }
    let rule = child(
        &mut doc,
        home,
        "Rule",
        Kind::Line,
        Vec2::new(420., 620.),
        Vec2::new(520., 4.),
        DEMO_FILL[3],
    );
    if let Some(node) = doc.get_mut(rule) {
        node.fill = None;
        node.stroke = Some(Stroke {
            color: DEMO_FILL[3],
            width: 4.,
        });
    }
    let anchors = [
        (60., 140.),
        (210., 30.),
        (330., 90.),
        (300., 220.),
        (130., 240.),
    ]
    .iter()
    .map(|(x, y)| Anchor::plain(Vec2::new(*x, *y)))
    .collect();
    let blob = child(
        &mut doc,
        home,
        "Blob path",
        Kind::Path {
            anchors,
            closed: true,
        },
        Vec2::new(700., 560.),
        Vec2::new(390., 270.),
        [52, 204, 168, 255],
    );
    if let Some(node) = doc.get_mut(blob) {
        node.stroke = Some(Stroke {
            color: ink,
            width: 3.,
        });
    }

    let board = {
        let id = doc.mint().expect("demo node ids fit u32");
        let mut node = Node::new(
            id,
            "Board",
            Kind::Frame,
            Xform::new(Vec2::new(1250., 0.), Vec2::new(700., 760.)),
        );
        node.fill = Some([30, 30, 36, 255]);
        doc.add_top(node);
        id
    };
    child(
        &mut doc,
        board,
        "Hexagon",
        Kind::Polygon {
            sides: Sides::new(6),
        },
        Vec2::new(1420., 120.),
        Vec2::new(220., 220.),
        DEMO_FILL[3],
    );
    child(
        &mut doc,
        board,
        "Dot",
        Kind::Ellipse,
        Vec2::new(1700., 420.),
        Vec2::new(120., 120.),
        DEMO_FILL[5],
    );

    child(
        &mut doc,
        board,
        "Photo",
        Kind::Image,
        Vec2::new(1420., 420.),
        Vec2::new(200., 150.),
        [255, 255, 255, 255],
    );
    let group = {
        let id = doc.mint().expect("demo node ids fit u32");
        let node = Node::new(
            id,
            "Pair",
            Kind::Group,
            Xform::new(Vec2::new(430., 700.), Vec2::new(150., 50.)),
        );
        doc.add_child(home, node).expect("group joins Home");
        id
    };
    child(
        &mut doc,
        group,
        "Pair A",
        Kind::Rect,
        Vec2::new(430., 700.),
        Vec2::new(70., 50.),
        DEMO_FILL[5],
    );
    child(
        &mut doc,
        group,
        "Pair B",
        Kind::Rect,
        Vec2::new(510., 700.),
        Vec2::new(70., 50.),
        DEMO_FILL[1],
    );

    let loose = top(
        &mut doc,
        "Loose",
        Kind::Rect,
        Vec2::new(1150., 820.),
        Vec2::new(180., 110.),
        DEMO_FILL[2],
    );
    if let Some(node) = doc.get_mut(loose) {
        node.xform.rotation = -0.12;
    }
    doc.touch();
    doc
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node<'a>(doc: &'a Document, name: &str) -> &'a Node {
        doc.nodes
            .iter()
            .find(|n| n.name == name)
            .expect("named node")
    }

    #[test]
    fn camera_round_trips_and_zoom_anchors_the_pointer() {
        let camera = Camera2 {
            origin: Vec2::new(120., -40.),
            zoom: 1.7,
        };
        let origin = Vec2::new(300., 200.);
        let screen = Vec2::new(513., 377.);
        let world = camera.to_world(screen, origin);
        assert_eq!(camera.to_screen(world, origin), screen);
        let mut zoomed = camera;
        zoomed.zoom_at(screen, origin, Vec2::new(900., 700.), 2.);
        assert!((zoomed.zoom - 3.4).abs() < 1e-6);
        let back = zoomed.to_world(screen, origin);
        assert!((back.x - world.x).abs() < 1e-3 && (back.y - world.y).abs() < 1e-3);
    }

    #[test]
    fn demo_document_subtrees_are_contiguous_and_parents_exist() {
        let doc = demo_document();
        let mut ids = std::collections::BTreeSet::new();
        for node in &doc.nodes {
            assert!(ids.insert(node.id.0.get()), "duplicate id");
            if let Some(parent) = node.parent {
                assert!(doc.index(parent).is_some(), "missing parent");
            }
        }
        for (index, node) in doc.nodes.iter().enumerate() {
            if node.kind.is_container() {
                let (start, end) = doc.subtree_range(index);
                assert_eq!(start, index);
                for child in &doc.nodes[start + 1..end] {
                    let mut ancestor = child.parent;
                    let mut found = false;
                    while let Some(id) = ancestor {
                        if id == node.id {
                            found = true;
                            break;
                        }
                        ancestor = doc.index(id).and_then(|at| doc.nodes[at].parent);
                    }
                    assert!(found, "child outside subtree");
                }
            }
        }
        assert!(node(&doc, "Hero").parent.is_some());
        assert!(node(&doc, "Loose").parent.is_none());
    }

    #[test]
    fn hit_testing_respects_topmost_ellipse_and_rotation() {
        let mut doc = Document::empty("t");
        let base = {
            let id = doc.mint().unwrap();
            let mut node = Node::new(
                id,
                "base",
                Kind::Rect,
                Xform::new(Vec2::new(0., 0.), Vec2::new(100., 100.)),
            );
            node.fill = Some([1, 1, 1, 255]);
            doc.add_top(node);
            id
        };
        let top = {
            let id = doc.mint().unwrap();
            let mut node = Node::new(
                id,
                "top",
                Kind::Ellipse,
                Xform::new(Vec2::new(25., 25.), Vec2::new(50., 50.)),
            );
            node.fill = Some([2, 2, 2, 255]);
            doc.add_top(node);
            id
        };
        let mut grid = SpatialGrid::default();
        grid.ensure(&doc);
        let hit = |grid: &SpatialGrid, point: Vec2| {
            let mut candidates = Vec::new();
            grid.query_rect(point, point, &mut candidates);
            candidates.iter().rev().copied().find_map(|index| {
                let node = &doc.nodes[index];
                node.contains(point, 2.).then_some(node.id)
            })
        };
        assert_eq!(hit(&grid, Vec2::new(50., 50.)), Some(top));
        assert_eq!(hit(&grid, Vec2::new(5., 5.)), Some(base));
        assert_eq!(hit(&grid, Vec2::new(27., 27.)), Some(base));
        let diamond = doc.get_mut(base).unwrap();
        diamond.xform.rotation = std::f32::consts::FRAC_PI_4;
        doc.touch();
        grid.ensure(&doc);
        // The rotated rect now reaches (50, -20) along its corner.
        assert!(doc.get(base).unwrap().contains(Vec2::new(50., -18.), 0.));
    }

    #[test]
    fn subtree_remove_keeps_siblings_together() {
        let mut doc = demo_document();
        let hero = node(&doc, "Hero").id;
        let removed_before = doc.nodes.len();
        doc.remove_many(&[node(&doc, "Home").id]);
        assert!(doc.nodes.len() < removed_before);
        assert!(doc.get(hero).is_none());
        assert!(doc.get(node(&doc, "Board").id).is_some());
    }

    #[test]
    fn grouping_containers_moves_their_whole_subtrees() {
        let mut doc = Document::empty("t");
        let mk = |doc: &mut Document, name: &str, kind: Kind, parent: Option<NodeId>| {
            let id = doc.mint().unwrap();
            let node = Node::new(
                id,
                name,
                kind,
                Xform::new(Vec2::new(0., 0.), Vec2::new(10., 10.)),
            );
            match parent {
                Some(parent) => {
                    doc.add_child(parent, node).expect("container parent");
                }
                None => {
                    doc.add_top(node);
                }
            }
            id
        };
        let frame_a = mk(&mut doc, "A", Kind::Frame, None);
        let child_a = mk(&mut doc, "a", Kind::Rect, Some(frame_a));
        let frame_b = mk(&mut doc, "B", Kind::Frame, None);
        let child_b = mk(&mut doc, "b", Kind::Rect, Some(frame_b));
        let group_id = doc.mint().unwrap();
        let group = Node::new(
            group_id,
            "G",
            Kind::Group,
            Xform::new(Vec2::new(0., 0.), Vec2::new(10., 10.)),
        );
        assert_eq!(doc.group_nodes(&[frame_a, frame_b], group), Some(group_id));
        let names: Vec<&str> = doc.nodes.iter().map(|node| node.name.as_str()).collect();
        assert_eq!(names, ["G", "A", "a", "B", "b"]);
        assert_eq!(doc.descendants(frame_a), vec![child_a]);
        assert_eq!(doc.descendants(frame_b), vec![child_b]);
        assert_eq!(doc.get(child_a).unwrap().parent, Some(frame_a));
    }

    #[test]
    fn sides_clamp_to_the_supported_range() {
        assert_eq!(Sides::new(0).get(), 3);
        assert_eq!(Sides::new(200).get(), 64);
    }

    #[test]
    fn closed_path_hit_tests_the_closing_segment() {
        let mut doc = Document::empty("t");
        let id = doc.mint().unwrap();
        let anchors = [(0., 0.), (100., 0.), (100., 100.)]
            .iter()
            .map(|(x, y)| Anchor::plain(Vec2::new(*x, *y)))
            .collect();
        let node = Node::new(
            id,
            "tri",
            Kind::Path {
                anchors,
                closed: true,
            },
            Xform::new(Vec2::new(0., 0.), Vec2::new(100., 100.)),
        );
        doc.add_top(node);
        let node = doc.get(id).unwrap();
        // Just outside the hypotenuse (the closing segment), within
        // tolerance of the edge but outside the filled interior.
        assert!(node.contains(Vec2::new(45., 52.), 6.));
        assert!(!node.contains(Vec2::new(20., 80.), 6.));
    }

    #[test]
    fn text_bounds_cover_glyphs_past_a_shrunken_box() {
        let mut doc = Document::empty("t");
        let id = doc.mint().unwrap();
        doc.add_top(Node::new(
            id,
            "label",
            Kind::Text {
                content: "abcdefghij".to_string(),
                size: 2.,
                align: Align::Left,
            },
            Xform::new(Vec2::new(64., 0.), Vec2::new(1., 10.)),
        ));
        let (lo, hi) = doc.get(id).unwrap().bounds();
        assert_eq!(lo.x, 64.);
        assert!(hi.x >= 64. + 10. * 6. * 2., "hi.x {}", hi.x);
        let mut grid = SpatialGrid::default();
        grid.ensure(&doc);
        let mut found = Vec::new();
        grid.query_rect(Vec2::new(180., 0.), Vec2::new(190., 10.), &mut found);
        assert_eq!(found, vec![0]);
    }

    #[test]
    fn oversized_bounds_use_the_overflow_list_not_billions_of_cells() {
        let mut doc = Document::empty("t");
        let id = doc.mint().unwrap();
        let mut node = Node::new(
            id,
            "huge",
            Kind::Rect,
            Xform::new(Vec2::new(0., 0.), Vec2::new(1e9, 1e9)),
        );
        node.fill = Some([1, 1, 1, 255]);
        doc.add_top(node);
        let mut grid = SpatialGrid::default();
        grid.ensure(&doc);
        assert!(grid.cells.len() < 1024, "cells {}", grid.cells.len());
        let mut found = Vec::new();
        grid.query_rect(
            Vec2::new(5e8, 5e8),
            Vec2::new(5e8 + 10., 5e8 + 10.),
            &mut found,
        );
        assert_eq!(found, vec![0]);
        // A whole-map query stays bounded too.
        grid.query_rect(Vec2::new(-1e9, -1e9), Vec2::new(1e9, 1e9), &mut found);
        assert_eq!(found, vec![0]);
    }

    #[test]
    fn stroke_bounds_cover_the_minimum_painted_width() {
        let mut doc = Document::empty("t");
        let id = doc.mint().unwrap();
        let mut node = Node::new(
            id,
            "card",
            Kind::Rect,
            Xform::new(Vec2::new(100., 100.), Vec2::new(50., 50.)),
        );
        node.stroke = Some(Stroke {
            color: [0, 0, 0, 255],
            width: 3.,
        });
        doc.add_top(node);
        let (lo, hi) = doc.get(id).unwrap().bounds();
        // One screen pixel at MIN_ZOOM is 20 units, half is 10.
        assert!(lo.x <= 90. && lo.y <= 90., "lo {lo:?}");
        assert!(hi.x >= 160. && hi.y >= 160., "hi {hi:?}");
    }
}
