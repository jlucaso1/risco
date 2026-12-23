use risco::{Color, Point};
use std::collections::BTreeMap;

pub const MIN_SIZE: f32 = 1.0;
pub const GRID_CELL: f32 = 256.0;
/// Live geometry stays inside the range the file parser accepts, so
/// a successful save always reopens with the same geometry.
pub const ORIGIN_LIMIT: f32 = 10_000_000.0;
pub const SIZE_LIMIT: f32 = 10_000_000.0;
pub const WHITE: Color = [255, 255, 255, 255];
pub const INK: Color = [24, 24, 28, 255];
pub const PALETTE: [Color; 6] = [
    [87, 248, 206, 255],
    [37, 168, 229, 255],
    [255, 193, 109, 255],
    [255, 134, 120, 255],
    [163, 126, 248, 255],
    [238, 245, 255, 255],
];

/// Rounded product of two opacity bytes.
pub fn mul_opacity(a: u8, b: u8) -> u8 {
    ((u16::from(a) * u16::from(b) + 127) / 255) as u8
}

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

impl Align {
    pub fn offset(self, box_w: f32, line_w: f32) -> f32 {
        match self {
            Self::Left => 0.,
            Self::Center => ((box_w - line_w) * 0.5).max(0.),
            Self::Right => (box_w - line_w).max(0.),
        }
    }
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
        rect_corners(self.size).map(|local| self.to_world(local))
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

/// Corners of a `size` box at the local origin, clockwise.
pub fn rect_corners(size: Vec2) -> [Vec2; 4] {
    [
        Vec2::new(0., 0.),
        Vec2::new(size.x, 0.),
        size,
        Vec2::new(0., size.y),
    ]
}

/// Rendered text extent: glyphs overflow a shrunken box. The embedded
/// font advances at most six units per glyph and nine per line.
fn text_extent(content: &str, size: f32, box_size: Vec2) -> Vec2 {
    let (widest, lines) = content.split('\n').fold((0, 0), |(widest, lines), line| {
        (widest.max(line.chars().count()), lines + 1)
    });
    Vec2::new(
        (widest as f32 * 6. * size).max(box_size.x),
        (lines as f32 * 9. * size).max(box_size.y),
    )
}

pub fn union(acc: Option<(Vec2, Vec2)>, (lo, hi): (Vec2, Vec2)) -> Option<(Vec2, Vec2)> {
    Some(match acc {
        None => (lo, hi),
        Some((alo, ahi)) => (
            Vec2::new(alo.x.min(lo.x), alo.y.min(lo.y)),
            Vec2::new(ahi.x.max(hi.x), ahi.y.max(hi.y)),
        ),
    })
}

/// Flatten cubic path segments (12 samples each, t in [0, 1)) through
/// `map`; an open path also gets its exact final anchor. Callers that
/// need a closed ring duplicate the first point themselves.
pub fn flatten_path_into(
    anchors: &[Anchor],
    closed: bool,
    out: &mut Vec<Vec2>,
    mut map: impl FnMut(Vec2) -> Vec2,
) {
    let segments = anchors.len().saturating_sub(usize::from(!closed));
    for i in 0..segments {
        let (a, b) = (&anchors[i], &anchors[(i + 1) % anchors.len()]);
        let (c1, c2) = (a.out_handle.unwrap_or(a.pos), b.in_handle.unwrap_or(b.pos));
        for step in 0..12 {
            let t = step as f32 / 12.;
            let u = 1. - t;
            let cubic = |p0: f32, p1: f32, p2: f32, p3: f32| {
                u * u * u * p0 + 3. * u * u * t * p1 + 3. * u * t * t * p2 + t * t * t * p3
            };
            out.push(map(Vec2::new(
                cubic(a.pos.x, c1.x, c2.x, b.pos.x),
                cubic(a.pos.y, c1.y, c2.y, b.pos.y),
            )));
        }
    }
    if !closed && let Some(last) = anchors.last() {
        out.push(map(last.pos));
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

    pub fn stroke_half(&self) -> f32 {
        self.stroke.map_or(0., |stroke| stroke.width * 0.5)
    }

    pub fn contains(&self, world: Vec2, hit_tol: f32) -> bool {
        if !self.visible || self.locked {
            return false;
        }
        let local = self.xform.to_local(world);
        // Painted strokes extend half their width past the
        // geometry; closed-shape hit tests include that extent
        // plus the picking tolerance, like the line branch.
        let pad = hit_tol + self.stroke_half();
        // Edge walk shared by open paths and closed rings: segment
        // distance, the closing segment and the miter join tips.
        let ring_hit = |points: &[Vec2], closed: bool| {
            points
                .windows(2)
                .any(|pair| segment_distance(local, pair[0], pair[1]) <= pad)
                || closed
                    && points.len() > 2
                    && segment_distance(local, points[points.len() - 1], points[0]) <= pad
                || join_hit(local, points, self.stroke_half(), closed)
        };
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
                let points = self.outline_points(24);
                let closed = matches!(&self.kind, Kind::Path { closed: true, .. });
                ring_hit(&points, closed) || closed && point_in_polygon(local, &points)
            }
            Kind::Polygon { .. } | Kind::Star { .. } => {
                let points = self.outline_points(0);
                point_in_polygon(local, &points) || ring_hit(&points, true)
            }
            Kind::Group => false,
            Kind::Text { content, size, .. } => {
                // Hit the rendered extent, matching bounds().
                let extent = text_extent(content, *size, self.xform.size);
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
                    || r <= 0. && join_hit(local, &rect_corners(size), self.stroke_half(), true)
            }
            _ => {
                local.x >= 0.
                    && local.y >= 0.
                    && local.x <= self.xform.size.x
                    && local.y <= self.xform.size.y
            }
        }
    }

    /// Bounds covering everything the painter can emit for this node,
    /// including text overflow past a shrunken box.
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
        let pad = Vec2::new(pad, pad);
        let (lo, hi) = (lo - pad, hi + pad);
        let mut acc = Some((lo, hi));
        let mut extend = |world: Vec2, extent: Vec2| {
            acc = union(acc, (world - extent, world + extent));
        };
        match &self.kind {
            Kind::Path { anchors, .. } => {
                for anchor in anchors {
                    for local in [Some(anchor.pos), anchor.in_handle, anchor.out_handle]
                        .into_iter()
                        .flatten()
                    {
                        extend(self.xform.to_world(local), pad);
                    }
                }
            }
            Kind::Text { content, size, .. } => {
                let extent = text_extent(content, *size, self.xform.size);
                for corner in rect_corners(extent) {
                    extend(self.xform.to_world(corner), Vec2::default());
                }
            }
            _ => {}
        }
        acc.unwrap_or((lo, hi))
    }

    /// Boundary points in local coordinates written into `out`, which
    /// keeps its allocation. `segments` only scales the ellipse fan.
    pub fn outline_points_into(&self, segments: usize, out: &mut Vec<Vec2>) {
        out.clear();
        let (w, h) = (self.xform.size.x, self.xform.size.y);
        let mut radial = |count: usize, phase: f32, inner: Option<f32>| {
            out.extend((0..count).map(|i| {
                let angle = (i as f32 / count as f32) * std::f32::consts::TAU + phase;
                let radius = match inner {
                    Some(ratio) if i % 2 == 1 => ratio,
                    _ => 1.,
                };
                Vec2::new(
                    w * 0.5 + (w * 0.5) * radius * angle.cos(),
                    h * 0.5 + (h * 0.5) * radius * angle.sin(),
                )
            }));
        };
        match &self.kind {
            Kind::Ellipse => radial(segments.clamp(12, 72), 0., None),
            Kind::Polygon { sides } => {
                radial(sides.get() as usize, -std::f32::consts::FRAC_PI_2, None)
            }
            Kind::Star {
                points,
                inner_ratio,
            } => radial(
                points.get() as usize * 2,
                -std::f32::consts::FRAC_PI_2,
                Some(inner_ratio.clamp(0.05, 0.95)),
            ),
            Kind::Line => out.extend([Vec2::new(0., h * 0.5), Vec2::new(w, h * 0.5)]),
            Kind::Path { anchors, closed } => {
                // Flatten the rendered cubic segments, not the anchor
                // chords, so hit testing follows the visible curve.
                if anchors.len() < 2 {
                    out.extend(anchors.iter().map(|anchor| anchor.pos));
                } else {
                    flatten_path_into(anchors, *closed, out, |point| point);
                }
            }
            Kind::Rect | Kind::Text { .. } | Kind::Image | Kind::Frame | Kind::Group => {
                out.extend(rect_corners(self.xform.size));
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

/// Unit directions of the edges entering and leaving one vertex,
/// wrapping around a closed ring. Degenerate edges yield none.
/// The hit test and the stroke painter share this walk so their
/// miter geometry cannot drift apart.
pub fn edge_dirs(points: &[Vec2], index: usize, closed: bool) -> (Option<Vec2>, Option<Vec2>) {
    let dir = |from: Vec2, to: Vec2| -> Option<Vec2> {
        let delta = to - from;
        let len = delta.len();
        (len > 0. && len.is_finite()).then(|| delta * (1. / len))
    };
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
    (prev, next)
}

/// Whether `p` lies in a painted miter join triangle at any
/// vertex of the ring, mirroring the renderer's stroke_outline
/// offsets (miter clamped to one full stroke width). Edge-distance
/// tests alone miss the join tip past half the stroke width.
pub fn join_hit(p: Vec2, points: &[Vec2], half: f32, closed: bool) -> bool {
    if points.len() < 2 || half <= 0. {
        return false;
    }
    let in_triangle = |a: Vec2, b: Vec2, c: Vec2| {
        let cross = |u: Vec2, v: Vec2| u.x * v.y - u.y * v.x;
        // Collinear edges collapse the join to zero area; every
        // cross product is then zero along the normal, which
        // would accept points arbitrarily far from the stroke.
        if cross(b - a, c - a) == 0. {
            return false;
        }
        let (d1, d2, d3) = (
            cross(b - a, p - a),
            cross(c - b, p - b),
            cross(a - c, p - c),
        );
        (d1 >= 0. && d2 >= 0. && d3 >= 0.) || (d1 <= 0. && d2 <= 0. && d3 <= 0.)
    };
    for index in 0..points.len() {
        let point = points[index];
        let (Some(prev), Some(next)) = edge_dirs(points, index, closed) else {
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

pub fn sorted_ids(ids: &[NodeId]) -> Vec<NodeId> {
    let mut sorted = ids.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    sorted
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

    /// Ancestor indices, parent first; lazy, stops at a missing parent.
    pub fn ancestors(&self, index: usize) -> impl Iterator<Item = usize> + '_ {
        let mut parent = self.nodes.get(index).and_then(|node| node.parent);
        std::iter::from_fn(move || {
            let at = self.index(parent?)?;
            parent = self.nodes[at].parent;
            Some(at)
        })
    }

    /// Recompute unrotated group boxes from their direct
    /// children, bottom-up. A member moved on its own (Layers
    /// selection, click-into-group) must not leave the group's
    /// handles and alignment bounds behind. Rotated groups keep
    /// their box: refitting would reset the rotation the
    /// handles are actively applying. Children never move.
    pub fn refit_groups(&mut self) {
        for index in (0..self.nodes.len()).rev() {
            self.refit_group(index);
        }
    }

    pub fn refit_group_ancestors(&mut self, index: usize) {
        self.refit_group_ancestors_of(&[index]);
    }

    /// Batch form: each affected ancestor refits once, deepest
    /// first, however many moved members share it. Dragging a
    /// group moves every descendant, so per-member refits would
    /// be quadratic in the group size.
    pub fn refit_group_ancestors_of(&mut self, indices: &[usize]) {
        // One document pass with an ancestor stack: resolving each
        // moved node's parent by id search rescans the prefix per
        // descendant, quadratic on large documents.
        let mut wanted: Vec<usize> = indices.to_vec();
        wanted.sort_unstable();
        wanted.dedup();
        let mut ancestors: Vec<usize> = Vec::new();
        let mut stack: Vec<(NodeId, usize)> = Vec::new();
        let mut next = 0;
        for (index, node) in self.nodes.iter().enumerate() {
            while stack.last().is_some_and(|(id, _)| Some(*id) != node.parent) {
                stack.pop();
            }
            if wanted.get(next) == Some(&index) {
                next += 1;
                for &(_, at) in &stack {
                    if !ancestors.contains(&at) {
                        ancestors.push(at);
                    }
                }
            }
            stack.push((node.id, index));
        }
        ancestors.sort_unstable_by(|a, b| b.cmp(a));
        for at in ancestors {
            self.refit_group(at);
        }
    }

    fn refit_group(&mut self, index: usize) {
        let group = &self.nodes[index];
        if !matches!(group.kind, Kind::Group) || group.xform.rotation != 0. {
            return;
        }
        let id = group.id;
        // Direct children are the contiguous run after the group
        // whose parent chain passes through it; one stack scan
        // over the subtree, no document-wide traversal storage.
        let mut bounds = None;
        let mut stack: Vec<NodeId> = vec![id];
        for node in &self.nodes[index + 1..] {
            while stack.last().is_some_and(|top| Some(*top) != node.parent) {
                stack.pop();
            }
            if stack.is_empty() {
                break;
            }
            if node.parent == Some(id) {
                bounds = union(bounds, node.xform.aabb());
            }
            stack.push(node.id);
        }
        if let Some((lo, hi)) = bounds {
            let node = &mut self.nodes[index];
            node.xform.origin = lo;
            node.xform.size = Vec2::new((hi.x - lo.x).max(MIN_SIZE), (hi.y - lo.y).max(MIN_SIZE));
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
    /// traversal (per-boundary depth() lookups are quadratic).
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

    pub fn subtree_range(&self, index: usize) -> (usize, usize) {
        let id = self.nodes[index].id;
        self.subtree_spans(&[id])
            .into_iter()
            .next()
            .unwrap_or((index, index + 1))
    }

    #[cfg(test)]
    pub(crate) fn add_for_test(
        &mut self,
        name: &str,
        kind: Kind,
        origin: Vec2,
        size: Vec2,
    ) -> NodeId {
        let id = self.mint().unwrap();
        self.add(None, Node::new(id, name, kind, Xform::new(origin, size)));
        id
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

    /// Insert a node at the top level or as the last child of a
    /// container parent, keeping subtrees contiguous. A parent
    /// that is missing or not a container rejects the node.
    pub fn add(&mut self, parent: Option<NodeId>, mut node: Node) -> Option<NodeId> {
        node.parent = parent;
        let id = node.id;
        match parent {
            Some(parent) => {
                let parent_index = self.index(parent)?;
                if !self.nodes[parent_index].kind.is_container() {
                    return None;
                }
                let (_, end) = self.subtree_range(parent_index);
                self.nodes.insert(end, node);
            }
            None => self.nodes.push(node),
        }
        self.touch();
        Some(id)
    }

    pub fn remove_many(&mut self, ids: &[NodeId]) {
        if ids.is_empty() {
            return;
        }
        // One pass: draining each subtree shifts the tail every
        // time, which is quadratic when deleting a large selection.
        let sorted = sorted_ids(ids);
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

    /// Union of painted bounds (strokes, text overflow) over
    /// effectively visible nodes, for fit-to-view and SVG export:
    /// transform boxes alone crop artwork that extends past them.
    pub fn union_all_aabb(&self) -> Option<(Vec2, Vec2)> {
        let visible = self.effective_visible();
        self.nodes
            .iter()
            .zip(&visible)
            .filter(|(node, shown)| **shown && !matches!(node.kind, Kind::Group))
            .fold(None, |acc, (node, _)| union(acc, node.bounds()))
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

    /// Per-node effective opacity: own opacity multiplied by every
    /// ancestor's, so a group's opacity control fades its members
    /// on canvas and in SVG export alike.
    pub fn effective_opacity(&self) -> Vec<u8> {
        let mut out = Vec::new();
        self.effective_opacity_into(&mut out, &mut Vec::new());
        out
    }

    /// Fill `out` with effective opacities reusing both storages,
    /// so steady redraws allocate nothing after warmup.
    pub fn effective_opacity_into(&self, out: &mut Vec<u8>, stack: &mut Vec<(NodeId, u8)>) {
        out.clear();
        stack.clear();
        for node in &self.nodes {
            while stack.last().is_some_and(|(id, _)| Some(*id) != node.parent) {
                stack.pop();
            }
            let parent = stack.last().map_or(255, |(_, opacity)| *opacity);
            let opacity = mul_opacity(parent, node.opacity);
            stack.push((node.id, opacity));
            out.push(opacity);
        }
    }

    /// Wrap nodes that share a parent in a new group inserted at the
    /// first selected position. Returns the group id. The caller picks
    /// the group bounds and rotation.
    pub fn group_nodes(&mut self, ids: &[NodeId], mut group: Node) -> Option<NodeId> {
        if ids.len() < 2 || !group.kind.is_container() {
            return None;
        }
        // One scan with binary-search membership: per-root linear
        // lookups are quadratic on stress documents.
        let sorted = sorted_ids(ids);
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
        group.parent = parent;
        let mut group = Some(group);
        let mut out: Vec<Node> = Vec::with_capacity(self.nodes.len() + 1);
        let mut kids: Vec<Node> = Vec::new();
        for (position, mut node) in std::mem::take(&mut self.nodes).into_iter().enumerate() {
            if moving.binary_search(&position).is_ok() {
                if let Some(group) = group.take() {
                    out.push(group);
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

    /// Dissolve many groups in one traversal (per-group ungroup is
    /// quadratic). Children reparent to the nearest surviving
    /// ancestor; returns surviving direct children in order.
    pub fn ungroup_many(&mut self, ids: &[NodeId]) -> Vec<NodeId> {
        let sorted = sorted_ids(ids);
        let mut children = Vec::new();
        let mut out: Vec<Node> = Vec::with_capacity(self.nodes.len());
        // (id, effective parent for its children, dissolved,
        // opacity factor and hidden state dissolved ancestors
        // pass to children)
        let mut stack: Vec<(NodeId, Option<NodeId>, bool, u8, bool)> = Vec::new();
        let mut dissolved_any = false;
        for mut node in std::mem::take(&mut self.nodes) {
            while stack
                .last()
                .is_some_and(|(id, _, _, _, _)| Some(*id) != node.parent)
            {
                stack.pop();
            }
            let (parent_effective, parent_dissolved, parent_factor, parent_hidden) = stack
                .last()
                .map_or((None, false, 255, false), |(_, e, d, f, h)| {
                    (*e, *d, *f, *h)
                });
            let dissolved =
                sorted.binary_search(&node.id).is_ok() && matches!(node.kind, Kind::Group);
            let child_effective = if dissolved {
                dissolved_any = true;
                parent_effective
            } else {
                Some(node.id)
            };
            let child_factor = if dissolved {
                mul_opacity(parent_factor, node.opacity)
            } else {
                255
            };
            let child_hidden = dissolved && (parent_hidden || !node.visible);
            stack.push((
                node.id,
                child_effective,
                dissolved,
                child_factor,
                child_hidden,
            ));
            if dissolved {
                continue;
            }
            if parent_dissolved {
                children.push(node.id);
                // Preserve the dissolved ancestors' opacity and
                // hidden state on the reparented child so
                // ungrouping keeps appearance.
                node.opacity = mul_opacity(parent_factor, node.opacity);
                node.visible = node.visible && !parent_hidden;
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

    pub fn union_aabb(&self, ids: &[NodeId]) -> Option<(Vec2, Vec2)> {
        let sorted = sorted_ids(ids);
        self.nodes
            .iter()
            .filter(|node| sorted.binary_search(&node.id).is_ok())
            .fold(None, |acc, node| union(acc, node.xform.aabb()))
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
        // motion event; retained storage is pruned after the rebuild.
        for cell in self.cells.values_mut() {
            cell.clear();
        }
        self.overflow.clear();
        // The ancestor stack is retained scratch: rebuilding on
        // every drag motion must not allocate it again.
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
            // Keep active cells plus a small spare pool; drop the
            // empty cells a formerly larger document left behind.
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
        (world - self.origin) * self.zoom + canvas_origin
    }

    pub fn clamp_zoom(&mut self) {
        self.zoom = if self.zoom.is_finite() {
            self.zoom.clamp(Self::MIN_ZOOM, Self::MAX_ZOOM)
        } else {
            1.
        };
        for axis in [&mut self.origin.x, &mut self.origin.y] {
            if !axis.is_finite() {
                *axis = 0.;
            }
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

fn demo_node(
    doc: &mut Document,
    parent: Option<NodeId>,
    name: &str,
    kind: Kind,
    origin: Vec2,
    size: Vec2,
    fill: Color,
) -> NodeId {
    let id = doc.mint().expect("demo node ids fit u32");
    let mut node = Node::new(id, name, kind, Xform::new(origin, size));
    node.fill = Some(fill);
    doc.add(parent, node).expect("demo parent is a container");
    id
}

/// Rich starter scene. Two frames with shapes, text, a star, a line and a
/// free path inside, plus one shape outside any frame.
pub fn demo_document() -> Document {
    let mut doc = Document::empty("Atelier demo");
    let set_stroke = |doc: &mut Document, id, color, width| {
        doc.get_mut(id).unwrap().stroke = Some(Stroke { color, width });
    };
    let home = demo_node(
        &mut doc,
        None,
        "Home",
        Kind::Frame,
        Vec2::new(0., 0.),
        Vec2::new(1100., 760.),
        WHITE,
    );
    set_stroke(&mut doc, home, [160, 160, 165, 255], 1.);
    let hero = demo_node(
        &mut doc,
        Some(home),
        "Hero",
        Kind::Rect,
        Vec2::new(64., 120.),
        Vec2::new(560., 300.),
        PALETTE[1],
    );
    doc.get_mut(hero).unwrap().corner_radius = 24.;
    demo_node(
        &mut doc,
        Some(home),
        "Sun",
        Kind::Ellipse,
        Vec2::new(690., 130.),
        Vec2::new(180., 180.),
        PALETTE[2],
    );
    demo_node(
        &mut doc,
        Some(home),
        "Title",
        Kind::Text {
            content: "Atelier demo".to_string(),
            size: 4.,
            align: Align::Center,
        },
        Vec2::new(64., 56.),
        Vec2::new(420., 44.),
        INK,
    );
    demo_node(
        &mut doc,
        Some(home),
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
    let star = demo_node(
        &mut doc,
        Some(home),
        "Star",
        Kind::Star {
            points: Sides::new(5),
            inner_ratio: 0.45,
        },
        Vec2::new(740., 400.),
        Vec2::new(150., 150.),
        PALETTE[4],
    );
    doc.get_mut(star).unwrap().xform.rotation = 0.18;
    let card = demo_node(
        &mut doc,
        Some(home),
        "Card",
        Kind::Rect,
        Vec2::new(64., 560.),
        Vec2::new(300., 140.),
        PALETTE[0],
    );
    doc.get_mut(card).unwrap().corner_radius = 16.;
    set_stroke(&mut doc, card, INK, 3.);
    let rule = demo_node(
        &mut doc,
        Some(home),
        "Rule",
        Kind::Line,
        Vec2::new(420., 620.),
        Vec2::new(520., 4.),
        PALETTE[3],
    );
    doc.get_mut(rule).unwrap().fill = None;
    set_stroke(&mut doc, rule, PALETTE[3], 4.);
    let anchors = [
        (60., 140.),
        (210., 30.),
        (330., 90.),
        (300., 220.),
        (130., 240.),
    ]
    .map(|(x, y)| Anchor::plain(Vec2::new(x, y)))
    .into();
    let blob = demo_node(
        &mut doc,
        Some(home),
        "Blob path",
        Kind::Path {
            anchors,
            closed: true,
        },
        Vec2::new(700., 560.),
        Vec2::new(390., 270.),
        [52, 204, 168, 255],
    );
    set_stroke(&mut doc, blob, INK, 3.);

    let board = demo_node(
        &mut doc,
        None,
        "Board",
        Kind::Frame,
        Vec2::new(1250., 0.),
        Vec2::new(700., 760.),
        [30, 30, 36, 255],
    );
    demo_node(
        &mut doc,
        Some(board),
        "Hexagon",
        Kind::Polygon {
            sides: Sides::new(6),
        },
        Vec2::new(1420., 120.),
        Vec2::new(220., 220.),
        PALETTE[3],
    );
    demo_node(
        &mut doc,
        Some(board),
        "Dot",
        Kind::Ellipse,
        Vec2::new(1700., 420.),
        Vec2::new(120., 120.),
        PALETTE[5],
    );

    demo_node(
        &mut doc,
        Some(board),
        "Photo",
        Kind::Image,
        Vec2::new(1420., 420.),
        Vec2::new(200., 150.),
        WHITE,
    );
    let group = demo_node(
        &mut doc,
        Some(home),
        "Pair",
        Kind::Group,
        Vec2::new(430., 700.),
        Vec2::new(150., 50.),
        WHITE,
    );
    doc.get_mut(group).unwrap().fill = None;
    demo_node(
        &mut doc,
        Some(group),
        "Pair A",
        Kind::Rect,
        Vec2::new(430., 700.),
        Vec2::new(70., 50.),
        PALETTE[5],
    );
    demo_node(
        &mut doc,
        Some(group),
        "Pair B",
        Kind::Rect,
        Vec2::new(510., 700.),
        Vec2::new(70., 50.),
        PALETTE[1],
    );

    let loose = demo_node(
        &mut doc,
        None,
        "Loose",
        Kind::Rect,
        Vec2::new(1150., 820.),
        Vec2::new(180., 110.),
        PALETTE[2],
    );
    doc.get_mut(loose).unwrap().xform.rotation = -0.12;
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
    fn group_opacity_multiplies_into_members() {
        let mut doc = Document::empty("t");
        let group = doc.mint().unwrap();
        let mut group_node = Node::new(
            group,
            "group",
            Kind::Group,
            Xform::new(Vec2::new(0., 0.), Vec2::new(100., 100.)),
        );
        group_node.opacity = 128;
        doc.add(None, group_node);
        let child = doc.mint().unwrap();
        let mut child_node = Node::new(
            child,
            "child",
            Kind::Rect,
            Xform::new(Vec2::new(0., 0.), Vec2::new(10., 10.)),
        );
        child_node.opacity = 128;
        doc.add(Some(group), child_node);
        assert_eq!(doc.effective_opacity(), [128, 64]);
        // Dissolving the group preserves the inherited factor.
        doc.ungroup_many(&[group]);
        assert_eq!(doc.effective_opacity(), [64]);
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
        assert_eq!(Sides::new(0).get(), 3);
        assert_eq!(Sides::new(200).get(), 64);
        assert!(node(&doc, "Hero").parent.is_some());
        assert!(node(&doc, "Loose").parent.is_none());
    }

    #[test]
    fn hit_testing_respects_topmost_ellipse_and_rotation() {
        let mut doc = Document::empty("t");
        let base = doc.add_for_test("base", Kind::Rect, Vec2::new(0., 0.), Vec2::new(100., 100.));
        doc.get_mut(base).unwrap().fill = Some([1, 1, 1, 255]);
        let top = doc.add_for_test(
            "top",
            Kind::Ellipse,
            Vec2::new(25., 25.),
            Vec2::new(50., 50.),
        );
        doc.get_mut(top).unwrap().fill = Some([2, 2, 2, 255]);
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
            doc.add(parent, node).expect("container parent");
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
    fn closed_path_hit_tests_the_closing_segment() {
        let mut doc = Document::empty("t");
        let anchors = [(0., 0.), (100., 0.), (100., 100.)]
            .map(|(x, y)| Anchor::plain(Vec2::new(x, y)))
            .into();
        let id = doc.add_for_test(
            "tri",
            Kind::Path {
                anchors,
                closed: true,
            },
            Vec2::new(0., 0.),
            Vec2::new(100., 100.),
        );
        let node = doc.get(id).unwrap();
        // Just outside the hypotenuse (the closing segment), within
        // tolerance of the edge but outside the filled interior.
        assert!(node.contains(Vec2::new(45., 52.), 6.));
        assert!(!node.contains(Vec2::new(20., 80.), 6.));
    }

    #[test]
    fn text_bounds_cover_glyphs_past_a_shrunken_box() {
        let mut doc = Document::empty("t");
        let id = doc.add_for_test(
            "label",
            Kind::Text {
                content: "abcdefghij".to_string(),
                size: 2.,
                align: Align::Left,
            },
            Vec2::new(64., 0.),
            Vec2::new(1., 10.),
        );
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
        let id = doc.add_for_test("huge", Kind::Rect, Vec2::new(0., 0.), Vec2::new(1e9, 1e9));
        doc.get_mut(id).unwrap().fill = Some([1, 1, 1, 255]);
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
        let id = doc.add_for_test(
            "card",
            Kind::Rect,
            Vec2::new(100., 100.),
            Vec2::new(50., 50.),
        );
        doc.get_mut(id).unwrap().stroke = Some(Stroke {
            color: [0, 0, 0, 255],
            width: 3.,
        });
        let (lo, hi) = doc.get(id).unwrap().bounds();
        // One screen pixel at MIN_ZOOM is 20 units, half is 10.
        assert!(lo.x <= 90. && lo.y <= 90., "lo {lo:?}");
        assert!(hi.x >= 160. && hi.y >= 160., "hi {hi:?}");
    }

    #[test]
    fn join_hit_rejects_collinear_degenerate_triangles() {
        // Straight segments: consecutive samples share an edge
        // direction, so the join triangle has zero area and must
        // not accept points far along its normal.
        let points = [
            Vec2::new(100., 100.),
            Vec2::new(160., 100.),
            Vec2::new(220., 100.),
        ];
        assert!(!join_hit(Vec2::new(160., 200.), &points, 5., false));
        assert!(!join_hit(Vec2::new(160., 120.), &points, 5., false));
    }
}
