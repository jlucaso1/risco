use crate::model::*;
use risco::{Color, InputEvent, Key, PointerAxis, PointerButton};

pub const PALETTE: [Color; 6] = [
    [87, 248, 206, 255],
    [37, 168, 229, 255],
    [255, 193, 109, 255],
    [255, 134, 120, 255],
    [163, 126, 248, 255],
    [238, 245, 255, 255],
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Move,
    Frame,
    Rect,
    Ellipse,
    Line,
    Text,
    Hand,
    Zoom,
}

impl Tool {
    pub fn from_key(key: Key) -> Option<Self> {
        Some(match key {
            Key::V => Self::Move,
            Key::F => Self::Frame,
            Key::R => Self::Rect,
            Key::O => Self::Ellipse,
            Key::L => Self::Line,
            Key::T => Self::Text,
            Key::H => Self::Hand,
            Key::Z => Self::Zoom,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Handle8 {
    Nw,
    N,
    Ne,
    E,
    Se,
    S,
    Sw,
    W,
}

impl Handle8 {
    fn west(self) -> bool {
        matches!(self, Self::Nw | Self::W | Self::Sw)
    }
    fn east(self) -> bool {
        matches!(self, Self::Ne | Self::E | Self::Se)
    }
    fn north(self) -> bool {
        matches!(self, Self::Nw | Self::N | Self::Ne)
    }
    fn south(self) -> bool {
        matches!(self, Self::Sw | Self::S | Self::Se)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HitKind {
    Rotate,
    Resize(Handle8),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Drag {
    None,
    Pan {
        start_screen: Vec2,
        start_origin: Vec2,
    },
    Move {
        start_world: Vec2,
        /// Node indices, not ids: order cannot change during a move
        /// drag, and id lookups are linear per node per motion event.
        starts: Vec<(usize, Vec2)>,
    },
    Resize {
        id: NodeId,
        handle: Handle8,
        start_world: Vec2,
        start: Xform,
        /// Path payload at drag start. Resizing scales anchors in
        /// place, so cancelling must restore them with the transform.
        start_anchors: Option<Vec<Anchor>>,
    },
    Rotate {
        id: NodeId,
        start_pointer_angle: f32,
        start_rotation: f32,
    },
    Create {
        tool: Tool,
        start_world: Vec2,
        cur_world: Vec2,
        square: bool,
    },
    Marquee {
        start_world: Vec2,
        cur_world: Vec2,
        additive: bool,
    },
}

impl Drag {
    pub fn is_active(&self) -> bool {
        !matches!(self, Self::None)
    }
}

#[derive(Clone, Debug, PartialEq)]
enum DragSummary {
    None,
    Pan,
    Move(Vec2),
    Resize(Vec2),
    Rotate(Vec2),
    Create { tool: Tool, start: Vec2, cur: Vec2 },
    Marquee { start: Vec2, cur: Vec2 },
}

#[derive(Clone, Debug, PartialEq)]
struct Presented {
    doc_version: u64,
    origin_bits: [u32; 2],
    zoom_bits: u32,
    size_bits: [u32; 2],
    selection: Vec<NodeId>,
    tool: Tool,
    drag: DragSummary,
}

pub struct Editor {
    pub doc: Document,
    pub grid: SpatialGrid,
    pub camera: Camera2,
    pub tool: Tool,
    pub drag: Drag,
    pub selection: Vec<NodeId>,
    pub pointer: Vec2,
    pub fitted: bool,
    pub quit: bool,
    shift_l: bool,
    shift_r: bool,
    ctrl_l: bool,
    ctrl_r: bool,
    space: bool,
    next_color: usize,
    presented: Option<Presented>,
    scratch: Vec<usize>,
}

impl Editor {
    pub fn new(doc: Document) -> Self {
        Self {
            doc,
            grid: SpatialGrid::default(),
            camera: Camera2::default(),
            tool: Tool::Move,
            drag: Drag::None,
            selection: Vec::new(),
            pointer: Vec2::new(0., 0.),
            fitted: false,
            quit: false,
            shift_l: false,
            shift_r: false,
            ctrl_l: false,
            ctrl_r: false,
            space: false,
            next_color: 0,
            presented: None,
            scratch: Vec::new(),
        }
    }

    pub fn shift_held(&self) -> bool {
        self.shift_l || self.shift_r
    }

    pub fn ctrl_held(&self) -> bool {
        self.ctrl_l || self.ctrl_r
    }

    pub fn is_dragging(&self) -> bool {
        self.drag.is_active()
    }

    pub fn single(&self) -> Option<&Node> {
        match self.selection.as_slice() {
            [id] => self.doc.get(*id),
            _ => None,
        }
    }

    pub fn fit_all(&mut self, size: [f32; 2]) {
        let canvas = Vec2::new(size[0], size[1]);
        if let Some((lo, hi)) = self.doc.union_all_aabb() {
            self.camera.fit(lo, hi, canvas);
        }
        self.fitted = true;
    }

    fn canvas_size_vec(size: [f32; 2]) -> Vec2 {
        Vec2::new(size[0].max(0.), size[1].max(0.))
    }

    pub fn to_screen(&self, world: Vec2) -> Vec2 {
        self.camera.to_screen(world, Vec2::new(0., 0.))
    }

    fn drag_summary(&self) -> DragSummary {
        match &self.drag {
            Drag::None => DragSummary::None,
            Drag::Pan { .. } => DragSummary::Pan,
            Drag::Move { start_world, .. } => DragSummary::Move(*start_world),
            Drag::Resize { start_world, .. } => DragSummary::Resize(*start_world),
            Drag::Rotate { .. } => DragSummary::Rotate(self.pointer_world()),
            Drag::Create {
                tool,
                start_world,
                cur_world,
                ..
            } => DragSummary::Create {
                tool: *tool,
                start: *start_world,
                cur: *cur_world,
            },
            Drag::Marquee {
                start_world,
                cur_world,
                ..
            } => DragSummary::Marquee {
                start: *start_world,
                cur: *cur_world,
            },
        }
    }

    fn pointer_world(&self) -> Vec2 {
        self.camera.to_world(self.pointer, Vec2::new(0., 0.))
    }

    /// True when nothing visible changed since the last present. Pure
    /// pointer motion over the canvas keeps the presented frame, so the
    /// loop blocks instead of redrawing.
    pub fn visual_dirty(&self, size: [f32; 2]) -> bool {
        let Some(presented) = &self.presented else {
            return true;
        };
        presented.doc_version != self.doc.version
            || presented.origin_bits
                != [
                    self.camera.origin.x.to_bits(),
                    self.camera.origin.y.to_bits(),
                ]
            || presented.zoom_bits != self.camera.zoom.to_bits()
            || presented.size_bits != [size[0].to_bits(), size[1].to_bits()]
            || presented.selection.as_slice() != self.selection.as_slice()
            || presented.tool != self.tool
            || presented.drag != self.drag_summary()
    }

    pub fn mark_presented(&mut self, size: [f32; 2]) {
        // Reuse the snapshot storage so presenting with a selection
        // does not allocate a fresh vector every frame.
        let drag = self.drag_summary();
        let presented = self.presented.get_or_insert_with(|| Presented {
            doc_version: 0,
            origin_bits: [0; 2],
            zoom_bits: 0,
            size_bits: [0; 2],
            selection: Vec::new(),
            tool: self.tool,
            drag: DragSummary::None,
        });
        presented.doc_version = self.doc.version;
        presented.origin_bits = [
            self.camera.origin.x.to_bits(),
            self.camera.origin.y.to_bits(),
        ];
        presented.zoom_bits = self.camera.zoom.to_bits();
        presented.size_bits = [size[0].to_bits(), size[1].to_bits()];
        presented.selection.clear();
        presented.selection.extend_from_slice(&self.selection);
        presented.tool = self.tool;
        presented.drag = drag;
    }

    pub fn hit_node(&mut self, world: Vec2) -> Option<NodeId> {
        self.grid.ensure(&self.doc);
        let tol = 6. / self.camera.zoom.max(0.01);
        // The tolerance reaches across cell boundaries, so query the
        // expanded rectangle instead of only the pointer cell.
        let mut candidates = std::mem::take(&mut self.scratch);
        self.grid.query_rect(
            world - Vec2::new(tol, tol),
            world + Vec2::new(tol, tol),
            &mut candidates,
        );
        let mut hit = None;
        for &index in candidates.iter().rev() {
            let node = &self.doc.nodes[index];
            if node.contains(world, tol) {
                hit = Some(node.id);
                break;
            }
        }
        self.scratch = candidates;
        hit
    }

    pub fn handle_points(&self, node: &Node) -> [(Handle8, Vec2); 8] {
        let c = node.xform.corners();
        let edges = [
            (c[0] + c[1]) * 0.5,
            (c[1] + c[2]) * 0.5,
            (c[2] + c[3]) * 0.5,
            (c[3] + c[0]) * 0.5,
        ];
        [
            (Handle8::Nw, c[0]),
            (Handle8::N, edges[0]),
            (Handle8::Ne, c[1]),
            (Handle8::E, edges[1]),
            (Handle8::Se, c[2]),
            (Handle8::S, edges[2]),
            (Handle8::Sw, c[3]),
            (Handle8::W, edges[3]),
        ]
    }

    pub fn rotate_handle_screen(&self, node: &Node) -> Vec2 {
        let top = self.to_screen((node.xform.corners()[0] + node.xform.corners()[1]) * 0.5);
        Vec2::new(top.x, top.y - 28.)
    }

    pub fn handle_at(&self, screen: Vec2) -> Option<HitKind> {
        let node = self.single()?;
        let rotate = self.rotate_handle_screen(node);
        if (screen - rotate).len() <= 9. {
            return Some(HitKind::Rotate);
        }
        for (handle, world) in self.handle_points(node) {
            if (screen - self.to_screen(world)).len() <= 8. {
                return Some(HitKind::Resize(handle));
            }
        }
        None
    }

    fn select_only(&mut self, id: NodeId) {
        self.selection.clear();
        self.selection.push(id);
    }

    fn toggle_select(&mut self, id: NodeId) {
        if let Some(position) = self.selection.iter().position(|seen| *seen == id) {
            self.selection.remove(position);
        } else {
            self.selection.push(id);
        }
    }

    /// Indices covered by the selection in one document pass: every
    /// selected node plus the descendants a selected container
    /// carries. Children follow their parent contiguously, so an
    /// ancestor stack tracks coverage without pairwise searches.
    fn covered_indices(&self) -> Vec<usize> {
        let mut selected: Vec<NodeId> = self.selection.clone();
        selected.sort_unstable();
        selected.dedup();
        let mut covered = Vec::new();
        // Ancestor ids of the current node, root first.
        let mut stack: Vec<NodeId> = Vec::new();
        let mut covered_depth: Option<usize> = None;
        for (index, node) in self.doc.nodes.iter().enumerate() {
            while stack.last().copied() != node.parent {
                if stack.pop().is_none() {
                    break;
                }
            }
            let depth = stack.len();
            if covered_depth.is_some_and(|root| depth <= root) {
                covered_depth = None;
            }
            if covered_depth.is_some() {
                covered.push(index);
            } else if selected.binary_search(&node.id).is_ok() {
                covered.push(index);
                covered_depth = Some(depth);
            }
            stack.push(node.id);
        }
        covered
    }

    fn move_starts(&self) -> Vec<(usize, Vec2)> {
        self.covered_indices()
            .into_iter()
            .map(|index| (index, self.doc.nodes[index].xform.origin))
            .collect()
    }

    fn apply_move_starts(&mut self, starts: &[(usize, Vec2)], delta: Vec2) {
        let mut changed = false;
        for &(index, origin) in starts {
            if let Some(node) = self.doc.nodes.get_mut(index) {
                let next = origin + delta;
                if node.xform.origin != next {
                    node.xform.origin = next;
                    changed = true;
                }
            }
        }
        if changed {
            self.doc.touch();
        }
    }

    fn cancel_drag(&mut self, revert: bool) {
        match &self.drag {
            Drag::Move { starts, .. } if revert => {
                // Restoring goes through absolute origins stored at drag
                // start. Sizes and rotations never changed under Move.
                let mut touched = false;
                for (index, origin) in starts.clone() {
                    if let Some(node) = self.doc.nodes.get_mut(index)
                        && node.xform.origin != origin
                    {
                        node.xform.origin = origin;
                        touched = true;
                    }
                }
                if touched {
                    self.doc.touch();
                }
            }
            Drag::Resize {
                id,
                start,
                start_anchors,
                ..
            } if revert => {
                let (id, start, anchors) = (*id, *start, start_anchors.clone());
                if let Some(node) = self.doc.get_mut(id) {
                    let mut changed = node.xform != start;
                    node.xform = start;
                    if let (Kind::Path { anchors: live, .. }, Some(saved)) =
                        (&mut node.kind, anchors)
                        && *live != saved
                    {
                        *live = saved;
                        changed = true;
                    }
                    if changed {
                        self.doc.touch();
                    }
                }
            }
            Drag::Rotate {
                id, start_rotation, ..
            } if revert => {
                let (id, rotation) = (*id, *start_rotation);
                if let Some(node) = self.doc.get_mut(id)
                    && node.xform.rotation != rotation
                {
                    node.xform.rotation = rotation;
                    self.doc.touch();
                }
            }
            _ => {}
        }
        self.drag = Drag::None;
    }

    fn resized(start: Xform, handle: Handle8, pointer: Vec2, start_pointer: Vec2) -> Xform {
        let delta_local = (pointer - start_pointer).rotate(-start.rotation);
        let mut size = start.size;
        if handle.east() {
            size.x = (start.size.x + delta_local.x).max(MIN_SIZE);
        }
        if handle.west() {
            size.x = (start.size.x - delta_local.x).max(MIN_SIZE);
        }
        if handle.south() {
            size.y = (start.size.y + delta_local.y).max(MIN_SIZE);
        }
        if handle.north() {
            size.y = (start.size.y - delta_local.y).max(MIN_SIZE);
        }
        let anchor_old = Vec2::new(
            if handle.west() {
                start.size.x * 0.5
            } else if handle.east() {
                -start.size.x * 0.5
            } else {
                0.
            },
            if handle.north() {
                start.size.y * 0.5
            } else if handle.south() {
                -start.size.y * 0.5
            } else {
                0.
            },
        );
        let anchor_world = start.center() + anchor_old.rotate(start.rotation);
        let anchor_new = Vec2::new(
            if handle.west() {
                size.x * 0.5
            } else if handle.east() {
                -size.x * 0.5
            } else {
                0.
            },
            if handle.north() {
                size.y * 0.5
            } else if handle.south() {
                -size.y * 0.5
            } else {
                0.
            },
        );
        let center = anchor_world - anchor_new.rotate(start.rotation);
        Xform {
            origin: center - size * 0.5,
            size,
            rotation: start.rotation,
        }
    }

    fn create_kind(&mut self, tool: Tool) -> Kind {
        match tool {
            Tool::Frame => Kind::Frame,
            Tool::Rect => Kind::Rect,
            Tool::Ellipse => Kind::Ellipse,
            Tool::Line => Kind::Line,
            Tool::Text => Kind::Text {
                content: "Text".to_string(),
                size: 3.,
                align: Align::Left,
            },
            _ => Kind::Rect,
        }
    }

    fn default_size(tool: Tool) -> Vec2 {
        match tool {
            Tool::Frame => Vec2::new(480., 320.),
            Tool::Line => Vec2::new(200., 4.),
            Tool::Text => Vec2::new(220., 36.),
            Tool::Ellipse => Vec2::new(140., 140.),
            _ => Vec2::new(160., 110.),
        }
    }

    fn finish_create(&mut self, tool: Tool, start: Vec2, cur: Vec2, square: bool) {
        let mut size = Vec2::new((cur.x - start.x).abs(), (cur.y - start.y).abs());
        let mut origin = Vec2::new(start.x.min(cur.x), start.y.min(cur.y));
        let mut line_rotation = 0f32;
        if tool == Tool::Line {
            let delta = cur - start;
            let len = delta.len();
            if len >= 2. {
                // A line node runs through its center at its rotation,
                // so the drag endpoints become center, length and angle.
                size = Vec2::new(len.max(MIN_SIZE), 4.);
                origin = (start + cur) * 0.5 - Vec2::new(len * 0.5, 2.);
                line_rotation = delta.y.atan2(delta.x);
            }
        }
        if square && tool != Tool::Line {
            // Keep the drag start as the fixed corner: expand along
            // the drag direction, then derive the origin from it.
            let side = size.x.max(size.y);
            let end = Vec2::new(
                start.x + side * if cur.x >= start.x { 1. } else { -1. },
                start.y + side * if cur.y >= start.y { 1. } else { -1. },
            );
            origin = Vec2::new(start.x.min(end.x), start.y.min(end.y));
            size = Vec2::new(side, side);
        }
        if size.x < 2. || size.y < 2. {
            size = Self::default_size(tool);
            origin = start;
        }
        size.x = size.x.max(MIN_SIZE);
        size.y = size.y.max(MIN_SIZE);
        let Some(id) = self.doc.mint() else { return };
        let kind = self.create_kind(tool);
        let mut node = Node::new(id, kind.label(), kind, Xform::new(origin, size));
        node.xform.rotation = line_rotation;
        let color = PALETTE[self.next_color % PALETTE.len()];
        self.next_color = self.next_color.wrapping_add(1);
        match &node.kind {
            Kind::Frame => {
                node.fill = Some([255, 255, 255, 255]);
            }
            Kind::Line => {
                node.stroke = Some(Stroke { color, width: 4. });
            }
            Kind::Text { .. } => {
                node.fill = Some([238, 245, 255, 255]);
            }
            _ => {
                node.fill = Some(color);
            }
        }
        let parent = if matches!(tool, Tool::Frame) {
            None
        } else {
            self.grid.ensure(&self.doc);
            let mut query = Vec::new();
            self.grid.query_rect(start, start, &mut query);
            query
                .iter()
                .rev()
                .copied()
                .find(|&index| {
                    let candidate = &self.doc.nodes[index];
                    matches!(candidate.kind, Kind::Frame) && candidate.contains(start, 0.)
                })
                .map(|index| self.doc.nodes[index].id)
        };
        match parent {
            Some(parent) => {
                let _ = self.doc.add_child(parent, node);
            }
            None => {
                self.doc.add_top(node);
            }
        }
        self.select_only(id);
        self.tool = Tool::Move;
    }

    fn finish_marquee(&mut self, start: Vec2, cur: Vec2, additive: bool) {
        let lo = Vec2::new(start.x.min(cur.x), start.y.min(cur.y));
        let hi = Vec2::new(start.x.max(cur.x), start.y.max(cur.y));
        self.grid.ensure(&self.doc);
        let mut candidates = std::mem::take(&mut self.scratch);
        self.grid.query_rect(lo, hi, &mut candidates);
        let mut found: Vec<NodeId> = Vec::new();
        for &index in &candidates {
            let Some(node) = self.doc.nodes.get(index) else {
                continue;
            };
            if matches!(node.kind, Kind::Group) || node.locked || !node.visible {
                continue;
            }
            let (nlo, nhi) = node.xform.aabb();
            if nhi.x >= lo.x && nhi.y >= lo.y && nlo.x <= hi.x && nlo.y <= hi.y {
                found.push(node.id);
            }
        }
        self.scratch = candidates;
        if additive {
            let mut existing = self.selection.clone();
            existing.sort_unstable();
            for id in found {
                if existing.binary_search(&id).is_err() {
                    self.selection.push(id);
                }
            }
        } else {
            self.selection = found;
        }
    }

    /// Step every selected subtree one sibling toward the front or
    /// back. Processing in document order against the step direction
    /// keeps selected siblings from swapping with each other.
    pub fn step_selection(&mut self, forward: bool) {
        let mut ids = self.covered_roots();
        if forward {
            ids.reverse();
        }
        // A run at the sibling boundary stays together: when the
        // leading root cannot step, roots behind it whose next
        // sibling is blocked must not swap past it.
        let mut blocked: Vec<NodeId> = Vec::new();
        for id in ids {
            let Some(index) = self.doc.index(id) else {
                continue;
            };
            let next_sibling = self
                .doc
                .sibling(index, forward)
                .map(|at| self.doc.nodes[at].id);
            if next_sibling.is_some_and(|sibling| blocked.contains(&sibling))
                || !self.doc.step_layer(id, forward)
            {
                blocked.push(id);
            }
        }
    }

    /// Selected nodes with no selected ancestor, in document order.
    fn covered_roots(&self) -> Vec<NodeId> {
        let mut selected: Vec<NodeId> = self.selection.clone();
        selected.sort_unstable();
        selected.dedup();
        let mut roots = Vec::new();
        let mut stack: Vec<NodeId> = Vec::new();
        let mut covered_depth: Option<usize> = None;
        for node in &self.doc.nodes {
            while stack.last().copied() != node.parent {
                if stack.pop().is_none() {
                    break;
                }
            }
            let depth = stack.len();
            if covered_depth.is_some_and(|root| depth <= root) {
                covered_depth = None;
            }
            if covered_depth.is_none() && selected.binary_search(&node.id).is_ok() {
                roots.push(node.id);
                covered_depth = Some(depth);
            }
            stack.push(node.id);
        }
        roots
    }

    /// Structural edits reorder or remove nodes; a live drag holds
    /// node indices that would then point at unrelated nodes. End
    /// the drag at its current position before editing structure.
    fn end_drag_for_structural_edit(&mut self) {
        if self.drag.is_active() {
            self.cancel_drag(false);
        }
    }

    pub fn delete_selection(&mut self) {
        if self.selection.is_empty() {
            return;
        }
        let ids = std::mem::take(&mut self.selection);
        self.doc.remove_many(&ids);
    }

    fn cycle_selection(&mut self, reverse: bool) {
        let ids: Vec<NodeId> = self
            .doc
            .nodes
            .iter()
            .filter(|node| node.visible && !node.locked && !matches!(node.kind, Kind::Group))
            .map(|node| node.id)
            .collect();
        if ids.is_empty() {
            self.selection.clear();
            return;
        }
        let current = match self.selection.as_slice() {
            [only] => ids.iter().position(|id| id == only),
            _ => None,
        };
        let next = match current {
            None if reverse => ids[ids.len() - 1],
            None => ids[0],
            Some(at) if reverse => ids[(at + ids.len() - 1) % ids.len()],
            Some(at) => ids[(at + 1) % ids.len()],
        };
        self.select_only(next);
    }

    pub fn input(&mut self, event: InputEvent, size: [f32; 2]) {
        match event {
            InputEvent::PointerEnter { position } | InputEvent::PointerMotion { position } => {
                self.pointer = Vec2::new(position[0], position[1]);
                let world = self.pointer_world();
                let shift = self.shift_held();
                match &mut self.drag {
                    Drag::Pan {
                        start_screen,
                        start_origin,
                    } => {
                        // The grabbed document point stays under the
                        // pointer, so the origin moves against it.
                        self.camera.origin = *start_origin
                            - (self.pointer - *start_screen) * (1. / self.camera.zoom);
                        self.camera.clamp_zoom();
                    }
                    Drag::Move {
                        start_world,
                        starts,
                    } => {
                        let delta = world - *start_world;
                        let mut changed = false;
                        for (index, origin) in starts.iter() {
                            if let Some(node) = self.doc.nodes.get_mut(*index) {
                                let next = *origin + delta;
                                if node.xform.origin != next {
                                    node.xform.origin = next;
                                    changed = true;
                                }
                            }
                        }
                        if changed {
                            self.doc.touch();
                        }
                    }
                    Drag::Resize {
                        id,
                        handle,
                        start_world,
                        start,
                        ..
                    } => {
                        let next = Self::resized(*start, *handle, world, *start_world);
                        if let Some(node) = self.doc.get_mut(*id)
                            && node.xform != next
                        {
                            if let Kind::Path { anchors, .. } = &mut node.kind {
                                let ratio = Vec2::new(
                                    next.size.x / node.xform.size.x,
                                    next.size.y / node.xform.size.y,
                                );
                                for anchor in anchors.iter_mut() {
                                    anchor.pos =
                                        Vec2::new(anchor.pos.x * ratio.x, anchor.pos.y * ratio.y);
                                    if let Some(handle) = &mut anchor.in_handle {
                                        *handle = Vec2::new(handle.x * ratio.x, handle.y * ratio.y);
                                    }
                                    if let Some(handle) = &mut anchor.out_handle {
                                        *handle = Vec2::new(handle.x * ratio.x, handle.y * ratio.y);
                                    }
                                }
                            }
                            node.xform = next;
                            self.doc.touch();
                        }
                    }
                    Drag::Rotate {
                        id,
                        start_pointer_angle,
                        start_rotation,
                    } => {
                        let Some(node) = self.doc.get(*id).map(|node| node.xform.center()) else {
                            return;
                        };
                        let angle = (world.y - node.y).atan2(world.x - node.x);
                        let mut rotation = *start_rotation + (angle - *start_pointer_angle);
                        if shift {
                            let step = std::f32::consts::PI / 12.;
                            rotation = (rotation / step).round() * step;
                        }
                        if let Some(node) = self.doc.get_mut(*id)
                            && node.xform.rotation != rotation
                        {
                            node.xform.rotation = rotation;
                            self.doc.touch();
                        }
                    }
                    Drag::Create { cur_world, .. } => *cur_world = world,
                    Drag::Marquee { cur_world, .. } => *cur_world = world,
                    Drag::None => {}
                }
            }
            InputEvent::PointerLeave => {
                self.cancel_drag(false);
            }
            InputEvent::PointerButton {
                button,
                pressed: true,
            } => {
                let world = self.pointer_world();
                // Only buttons with a release handler may start a pan,
                // or a right-button press would stick the drag.
                if button == PointerButton::MIDDLE
                    || (button == PointerButton::LEFT && (self.space || self.tool == Tool::Hand))
                {
                    self.drag = Drag::Pan {
                        start_screen: self.pointer,
                        start_origin: self.camera.origin,
                    };
                    return;
                }
                if button != PointerButton::LEFT {
                    return;
                }
                match self.tool {
                    Tool::Zoom => {
                        let factor = if self.shift_held() { 0.8 } else { 1.25 };
                        self.camera.zoom_at(
                            self.pointer,
                            Vec2::new(0., 0.),
                            Self::canvas_size_vec(size),
                            factor,
                        );
                    }
                    Tool::Frame | Tool::Rect | Tool::Ellipse | Tool::Line | Tool::Text => {
                        self.drag = Drag::Create {
                            tool: self.tool,
                            start_world: world,
                            cur_world: world,
                            square: self.shift_held(),
                        };
                    }
                    Tool::Move | Tool::Hand => {
                        if self.tool == Tool::Move
                            && let Some(hit) = self.handle_at(self.pointer)
                        {
                            self.begin_handle_drag(hit, world);
                            return;
                        }
                        match self.hit_node(world) {
                            Some(id) => {
                                if self.shift_held() {
                                    self.toggle_select(id);
                                    if !self.selection.contains(&id) {
                                        return;
                                    }
                                } else if !self.selection.contains(&id) {
                                    self.select_only(id);
                                }
                                let starts = self.move_starts();
                                self.drag = Drag::Move {
                                    start_world: world,
                                    starts,
                                };
                            }
                            None => {
                                self.drag = Drag::Marquee {
                                    start_world: world,
                                    cur_world: world,
                                    additive: self.shift_held(),
                                };
                            }
                        }
                    }
                }
            }
            InputEvent::PointerButton {
                button: PointerButton::MIDDLE,
                pressed: false,
            } => {
                if matches!(self.drag, Drag::Pan { .. }) {
                    self.drag = Drag::None;
                }
            }
            InputEvent::PointerButton {
                button: PointerButton::LEFT,
                pressed: false,
            } => match std::mem::replace(&mut self.drag, Drag::None) {
                Drag::Create {
                    tool,
                    start_world,
                    cur_world,
                    square,
                } => self.finish_create(tool, start_world, cur_world, square),
                Drag::Marquee {
                    start_world,
                    cur_world,
                    additive,
                } => self.finish_marquee(start_world, cur_world, additive),
                _ => {}
            },
            InputEvent::PointerButton { .. } => {}
            InputEvent::PointerAxis { axis, value } => {
                if !value.is_finite() || value == 0. {
                    return;
                }
                let canvas = Self::canvas_size_vec(size);
                if self.ctrl_held() {
                    let factor = 0.9f32.powf(value / 15.);
                    self.camera
                        .zoom_at(self.pointer, Vec2::new(0., 0.), canvas, factor);
                } else {
                    let delta = Vec2::new(
                        if axis == PointerAxis::HORIZONTAL {
                            value
                        } else {
                            0.
                        },
                        if axis == PointerAxis::VERTICAL {
                            value
                        } else {
                            0.
                        },
                    );
                    self.camera.origin = self.camera.origin + delta * (1. / self.camera.zoom);
                    self.camera.clamp_zoom();
                }
            }
            InputEvent::KeyboardLeave | InputEvent::Reset => {
                self.cancel_drag(true);
                self.shift_l = false;
                self.shift_r = false;
                self.ctrl_l = false;
                self.ctrl_r = false;
                self.space = false;
            }
            InputEvent::KeyboardEnter => {}
            InputEvent::HeldKey { key } => self.set_modifier(key, true),
            InputEvent::Key { key, pressed } => {
                self.set_modifier(key, pressed);
                if pressed {
                    self.key_action(key, size);
                }
            }
            InputEvent::Text(_) => {}
        }
    }

    fn set_modifier(&mut self, key: Key, down: bool) {
        match key {
            Key::LEFT_SHIFT => self.shift_l = down,
            Key::RIGHT_SHIFT => self.shift_r = down,
            Key::LEFT_CONTROL => self.ctrl_l = down,
            Key::RIGHT_CONTROL => self.ctrl_r = down,
            Key::SPACE => self.space = down,
            _ => {}
        }
    }

    fn begin_handle_drag(&mut self, hit: HitKind, world: Vec2) {
        let Some(node) = self.single().map(|node| {
            let anchors = match &node.kind {
                Kind::Path { anchors, .. } => Some(anchors.clone()),
                _ => None,
            };
            (node.id, node.xform, anchors)
        }) else {
            return;
        };
        let (id, xform, start_anchors) = node;
        self.drag = match hit {
            HitKind::Resize(handle) => Drag::Resize {
                id,
                handle,
                start_world: world,
                start: xform,
                start_anchors,
            },
            HitKind::Rotate => {
                let center = xform.center();
                Drag::Rotate {
                    id,
                    start_pointer_angle: (world.y - center.y).atan2(world.x - center.x),
                    start_rotation: xform.rotation,
                }
            }
        };
    }

    fn key_action(&mut self, key: Key, size: [f32; 2]) {
        if self.ctrl_held() {
            match key {
                Key::Q => self.quit = true,
                Key::EQUAL => {
                    let canvas = Self::canvas_size_vec(size);
                    let center = canvas * 0.5;
                    self.camera.zoom_at(center, Vec2::new(0., 0.), canvas, 1.2);
                }
                Key::MINUS => {
                    let canvas = Self::canvas_size_vec(size);
                    let center = canvas * 0.5;
                    self.camera
                        .zoom_at(center, Vec2::new(0., 0.), canvas, 1. / 1.2);
                }
                Key::DIGIT_0 => {
                    let canvas = Self::canvas_size_vec(size);
                    let center = canvas * 0.5;
                    let factor = 1. / self.camera.zoom;
                    self.camera
                        .zoom_at(center, Vec2::new(0., 0.), canvas, factor);
                }
                Key::DIGIT_1 if self.shift_held() => self.fit_all(size),
                Key::RIGHT_BRACE => {
                    self.end_drag_for_structural_edit();
                    self.step_selection(true);
                }
                Key::LEFT_BRACE => {
                    self.end_drag_for_structural_edit();
                    self.step_selection(false);
                }
                _ => {}
            }
            return;
        }
        if let Some(tool) = Tool::from_key(key) {
            self.tool = tool;
            return;
        }
        match key {
            Key::ESCAPE => {
                if self.drag.is_active() {
                    self.cancel_drag(true);
                } else {
                    self.selection.clear();
                    self.tool = Tool::Move;
                }
            }
            Key::TAB => self.cycle_selection(self.shift_held()),
            Key::DELETE | Key::BACKSPACE => {
                self.end_drag_for_structural_edit();
                self.delete_selection();
            }
            Key::LEFT | Key::RIGHT | Key::UP | Key::DOWN => {
                let step = if self.shift_held() { 10. } else { 1. };
                let delta = match key {
                    Key::LEFT => Vec2::new(-step, 0.),
                    Key::RIGHT => Vec2::new(step, 0.),
                    Key::UP => Vec2::new(0., -step),
                    _ => Vec2::new(0., step),
                };
                let starts = self.move_starts();
                self.apply_move_starts(&starts, delta);
            }
            Key::EQUAL => {
                let canvas = Self::canvas_size_vec(size);
                self.camera
                    .zoom_at(canvas * 0.5, Vec2::new(0., 0.), canvas, 1.2);
            }
            Key::MINUS => {
                let canvas = Self::canvas_size_vec(size);
                self.camera
                    .zoom_at(canvas * 0.5, Vec2::new(0., 0.), canvas, 1. / 1.2);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use risco::PointerButton;

    const SIZE: [f32; 2] = [900., 650.];

    include!("../shared/events.rs");

    fn press(editor: &mut Editor, which: Key) {
        editor.input(key(which, true), SIZE);
        editor.input(key(which, false), SIZE);
    }

    fn at(editor: &mut Editor, position: [f32; 2]) {
        editor.input(enter(position), SIZE);
    }

    fn click(editor: &mut Editor, position: [f32; 2]) {
        at(editor, position);
        editor.input(button(PointerButton::LEFT, true), SIZE);
        editor.input(button(PointerButton::LEFT, false), SIZE);
    }

    fn screen(editor: &Editor, world: Vec2) -> [f32; 2] {
        let point = editor.to_screen(world);
        [point.x, point.y]
    }

    fn hero(editor: &Editor) -> &Node {
        editor.doc.nodes.iter().find(|n| n.name == "Hero").unwrap()
    }

    #[test]
    fn click_selects_topmost_and_empty_click_clears_via_marquee() {
        let mut editor = Editor::new(demo_document());
        editor.fit_all(SIZE);
        let point = screen(&editor, Vec2::new(200., 250.));
        click(&mut editor, point);
        let hero_id = hero(&editor).id;
        assert_eq!(editor.selection, vec![hero_id]);
        // A fresh press on empty canvas starts a marquee that replaces
        // the selection only on release.
        at(&mut editor, [20., 20.]);
        editor.input(button(PointerButton::LEFT, true), SIZE);
        assert_eq!(editor.selection.len(), 1);
        editor.input(button(PointerButton::LEFT, false), SIZE);
        assert!(editor.selection.is_empty());
    }

    #[test]
    fn drag_moves_frame_children_once() {
        let mut editor = Editor::new(demo_document());
        editor.fit_all(SIZE);
        let home_id = editor
            .doc
            .nodes
            .iter()
            .find(|n| n.name == "Home")
            .unwrap()
            .id;
        let title_origin = editor
            .doc
            .nodes
            .iter()
            .find(|n| n.name == "Title")
            .unwrap()
            .xform
            .origin;
        editor.selection = vec![home_id];
        let start = screen(&editor, Vec2::new(30., 30.));
        at(&mut editor, start);
        editor.input(button(PointerButton::LEFT, true), SIZE);
        let moved = screen(&editor, Vec2::new(80., 60.));
        editor.input(motion(moved), SIZE);
        editor.input(button(PointerButton::LEFT, false), SIZE);
        let title = editor.doc.nodes.iter().find(|n| n.name == "Title").unwrap();
        assert!((title.xform.origin.x - (title_origin.x + 50.)).abs() < 0.01);
        assert!((title.xform.origin.y - (title_origin.y + 30.)).abs() < 0.01);
    }

    #[test]
    fn resize_corner_clamps_to_minimum_and_keeps_anchor() {
        let mut editor = Editor::new(demo_document());
        editor.fit_all(SIZE);
        let hero_id = hero(&editor).id;
        editor.selection = vec![hero_id];
        let node = hero(&editor).clone();
        let se = editor.to_screen(node.xform.corners()[2]);
        at(&mut editor, [se.x, se.y]);
        editor.input(button(PointerButton::LEFT, true), SIZE);
        assert!(matches!(editor.drag, Drag::Resize { .. }));
        // Drag far past the north west corner. The size clamps and the
        // north west corner stays fixed in world space.
        let past = editor.to_screen(Vec2::new(-5000., -5000.));
        editor.input(motion([past.x, past.y]), SIZE);
        editor.input(button(PointerButton::LEFT, false), SIZE);
        let after = hero(&editor);
        assert_eq!(after.xform.size.x, MIN_SIZE);
        assert_eq!(after.xform.origin, node.xform.origin);
    }

    #[test]
    fn rotate_with_shift_snaps_to_fifteen_degrees() {
        let mut editor = Editor::new(demo_document());
        editor.fit_all(SIZE);
        let hero_id = hero(&editor).id;
        editor.selection = vec![hero_id];
        let handle = editor.rotate_handle_screen(hero(&editor));
        at(&mut editor, [handle.x, handle.y]);
        editor.input(button(PointerButton::LEFT, true), SIZE);
        assert!(matches!(editor.drag, Drag::Rotate { .. }));
        editor.input(key(Key::LEFT_SHIFT, true), SIZE);
        let center = hero(&editor).xform.center();
        let target = screen(&editor, Vec2::new(center.x + 100., center.y + 20.));
        editor.input(motion(target), SIZE);
        editor.input(button(PointerButton::LEFT, false), SIZE);
        editor.input(key(Key::LEFT_SHIFT, false), SIZE);
        let rotation = hero(&editor).xform.rotation;
        let step = std::f32::consts::PI / 12.;
        let quotient = rotation / step;
        assert!((quotient - quotient.round()).abs() < 1e-3, "{rotation}");
    }

    #[test]
    fn create_drag_and_plain_click_insert_shapes() {
        let mut editor = Editor::new(Document::empty("t"));
        editor.camera = Camera2 {
            origin: Vec2::new(0., 0.),
            zoom: 1.,
        };
        press(&mut editor, Key::R);
        assert_eq!(editor.tool, Tool::Rect);
        at(&mut editor, [100., 80.]);
        editor.input(button(PointerButton::LEFT, true), SIZE);
        editor.input(motion([260., 190.]), SIZE);
        editor.input(button(PointerButton::LEFT, false), SIZE);
        assert_eq!(editor.doc.nodes.len(), 1);
        let first = &editor.doc.nodes[0];
        assert_eq!(first.xform.origin, Vec2::new(100., 80.));
        assert_eq!(first.xform.size, Vec2::new(160., 110.));
        assert_eq!(editor.tool, Tool::Move);
        press(&mut editor, Key::O);
        click(&mut editor, [400., 300.]);
        assert_eq!(editor.doc.nodes.len(), 2);
        assert_eq!(editor.doc.nodes[1].xform.size, Vec2::new(140., 140.));
    }

    #[test]
    fn wheel_pans_and_ctrl_wheel_zooms() {
        let mut editor = Editor::new(demo_document());
        at(&mut editor, [450., 325.]);
        let before = editor.camera;
        editor.input(axis(PointerAxis::VERTICAL, 30.), SIZE);
        assert_eq!(editor.camera.origin.y, before.origin.y + 30. / before.zoom);
        editor.input(key(Key::LEFT_CONTROL, true), SIZE);
        editor.input(axis(PointerAxis::VERTICAL, -15.), SIZE);
        editor.input(key(Key::LEFT_CONTROL, false), SIZE);
        assert!(editor.camera.zoom > before.zoom);
        let anchored = editor
            .camera
            .to_world(Vec2::new(450., 325.), Vec2::new(0., 0.));
        assert!((anchored.x - 450.).abs() < 60.);
    }

    #[test]
    fn delete_removes_the_whole_subtree_and_pure_motion_stays_clean() {
        let mut editor = Editor::new(demo_document());
        editor.fit_all(SIZE);
        editor.mark_presented(SIZE);
        assert!(!editor.visual_dirty(SIZE));
        at(&mut editor, [123., 456.]);
        editor.input(motion([200., 400.]), SIZE);
        assert!(!editor.visual_dirty(SIZE));
        let home_id = editor
            .doc
            .nodes
            .iter()
            .find(|n| n.name == "Home")
            .unwrap()
            .id;
        editor.selection = vec![home_id];
        assert!(editor.visual_dirty(SIZE));
        press(&mut editor, Key::DELETE);
        assert!(editor.doc.get(home_id).is_none());
        assert!(editor.doc.nodes.iter().all(|n| n.name != "Hero"));
        assert!(editor.selection.is_empty());
    }

    #[test]
    fn escape_cancels_a_move_drag_back_to_its_start() {
        let mut editor = Editor::new(demo_document());
        editor.fit_all(SIZE);
        let hero_id = hero(&editor).id;
        editor.selection = vec![hero_id];
        let origin = hero(&editor).xform.origin;
        let start = screen(&editor, origin + Vec2::new(20., 20.));
        at(&mut editor, start);
        editor.input(button(PointerButton::LEFT, true), SIZE);
        let moved = screen(&editor, origin + Vec2::new(120., 90.));
        editor.input(motion(moved), SIZE);
        assert_ne!(hero(&editor).xform.origin, origin);
        press(&mut editor, Key::ESCAPE);
        assert_eq!(hero(&editor).xform.origin, origin);
        assert!(matches!(editor.drag, Drag::None));
    }

    #[test]
    fn middle_button_pan_ends_on_middle_release() {
        let mut editor = Editor::new(demo_document());
        editor.fit_all(SIZE);
        at(&mut editor, [450., 325.]);
        editor.input(button(PointerButton::MIDDLE, true), SIZE);
        editor.input(motion([500., 350.]), SIZE);
        let moved_origin = editor.camera.origin;
        editor.input(button(PointerButton::MIDDLE, false), SIZE);
        editor.input(motion([650., 450.]), SIZE);
        assert_eq!(editor.camera.origin, moved_origin);
        assert!(matches!(editor.drag, Drag::None));
    }

    #[test]
    fn line_drag_builds_the_node_from_its_endpoints() {
        let mut editor = Editor::new(Document::empty("t"));
        press(&mut editor, Key::L);
        at(&mut editor, [100., 100.]);
        editor.input(button(PointerButton::LEFT, true), SIZE);
        editor.input(motion([500., 100.]), SIZE);
        editor.input(button(PointerButton::LEFT, false), SIZE);
        let line = &editor.doc.nodes[0];
        assert!(matches!(line.kind, Kind::Line));
        assert_eq!(line.xform.center(), Vec2::new(300., 100.));
        assert_eq!(line.xform.size.x, 400.);
        assert_eq!(line.xform.rotation, 0.);
        press(&mut editor, Key::L);
        at(&mut editor, [100., 100.]);
        editor.input(button(PointerButton::LEFT, true), SIZE);
        editor.input(motion([300., 300.]), SIZE);
        editor.input(button(PointerButton::LEFT, false), SIZE);
        let diagonal = &editor.doc.nodes[1];
        assert_eq!(diagonal.xform.center(), Vec2::new(200., 200.));
        assert!((diagonal.xform.rotation - std::f32::consts::FRAC_PI_4).abs() < 1e-5);
        assert!((diagonal.xform.size.x - 282.84).abs() < 0.01);
    }

    #[test]
    fn resizing_a_path_scales_its_anchors() {
        let mut editor = Editor::new(demo_document());
        editor.fit_all(SIZE);
        let blob = editor
            .doc
            .nodes
            .iter()
            .find(|node| node.name == "Blob path")
            .unwrap()
            .clone();
        let Kind::Path { anchors, .. } = &blob.kind else {
            unreachable!()
        };
        let first_before = anchors[0].pos;
        let old_size = blob.xform.size;
        editor.selection = vec![blob.id];
        let corner = blob.xform.corners()[2];
        let at_corner = editor.to_screen(corner);
        at(&mut editor, [at_corner.x, at_corner.y]);
        editor.input(button(PointerButton::LEFT, true), SIZE);
        let target = editor.to_screen(corner + Vec2::new(100., 50.));
        editor.input(motion([target.x, target.y]), SIZE);
        editor.input(button(PointerButton::LEFT, false), SIZE);
        let after = editor.doc.get(blob.id).unwrap();
        let Kind::Path { anchors, .. } = &after.kind else {
            unreachable!()
        };
        let expect = Vec2::new(
            first_before.x * after.xform.size.x / old_size.x,
            first_before.y * after.xform.size.y / old_size.y,
        );
        assert!((anchors[0].pos.x - expect.x).abs() < 0.01);
        assert!((anchors[0].pos.y - expect.y).abs() < 0.01);
        assert!(anchors[0].pos.x > first_before.x);
    }

    #[test]
    fn tab_cycles_and_arrows_nudge() {
        let mut editor = Editor::new(demo_document());
        press(&mut editor, Key::TAB);
        assert_eq!(editor.selection.len(), 1);
        let id = editor.selection[0];
        let before = editor.doc.get(id).unwrap().xform.origin;
        press(&mut editor, Key::RIGHT);
        assert_eq!(
            editor.doc.get(id).unwrap().xform.origin,
            Vec2::new(before.x + 1., before.y)
        );
        press(&mut editor, Key::TAB);
        assert_ne!(editor.selection[0], id);
    }

    #[test]
    fn pan_keeps_the_grabbed_point_under_the_pointer() {
        let mut editor = Editor::new(demo_document());
        editor.fit_all(SIZE);
        at(&mut editor, [450., 325.]);
        let grabbed = editor
            .camera
            .to_world(Vec2::new(450., 325.), Vec2::new(0., 0.));
        editor.input(button(PointerButton::MIDDLE, true), SIZE);
        editor.input(motion([550., 375.]), SIZE);
        let under = editor
            .camera
            .to_world(Vec2::new(550., 375.), Vec2::new(0., 0.));
        assert!((under.x - grabbed.x).abs() < 0.01 && (under.y - grabbed.y).abs() < 0.01);
        editor.input(button(PointerButton::MIDDLE, false), SIZE);
    }

    #[test]
    fn square_create_keeps_the_start_corner_fixed() {
        let mut editor = Editor::new(Document::empty("t"));
        press(&mut editor, Key::R);
        editor.input(key(Key::LEFT_SHIFT, true), SIZE);
        at(&mut editor, [100., 100.]);
        editor.input(button(PointerButton::LEFT, true), SIZE);
        editor.input(motion([50., 20.]), SIZE);
        editor.input(button(PointerButton::LEFT, false), SIZE);
        editor.input(key(Key::LEFT_SHIFT, false), SIZE);
        let node = &editor.doc.nodes[0];
        assert_eq!(node.xform.size, Vec2::new(80., 80.));
        assert_eq!(node.xform.origin, Vec2::new(20., 20.));
    }

    #[test]
    fn escape_restores_path_anchors_after_resize() {
        let mut editor = Editor::new(demo_document());
        editor.fit_all(SIZE);
        let blob = editor
            .doc
            .nodes
            .iter()
            .find(|node| node.name == "Blob path")
            .unwrap()
            .clone();
        editor.selection = vec![blob.id];
        let corner = editor.to_screen(blob.xform.corners()[2]);
        at(&mut editor, [corner.x, corner.y]);
        editor.input(button(PointerButton::LEFT, true), SIZE);
        let target = editor.to_screen(blob.xform.corners()[2] + Vec2::new(120., 60.));
        editor.input(motion([target.x, target.y]), SIZE);
        assert_ne!(editor.doc.get(blob.id).unwrap().kind, blob.kind);
        press(&mut editor, Key::ESCAPE);
        let after = editor.doc.get(blob.id).unwrap();
        assert_eq!(after.kind, blob.kind);
        assert_eq!(after.xform, blob.xform);
    }

    #[test]
    fn hit_test_reaches_across_grid_cells_within_tolerance() {
        let mut doc = Document::empty("t");
        let id = doc.mint().unwrap();
        let mut node = Node::new(
            id,
            "rule",
            Kind::Line,
            Xform::new(Vec2::new(100., 260.), Vec2::new(400., 4.)),
        );
        node.stroke = Some(Stroke {
            color: [255, 255, 255, 255],
            width: 4.,
        });
        doc.add_top(node);
        let mut editor = Editor::new(doc);
        editor.camera = Camera2 {
            origin: Vec2::new(0., 0.),
            zoom: 0.5,
        };
        // Pointer sits in the cell above the line, inside tolerance.
        assert_eq!(editor.hit_node(Vec2::new(200., 255.)), Some(id));
    }

    #[test]
    fn step_selection_moves_sibling_runs_together() {
        let mut doc = Document::empty("t");
        let mut ids = Vec::new();
        for name in ["a", "b", "c", "d"] {
            let id = doc.mint().unwrap();
            doc.add_top(Node::new(
                id,
                name,
                Kind::Rect,
                Xform::new(Vec2::new(0., 0.), Vec2::new(10., 10.)),
            ));
            ids.push(id);
        }
        let mut editor = Editor::new(doc);
        editor.selection = vec![ids[0], ids[1]];
        editor.step_selection(true);
        let names: Vec<&str> = editor.doc.nodes.iter().map(|n| n.name.as_str()).collect();
        assert_eq!(names, ["c", "a", "b", "d"]);
        editor.step_selection(false);
        let names: Vec<&str> = editor.doc.nodes.iter().map(|n| n.name.as_str()).collect();
        assert_eq!(names, ["a", "b", "c", "d"]);
        // A run against the boundary stays together instead of
        // swapping its trailing member past the blocked leader.
        editor.selection = vec![ids[2], ids[3]];
        editor.step_selection(true);
        let names: Vec<&str> = editor.doc.nodes.iter().map(|n| n.name.as_str()).collect();
        assert_eq!(names, ["a", "b", "c", "d"]);
        editor.selection = vec![ids[0], ids[1]];
        editor.step_selection(false);
        let names: Vec<&str> = editor.doc.nodes.iter().map(|n| n.name.as_str()).collect();
        assert_eq!(names, ["a", "b", "c", "d"]);
    }

    #[test]
    fn hand_pan_follows_the_pointer_and_right_button_never_pans() {
        let mut editor = Editor::new(Document::empty("t"));
        press(&mut editor, Key::H);
        at(&mut editor, [100., 100.]);
        editor.input(button(PointerButton::RIGHT, true), SIZE);
        assert!(matches!(editor.drag, Drag::None));
        editor.input(button(PointerButton::LEFT, true), SIZE);
        editor.input(motion([150., 130.]), SIZE);
        assert_eq!(editor.camera.origin, Vec2::new(-50., -30.));
        editor.input(button(PointerButton::LEFT, false), SIZE);
        assert!(matches!(editor.drag, Drag::None));
    }

    #[test]
    fn presented_snapshot_reuses_its_selection_storage() {
        let mut editor = Editor::new(demo_document());
        editor.selection = editor.doc.nodes.iter().take(3).map(|n| n.id).collect();
        editor.mark_presented(SIZE);
        let ptr = editor.presented.as_ref().unwrap().selection.as_ptr();
        editor.mark_presented(SIZE);
        assert_eq!(editor.presented.as_ref().unwrap().selection.as_ptr(), ptr);
        assert!(!editor.visual_dirty(SIZE));
    }
}
