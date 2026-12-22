use crate::layout::{self, InspectorButton, SliderKind, TopButton};
use crate::model::*;
use risco::{BitmapFont, Color, InputEvent, Key, PointerAxis, PointerButton};

pub const PALETTE: [Color; 6] = [
    [87, 248, 206, 255],
    [37, 168, 229, 255],
    [255, 193, 109, 255],
    [255, 134, 120, 255],
    [163, 126, 248, 255],
    [238, 245, 255, 255],
];

const INK: Color = [24, 24, 28, 255];

pub const SWATCHES: [Color; 12] = [
    [255, 255, 255, 255],
    [220, 220, 225, 255],
    [160, 160, 165, 255],
    [40, 40, 45, 255],
    [255, 90, 80, 255],
    [255, 170, 60, 255],
    [87, 248, 206, 255],
    [80, 200, 120, 255],
    [37, 168, 229, 255],
    [80, 120, 255, 255],
    [163, 126, 248, 255],
    [255, 110, 180, 255],
];

pub const INSPECTOR_BUTTONS: [InspectorButton; 19] = [
    InspectorButton::BringForward,
    InspectorButton::SendBackward,
    InspectorButton::Duplicate,
    InspectorButton::Group,
    InspectorButton::Ungroup,
    InspectorButton::Delete,
    InspectorButton::Align(AlignMode::Left),
    InspectorButton::Align(AlignMode::CenterX),
    InspectorButton::Align(AlignMode::Right),
    InspectorButton::Align(AlignMode::Top),
    InspectorButton::Align(AlignMode::CenterY),
    InspectorButton::Align(AlignMode::Bottom),
    InspectorButton::DistributeH,
    InspectorButton::DistributeV,
    InspectorButton::TextLeft,
    InspectorButton::TextCenter,
    InspectorButton::TextRight,
    InspectorButton::FillNone,
    InspectorButton::StrokeNone,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldId {
    DocName,
    NodeName,
    X,
    Y,
    W,
    H,
    Rotation,
    Opacity,
    Radius,
    StrokeWidth,
    FontSize,
    TextContent,
}

impl FieldId {
    pub const ORDER: [Self; 12] = [
        Self::DocName,
        Self::NodeName,
        Self::X,
        Self::Y,
        Self::W,
        Self::H,
        Self::Rotation,
        Self::Opacity,
        Self::Radius,
        Self::StrokeWidth,
        Self::FontSize,
        Self::TextContent,
    ];

    pub fn index(self) -> usize {
        Self::ORDER
            .iter()
            .position(|candidate| *candidate == self)
            .unwrap_or(0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Focus {
    Canvas,
    Field(FieldId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Move,
    Frame,
    Rect,
    Ellipse,
    Line,
    Polygon,
    Star,
    Pen,
    Image,
    Text,
    Hand,
    Zoom,
}

impl Tool {
    pub const ORDER: [Self; 12] = [
        Self::Move,
        Self::Frame,
        Self::Rect,
        Self::Ellipse,
        Self::Line,
        Self::Polygon,
        Self::Star,
        Self::Pen,
        Self::Image,
        Self::Text,
        Self::Hand,
        Self::Zoom,
    ];

    pub fn from_key(key: Key) -> Option<Self> {
        Some(match key {
            Key::V => Self::Move,
            Key::F => Self::Frame,
            Key::R => Self::Rect,
            Key::O => Self::Ellipse,
            Key::L => Self::Line,
            Key::P => Self::Pen,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlignMode {
    Left,
    CenterX,
    Right,
    Top,
    CenterY,
    Bottom,
}

/// Descendant state at handle-drag start. Group/frame handles move
/// the whole subtree, and each motion rebuilds descendants from
/// this snapshot so repeated motions do not compound.
#[derive(Clone, Debug, PartialEq)]
pub struct SubtreeStart {
    index: usize,
    xform: Xform,
    anchors: Option<Vec<Anchor>>,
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
        subtree: Vec<SubtreeStart>,
    },
    Rotate {
        id: NodeId,
        start_pointer_angle: f32,
        start_rotation: f32,
        start: Xform,
        subtree: Vec<SubtreeStart>,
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
    PenNew,
    PenAnchor {
        id: NodeId,
        index: usize,
        start_world: Vec2,
        start_anchor: Anchor,
        start: Xform,
        /// Whole path at drag start. Refitting bounds rebases every
        /// anchor, so each motion rebuilds from this snapshot and
        /// cancelling restores it exactly.
        start_anchors: Vec<Anchor>,
    },
    PenHandle {
        id: NodeId,
        index: usize,
        out: bool,
        start_world: Vec2,
        start_anchor: Anchor,
        start: Xform,
        start_anchors: Vec<Anchor>,
    },
}

impl Drag {
    pub fn is_active(&self) -> bool {
        !matches!(self, Self::None)
    }
}

#[derive(Clone, Debug)]
pub struct PenState {
    pub anchors: Vec<Anchor>,
}

/// Caret and selection anchor shared by inspector fields and
/// canvas text editing. Offsets are byte positions in the edited
/// string. An anchor equal to the caret is an empty selection,
/// which is how a click leaves the state ready for a drag.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EditState {
    pub caret: usize,
    pub anchor: Option<usize>,
}

impl EditState {
    pub fn new(caret: usize) -> Self {
        Self {
            caret,
            anchor: None,
        }
    }

    pub fn range(&self, len: usize) -> (usize, usize) {
        let caret = self.caret.min(len);
        match self.anchor {
            Some(anchor) => {
                let anchor = anchor.min(len);
                (anchor.min(caret), anchor.max(caret))
            }
            None => (caret, caret),
        }
    }

    pub fn select_all(&mut self, len: usize) {
        self.anchor = Some(0);
        self.caret = len;
    }

    pub fn collapse(&mut self, at: usize) {
        self.caret = at;
        self.anchor = None;
    }

    pub fn extend_to(&mut self, at: usize) {
        if self.anchor.is_none() {
            self.anchor = Some(self.caret);
        }
        self.caret = at;
    }

    pub fn select_range(&mut self, lo: usize, hi: usize) {
        self.anchor = Some(lo);
        self.caret = hi;
    }
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

/// Start of the word at or before `at`, skipping the separator
/// run first, as Ctrl+Left lands.
fn prev_word_boundary(text: &str, at: usize) -> usize {
    let mut pos = at.min(text.len());
    while pos > 0 {
        let prev = Editor::prev_char_boundary(text, pos);
        if is_word_char(text[prev..pos].chars().next().unwrap_or(' ')) {
            break;
        }
        pos = prev;
    }
    while pos > 0 {
        let prev = Editor::prev_char_boundary(text, pos);
        if !is_word_char(text[prev..pos].chars().next().unwrap_or(' ')) {
            break;
        }
        pos = prev;
    }
    pos
}

/// Start of the next word after `at`, as Ctrl+Right lands: the
/// rest of the current word and its separators are skipped.
fn next_word_boundary(text: &str, at: usize) -> usize {
    let at = at.min(text.len());
    let mut pos = at;
    while pos < text.len() {
        let next = Editor::next_char_boundary(text, pos);
        if !is_word_char(text[pos..next].chars().next().unwrap_or(' ')) {
            break;
        }
        pos = next;
    }
    while pos < text.len() {
        let next = Editor::next_char_boundary(text, pos);
        if is_word_char(text[pos..next].chars().next().unwrap_or(' ')) {
            break;
        }
        pos = next;
    }
    pos
}

fn word_range_at(text: &str, at: usize) -> (usize, usize) {
    let at = at.min(text.len());
    if at >= text.len() {
        let lo = prev_word_boundary(text, at);
        return (lo, at);
    }
    let ch = text[at..].chars().next().unwrap_or(' ');
    if !is_word_char(ch) {
        // On a separator, select the separator run itself so a
        // double-click there still gives a visible selection.
        let mut lo = at;
        while lo > 0 {
            let prev = Editor::prev_char_boundary(text, lo);
            if is_word_char(text[prev..lo].chars().next().unwrap_or(' ')) {
                break;
            }
            lo = prev;
        }
        let mut hi = at;
        while hi < text.len() {
            let next = Editor::next_char_boundary(text, hi);
            if is_word_char(text[hi..next].chars().next().unwrap_or(' ')) {
                break;
            }
            hi = next;
        }
        return (lo, hi);
    }
    let mut hi = at;
    while hi < text.len() {
        let next = Editor::next_char_boundary(text, hi);
        if !is_word_char(text[hi..next].chars().next().unwrap_or(' ')) {
            break;
        }
        hi = next;
    }
    (prev_word_boundary(text, at), hi)
}

#[derive(Clone, Debug)]
pub struct TextEdit {
    pub id: NodeId,
    pub edit: EditState,
    before: Document,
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
    PenNew(Vec2),
    PenEdit(Vec2),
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
    pen: (usize, [u32; 2]),
    text: (i64, i64, i64),
    guides: usize,
    focus: i64,
    edit_buffer: String,
    field_error: bool,
    field_edit: EditState,
    layer_scroll: usize,
    slider: bool,
    status: String,
    dirty: bool,
    snap: bool,
    hover_row: i64,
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
    pub pen: Option<PenState>,
    pub text_edit: Option<TextEdit>,
    pub snap_enabled: bool,
    pub snap_guides: Vec<(bool, f32)>,
    pub font: BitmapFont<'static>,
    pub focus: Focus,
    pub edit_buffer: String,
    /// Caret and selection for the focused field. Focusing puts
    /// the caret at the end with nothing selected, like other
    /// programs; Ctrl+A selects the whole value on demand.
    pub field_edit: EditState,
    /// Per-field undo snapshots (buffer plus caret state) so
    /// Ctrl+Z inside a field reverts typing without touching
    /// the document undo stack before the field commits.
    field_undo: Vec<(String, EditState)>,
    field_redo: Vec<(String, EditState)>,
    field_drag: bool,
    text_drag: bool,
    pub field_error: bool,
    pub layer_scroll: usize,
    last_layer_selection: Vec<NodeId>,
    /// Active slider gesture: kind, node, and the value at
    /// press time so Escape can cancel and restore it.
    pub slider: Option<(SliderKind, NodeId, f32)>,
    pub route: &'static str,
    pub doc_path: Option<std::path::PathBuf>,
    pub status: String,
    saved_version: Option<u64>,
    canvas_origin: Vec2,
    last_size: [f32; 2],
    shift_l: bool,
    shift_r: bool,
    alt_l: bool,
    alt_r: bool,
    ctrl_l: bool,
    ctrl_r: bool,
    space: bool,
    next_color: usize,
    presented: Option<Presented>,
    scratch: Vec<usize>,
    snap_scratch: SnapScratch,
    undo: Vec<Document>,
    redo: Vec<Document>,
    drag_snapshot: Option<Document>,
    clipboard: Vec<Vec<Node>>,
    paste_count: u32,
    last_press: Option<(Vec2, std::time::Instant)>,
    version_counter: u64,
}

fn clamp_origin(origin: Vec2) -> Vec2 {
    Vec2::new(
        origin.x.clamp(-ORIGIN_LIMIT, ORIGIN_LIMIT),
        origin.y.clamp(-ORIGIN_LIMIT, ORIGIN_LIMIT),
    )
}

fn clamp_size(size: Vec2) -> Vec2 {
    Vec2::new(
        size.x.clamp(MIN_SIZE, SIZE_LIMIT),
        size.y.clamp(MIN_SIZE, SIZE_LIMIT),
    )
}

/// Child size and relative rotation after a container resize.
/// The child's basis vectors scale independently in the container
/// frame; rotating the size diagonal instead lets its components
/// cancel (a 100x200 child at 45 degrees collapsed to 1x300 when
/// the frame tripled in width). Shear cannot be represented in
/// an Xform, so the new rotation follows the scaled x axis and
/// each dimension is its basis vector's length.
fn scaled_child(size: Vec2, relative: f32, ratio: Vec2) -> (Vec2, f32) {
    let (sin, cos) = relative.sin_cos();
    let axis_x = Vec2::new(size.x * cos * ratio.x, size.x * sin * ratio.y);
    let axis_y = Vec2::new(-size.y * sin * ratio.x, size.y * cos * ratio.y);
    (
        clamp_size(Vec2::new(axis_x.len(), axis_y.len())),
        axis_x.y.atan2(axis_x.x),
    )
}

fn write_tmp(path: &std::path::Path, contents: &str) -> std::io::Result<std::path::PathBuf> {
    use std::io::Write;
    // Exclusive creation keeps a precreated symlink at the
    // predictable temp name from redirecting the write. Each
    // collision retries under a suffixed name.
    for attempt in 0..16_u32 {
        let candidate = if attempt == 0 {
            path.to_path_buf()
        } else {
            let mut name = path.as_os_str().to_owned();
            name.push(format!(".{attempt}"));
            std::path::PathBuf::from(name)
        };
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&candidate) {
            Ok(mut file) => {
                if let Err(error) = file.write_all(contents.as_bytes()) {
                    drop(file);
                    let _ = std::fs::remove_file(&candidate);
                    return Err(error);
                }
                return Ok(candidate);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "no free temporary file name",
    ))
}

/// Write via a same-directory temporary file and rename, so a
/// failed write never truncates the previous document.
pub(crate) fn write_atomic(path: &std::path::Path, contents: &str) -> std::io::Result<()> {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "atelier".to_string());
    let tmp = path.with_file_name(format!(".{name}.tmp{}", std::process::id()));
    let mut written = None;
    let result = write_tmp(&tmp, contents).and_then(|candidate| {
        written = Some(candidate.clone());
        // Preserve the destination's permissions across the
        // rename; a fresh temp file would otherwise widen a
        // mode-0600 document to the umask default.
        if let Ok(metadata) = std::fs::metadata(path) {
            let _ = std::fs::set_permissions(&candidate, metadata.permissions());
        }
        std::fs::rename(&candidate, path)
    });
    if result.is_err()
        && let Some(candidate) = written
    {
        let _ = std::fs::remove_file(candidate);
    }
    result
}

/// Scale a descendant path's anchors by a container resize. Anchor
/// coordinates live in the child's own frame, so the container-axis
/// ratios apply between rotations by the child's relative angle;
/// scaling the local axes directly stretches a rotated child's
/// curve along the wrong axis.
fn scale_descendant_anchors(
    anchors: &mut [Anchor],
    old_size: Vec2,
    new_size: Vec2,
    old_relative: f32,
    new_relative: f32,
    ratio: Vec2,
) {
    // Into the container frame with the old rotation, scale,
    // then back into the child's frame with its new rotation:
    // scaled_child may have turned the child, and converting
    // back with the old angle would rotate the curve twice.
    let map = |point: Vec2| {
        let offset = (point - old_size * 0.5).rotate(old_relative);
        let scaled = Vec2::new(offset.x * ratio.x, offset.y * ratio.y);
        new_size * 0.5 + scaled.rotate(-new_relative)
    };
    for anchor in anchors.iter_mut() {
        anchor.pos = map(anchor.pos);
        if let Some(handle) = &mut anchor.in_handle {
            *handle = map(*handle);
        }
        if let Some(handle) = &mut anchor.out_handle {
            *handle = map(*handle);
        }
    }
}

fn history_cap(nodes: usize) -> usize {
    if nodes > 2000 {
        8
    } else if nodes > 200 {
        32
    } else {
        100
    }
}

impl Editor {
    pub fn new(doc: Document) -> Self {
        let version_counter = doc.version;
        let saved_version = Some(doc.version);
        let font = BitmapFont::new(&crate::GLYPHS, Some('?')).expect("shared glyph table is valid");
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
            pen: None,
            text_edit: None,
            snap_enabled: true,
            snap_guides: Vec::new(),
            font,
            focus: Focus::Canvas,
            edit_buffer: String::with_capacity(48),
            field_edit: EditState::default(),
            field_undo: Vec::new(),
            field_redo: Vec::new(),
            field_drag: false,
            text_drag: false,
            field_error: false,
            layer_scroll: 0,
            last_layer_selection: Vec::new(),
            slider: None,
            route: "Vulkan",
            doc_path: None,
            status: String::new(),
            saved_version,
            canvas_origin: Vec2::new(0., 0.),
            last_size: [0., 0.],
            shift_l: false,
            shift_r: false,
            alt_l: false,
            alt_r: false,
            ctrl_l: false,
            ctrl_r: false,
            space: false,
            next_color: 0,
            presented: None,
            scratch: Vec::new(),
            snap_scratch: SnapScratch::default(),
            undo: Vec::new(),
            redo: Vec::new(),
            drag_snapshot: None,
            clipboard: Vec::new(),
            paste_count: 0,
            last_press: None,
            version_counter,
        }
    }

    pub fn shift_held(&self) -> bool {
        self.shift_l || self.shift_r
    }

    pub fn ctrl_held(&self) -> bool {
        self.ctrl_l || self.ctrl_r
    }

    pub fn alt_held(&self) -> bool {
        self.alt_l || self.alt_r
    }

    pub fn is_dragging(&self) -> bool {
        self.drag.is_active() || self.pen.is_some() || self.text_edit.is_some()
    }

    pub fn single(&self) -> Option<&Node> {
        match self.selection.as_slice() {
            [id] => self.doc.get(*id),
            _ => None,
        }
    }

    pub fn sync_layout(&mut self, size: [f32; 2]) {
        self.last_size = size;
        self.canvas_origin = layout::compute(size).canvas_origin();
    }

    pub fn canvas_origin(&self) -> Vec2 {
        self.canvas_origin
    }

    pub fn fit_all(&mut self, size: [f32; 2]) {
        self.sync_layout(size);
        let canvas = layout::compute(size).canvas_size();
        if let Some((lo, hi)) = self.doc.union_all_aabb() {
            self.camera.fit(lo, hi, canvas);
        }
        self.fitted = true;
    }

    pub fn to_screen(&self, world: Vec2) -> Vec2 {
        self.camera.to_screen(world, self.canvas_origin)
    }

    fn pointer_world(&self) -> Vec2 {
        self.camera.to_world(self.pointer, self.canvas_origin)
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
            Drag::PenNew => DragSummary::PenNew(self.pointer_world()),
            Drag::PenAnchor { .. } | Drag::PenHandle { .. } => {
                DragSummary::PenEdit(self.pointer_world())
            }
        }
    }

    fn pen_summary(&self) -> (usize, [u32; 2]) {
        match &self.pen {
            Some(pen) => {
                let last = pen.anchors.last().map(|anchor| anchor.pos);
                let out = pen.anchors.last().and_then(|anchor| anchor.out_handle);
                match (last, out) {
                    (Some(pos), Some(handle)) => {
                        (pen.anchors.len(), [pos.x.to_bits(), handle.x.to_bits()])
                    }
                    (Some(pos), None) => (pen.anchors.len(), [pos.x.to_bits(), pos.y.to_bits()]),
                    _ => (pen.anchors.len(), [0, 0]),
                }
            }
            None => (0, [0, 0]),
        }
    }

    fn text_summary(&self) -> (i64, i64, i64) {
        match &self.text_edit {
            Some(edit) => (
                i64::from(edit.id.get()),
                edit.edit.caret as i64,
                edit.edit.anchor.map_or(-1, |anchor| anchor as i64),
            ),
            None => (-1, -1, -1),
        }
    }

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
            || presented.pen != self.pen_summary()
            || presented.text != self.text_summary()
            || presented.guides != self.snap_guides.len()
            || presented.focus != self.focus_index()
            || presented.edit_buffer != self.edit_buffer
            || presented.field_error != self.field_error
            || presented.field_edit != self.field_edit
            || presented.layer_scroll != self.layer_scroll
            || presented.slider != self.slider.is_some()
            || presented.status != self.status
            || presented.dirty != self.is_dirty()
            || presented.snap != self.snap_enabled
            || presented.hover_row != self.hover_row(size)
    }

    /// Cursor shape for the current pointer position: text over
    /// editable fields and active canvas text, a pointing hand
    /// over chrome controls, move over the canvas in move and
    /// hand tools, and the platform default elsewhere.
    pub fn hover_cursor(&self, size: [f32; 2]) -> risco::CursorShape {
        use risco::CursorShape;
        if self.text_edit.is_some() {
            let world = self.pointer_world();
            let inside = self.text_edit.as_ref().is_some_and(|edit| {
                self.doc
                    .get(edit.id)
                    .is_some_and(|node| node.contains(world, 0.))
            });
            if inside {
                return CursorShape::Text;
            }
        }
        let layout_now = layout::compute(size);
        for field in FieldId::ORDER {
            let rect = if field == FieldId::DocName {
                let rect = layout_now.doc_name_rect();
                (rect.size.width > 0.).then_some(rect)
            } else {
                layout_now.inspector_field_rect(field)
            };
            if rect.is_some_and(|rect| {
                layout::rect_contains(rect, self.pointer) && self.field_applicable(field)
            }) {
                return CursorShape::Text;
            }
        }
        if layout_now.in_chrome(self.pointer) {
            return CursorShape::Pointer;
        }
        if layout_now.in_canvas(self.pointer) && matches!(self.tool, Tool::Move | Tool::Hand) {
            return CursorShape::Move;
        }
        CursorShape::Default
    }

    fn hover_row(&self, size: [f32; 2]) -> i64 {
        let layout_now = layout::compute(size);
        let Some(rows) = layout_now.layers_rows_rect() else {
            return -1;
        };
        if !layout::rect_contains(rows, self.pointer) {
            return -1;
        }
        ((self.pointer.y - rows.origin.y) / layout::ROW_H) as i64
    }

    pub fn mark_presented(&mut self, size: [f32; 2]) {
        // Reuse the snapshot storage so presenting with a selection
        // does not allocate a fresh vector every frame.
        let drag = self.drag_summary();
        let pen = self.pen_summary();
        let text = self.text_summary();
        let guides = self.snap_guides.len();
        let focus = self.focus_index();
        let dirty = self.is_dirty();
        let hover_row = self.hover_row(size);
        let presented = self.presented.get_or_insert_with(|| Presented {
            doc_version: 0,
            origin_bits: [0; 2],
            zoom_bits: 0,
            size_bits: [0; 2],
            selection: Vec::new(),
            tool: self.tool,
            drag: DragSummary::None,
            pen: (0, [0, 0]),
            text: (-1, -1, -1),
            guides: 0,
            focus: 0,
            edit_buffer: String::new(),
            field_error: false,
            field_edit: EditState::default(),
            layer_scroll: 0,
            slider: false,
            status: String::new(),
            dirty: false,
            snap: false,
            hover_row: -1,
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
        presented.pen = pen;
        presented.text = text;
        presented.guides = guides;
        presented.focus = focus;
        presented.edit_buffer.clone_from(&self.edit_buffer);
        presented.field_error = self.field_error;
        presented.field_edit = self.field_edit;
        presented.layer_scroll = self.layer_scroll;
        presented.slider = self.slider.is_some();
        presented.snap = self.snap_enabled;
        presented.hover_row = hover_row;
        presented.status.clone_from(&self.status);
        presented.dirty = dirty;
    }

    pub fn is_dirty(&self) -> bool {
        self.saved_version != Some(self.doc.version)
    }

    fn default_doc_path(&self) -> std::path::PathBuf {
        self.doc_path
            .clone()
            .unwrap_or_else(|| std::path::PathBuf::from("atelier.atelier"))
    }

    pub fn save_document(&mut self) {
        let path = self.default_doc_path();
        let text = match crate::file::serialize_checked(&self.doc) {
            Ok(text) => text,
            Err(message) => {
                self.status = format!("Save failed: {message}");
                return;
            }
        };
        match write_atomic(&path, &text) {
            Ok(()) => {
                self.saved_version = Some(self.doc.version);
                self.status = format!("Saved {}", path.display());
                self.doc_path = Some(path);
            }
            Err(error) => self.status = format!("Save failed: {error}"),
        }
    }

    pub fn open_document(&mut self) {
        let path = self.default_doc_path();
        let loaded = std::fs::read_to_string(&path)
            .map_err(|error| error.to_string())
            .and_then(|text| crate::file::parse(&text).map_err(|error| error.to_string()));
        match loaded {
            Ok(doc) => {
                self.doc = doc;
                self.grid = crate::model::SpatialGrid::default();
                // A reopened file parses to the same version every
                // time. Assign a revision fresher than anything
                // presented so far and drop the presented key, or
                // an externally changed file can look unchanged.
                self.version_counter = self
                    .version_counter
                    .max(self.doc.version)
                    .wrapping_add(1)
                    .max(1);
                self.doc.version = self.version_counter;
                self.saved_version = Some(self.doc.version);
                self.presented = None;
                self.slider = None;
                self.selection.clear();
                self.undo.clear();
                self.redo.clear();
                self.drag = Drag::None;
                self.drag_snapshot = None;
                self.pen = None;
                self.text_edit = None;
                self.focus = Focus::Canvas;
                self.fitted = false;
                self.layer_scroll = 0;
                self.status = format!("Opened {}", path.display());
                self.doc_path = Some(path);
            }
            Err(error) => self.status = format!("Open failed: {error}"),
        }
    }

    pub fn export_svg(&mut self) {
        let path = self.default_doc_path().with_extension("svg");
        match write_atomic(&path, &crate::file::export_svg(&self.doc)) {
            Ok(()) => self.status = format!("Exported {}", path.display()),
            Err(error) => self.status = format!("Export failed: {error}"),
        }
    }

    fn push_history(&mut self, snapshot: Document) {
        let cap = history_cap(self.doc.nodes.len());
        self.undo.push(snapshot);
        if self.undo.len() > cap {
            // The cap shrinks as the document grows; trim all excess,
            // not one snapshot per push.
            let excess = self.undo.len() - cap;
            self.undo.drain(..excess);
        }
        self.redo.clear();
    }

    fn push_undo_before(&mut self) {
        // Any edit recorded while a drag is active must commit
        // the gesture first, or releasing the drag later pushes
        // its older snapshot above this one and reverses their
        // undo order. Centralized here so every edit path
        // (nudge, paste, inspector, structural) is covered.
        self.end_drag_for_structural_edit();
        // A recorded edit finalizes any slider gesture: its
        // snapshot stays as that gesture's undo entry, and Escape
        // can no longer cancel it by popping the newest entry.
        self.slider = None;
        let snapshot = self.doc.clone();
        self.push_history(snapshot);
    }

    fn begin_drag_snapshot(&mut self) {
        if self.drag_snapshot.is_none() {
            self.drag_snapshot = Some(self.doc.clone());
        }
    }

    fn commit_drag_snapshot(&mut self) {
        if let Some(snapshot) = self.drag_snapshot.take()
            && snapshot.version != self.doc.version
        {
            self.push_history(snapshot);
        }
    }

    pub fn undo(&mut self) {
        // An active drag's starting document lives only in the
        // drag snapshot. Commit the gesture first so undo reverts
        // the gesture itself, not the preceding completed edit.
        self.end_drag_for_structural_edit();
        let Some(previous) = self.undo.pop() else {
            return;
        };
        let current = std::mem::replace(&mut self.doc, previous);
        let replaced_version = current.version;
        self.redo.push(current);
        self.after_history_jump(replaced_version);
    }

    pub fn redo(&mut self) {
        self.end_drag_for_structural_edit();
        let Some(next) = self.redo.pop() else {
            return;
        };
        let current = std::mem::replace(&mut self.doc, next);
        let replaced_version = current.version;
        self.undo.push(current);
        self.after_history_jump(replaced_version);
    }

    fn after_history_jump(&mut self, replaced_version: u64) {
        // Restored snapshots carry old versions, and ordinary edits
        // advance doc.version past version_counter. The fresh
        // revision must clear both, or undo plus a new edit drained
        // in one redraw can land back on the presented version and
        // leave the frame and the spatial grid stale.
        self.version_counter = self
            .version_counter
            .max(replaced_version)
            .max(self.doc.version)
            .wrapping_add(1)
            .max(1);
        self.doc.version = self.version_counter;
        self.drag = Drag::None;
        self.drag_snapshot = None;
        self.slider = None;
        self.saved_version = None;
        self.pen = None;
        self.text_edit = None;
        self.snap_guides.clear();
        // Sorted membership, not a document scan per selected id:
        // a stress selection surviving undo is quadratic otherwise.
        let mut live: Vec<NodeId> = self.doc.nodes.iter().map(|node| node.id).collect();
        live.sort_unstable();
        self.selection.retain(|id| live.binary_search(id).is_ok());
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
                hit = Some(index);
                break;
            }
        }
        self.scratch = candidates;
        let index = hit?;
        // A click on a group member selects the outermost group so
        // the group stays reachable after deselection. Clicking
        // again while the group is selected enters to the member.
        let mut group = None;
        let mut parent = self.doc.nodes[index].parent;
        while let Some(id) = parent {
            let Some(at) = self.doc.index(id) else { break };
            // A locked ancestor freezes the whole subtree:
            // promoting the hit or entering the member would
            // let an ordinary drag modify locked geometry.
            if self.doc.nodes[at].locked {
                return None;
            }
            if matches!(self.doc.nodes[at].kind, Kind::Group) {
                group = Some(id);
            }
            parent = self.doc.nodes[at].parent;
        }
        match group {
            Some(id) if !self.selection.contains(&id) => Some(id),
            _ => Some(self.doc.nodes[index].id),
        }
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
                let next = clamp_origin(origin + delta);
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

    fn subtree_starts(&self, id: NodeId) -> Vec<SubtreeStart> {
        let Some(index) = self.doc.index(id) else {
            return Vec::new();
        };
        let (start, end) = self.doc.subtree_range(index);
        self.doc.nodes[start + 1..end]
            .iter()
            .enumerate()
            .map(|(offset, node)| SubtreeStart {
                index: start + 1 + offset,
                xform: node.xform,
                anchors: match &node.kind {
                    Kind::Path { anchors, .. } => Some(anchors.clone()),
                    _ => None,
                },
            })
            .collect()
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
                subtree,
                ..
            } if revert => {
                let (id, start, anchors) = (*id, *start, start_anchors.clone());
                for saved in subtree {
                    if let Some(node) = self.doc.nodes.get_mut(saved.index) {
                        node.xform = saved.xform;
                        if let (Kind::Path { anchors, .. }, Some(kept)) =
                            (&mut node.kind, &saved.anchors)
                        {
                            anchors.clone_from(kept);
                        }
                    }
                }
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
                id,
                start_rotation,
                subtree,
                ..
            } if revert => {
                let (id, rotation) = (*id, *start_rotation);
                for saved in subtree {
                    if let Some(node) = self.doc.nodes.get_mut(saved.index) {
                        node.xform = saved.xform;
                        if let (Kind::Path { anchors, .. }, Some(kept)) =
                            (&mut node.kind, &saved.anchors)
                        {
                            anchors.clone_from(kept);
                        }
                    }
                }
                if let Some(node) = self.doc.get_mut(id)
                    && node.xform.rotation != rotation
                {
                    node.xform.rotation = rotation;
                    self.doc.touch();
                }
            }
            Drag::PenAnchor {
                id,
                start,
                start_anchors,
                ..
            }
            | Drag::PenHandle {
                id,
                start,
                start_anchors,
                ..
            } if revert => {
                let (id, start, saved) = (*id, *start, start_anchors.clone());
                if let Some(node) = self.doc.get_mut(id) {
                    node.xform = start;
                    if let Kind::Path { anchors, .. } = &mut node.kind {
                        *anchors = saved;
                    }
                    self.doc.touch();
                }
            }
            _ => {}
        }
        self.drag = Drag::None;
        self.snap_guides.clear();
        if revert {
            self.drag_snapshot = None;
        } else {
            self.commit_drag_snapshot();
        }
    }

    pub fn resized(start: Xform, handle: Handle8, pointer: Vec2, start_pointer: Vec2) -> Xform {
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
        // Clamp before anchoring: at the size limit the unclamped
        // width would move the opposite edge.
        let size = clamp_size(size);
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
            origin: clamp_origin(center - size * 0.5),
            size,
            rotation: start.rotation,
        }
    }

    fn frame_at(&mut self, world: Vec2) -> Option<NodeId> {
        self.grid.ensure(&self.doc);
        let mut query = Vec::new();
        self.grid.query_rect(world, world, &mut query);
        query.iter().rev().copied().find_map(|index| {
            let candidate = &self.doc.nodes[index];
            (matches!(candidate.kind, Kind::Frame) && candidate.contains(world, 0.))
                .then_some(candidate.id)
        })
    }

    fn create_kind(tool: Tool) -> Kind {
        match tool {
            Tool::Frame => Kind::Frame,
            Tool::Rect => Kind::Rect,
            Tool::Ellipse => Kind::Ellipse,
            Tool::Line => Kind::Line,
            Tool::Polygon => Kind::Polygon {
                sides: Sides::new(6),
            },
            Tool::Star => Kind::Star {
                points: Sides::new(5),
                inner_ratio: 0.45,
            },
            Tool::Image => Kind::Image,
            Tool::Text => Kind::Text {
                content: String::new(),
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
            Tool::Image => Vec2::new(220., 160.),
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
        size = clamp_size(size);
        origin = clamp_origin(origin);
        let Some(id) = self.doc.mint() else { return };
        self.push_undo_before();
        let kind = Self::create_kind(tool);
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
            Kind::Image => {
                node.fill = Some([255, 255, 255, 255]);
            }
            _ => {
                node.fill = Some(color);
            }
        }
        let is_text = matches!(node.kind, Kind::Text { .. });
        let parent = if matches!(tool, Tool::Frame) {
            None
        } else {
            self.frame_at(start)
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
        if is_text {
            self.start_text_edit(id, 0);
        }
    }

    fn finish_marquee(&mut self, start: Vec2, cur: Vec2, additive: bool) {
        // A press-release without a real drag is an empty click,
        // not a marquee: bounding-box intersection would select
        // shapes the precise hit test just missed (an ellipse's
        // transparent corner) instead of clearing the selection.
        if (cur - start).len() * self.camera.zoom < 3. {
            if !additive {
                self.selection.clear();
            }
            return;
        }
        let lo = Vec2::new(start.x.min(cur.x), start.y.min(cur.y));
        let hi = Vec2::new(start.x.max(cur.x), start.y.max(cur.y));
        self.grid.ensure(&self.doc);
        let mut candidates = std::mem::take(&mut self.scratch);
        self.grid.query_rect(lo, hi, &mut candidates);
        let locked = self.locked_subtrees();
        let mut found: Vec<NodeId> = Vec::new();
        for &index in &candidates {
            let Some(node) = self.doc.nodes.get(index) else {
                continue;
            };
            if matches!(node.kind, Kind::Group)
                || locked.get(index).copied().unwrap_or(false)
                || !node.visible
            {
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
    /// back. Maximal runs of adjacent selected siblings move as one
    /// block past the next sibling subtree; a run already at the
    /// boundary stays put instead of swapping its own members.
    /// One document pass finds the runs, so stepping a stress
    /// selection is linear, not a search per selected root.
    pub fn step_selection(&mut self, forward: bool) {
        // Root indices, subtree ends and previous-sibling starts,
        // all from one traversal with an ancestor stack.
        let mut selected: Vec<NodeId> = self.selection.clone();
        selected.sort_unstable();
        selected.dedup();
        let total = self.doc.nodes.len();
        let mut ends = vec![0usize; total];
        let mut prev_sibling: Vec<Option<usize>> = vec![None; total];
        let mut last_child: Vec<Option<usize>> = vec![None; total + 1];
        let mut roots: Vec<usize> = Vec::new();
        let mut stack: Vec<(NodeId, usize)> = Vec::new();
        let mut covered_depth: Option<usize> = None;
        for (index, node) in self.doc.nodes.iter().enumerate() {
            while stack.last().is_some_and(|(id, _)| Some(*id) != node.parent) {
                let (_, at) = stack.pop().expect("checked above");
                ends[at] = index;
            }
            let depth = stack.len();
            if covered_depth.is_some_and(|root| depth <= root) {
                covered_depth = None;
            }
            if covered_depth.is_none() && selected.binary_search(&node.id).is_ok() {
                roots.push(index);
                covered_depth = Some(depth);
            }
            let parent_slot = stack.last().map_or(total, |(_, at)| *at);
            prev_sibling[index] = last_child[parent_slot];
            last_child[parent_slot] = Some(index);
            stack.push((node.id, index));
        }
        while let Some((_, at)) = stack.pop() {
            ends[at] = total;
        }
        // Group roots into runs of adjacent selected siblings.
        let mut runs: Vec<(usize, usize)> = Vec::new();
        let mut run_parent: Option<Option<NodeId>> = None;
        for &root in &roots {
            let parent = self.doc.nodes[root].parent;
            match runs.last_mut() {
                Some((_, run_end)) if *run_end == root && run_parent == Some(parent) => {
                    *run_end = ends[root];
                }
                _ => {
                    runs.push((root, ends[root]));
                    run_parent = Some(parent);
                }
            }
        }
        let mut changed = false;
        if forward {
            // Reverse order: a run nested inside the sibling another
            // run swaps past must move before that swap shifts it.
            for (start, end) in runs.into_iter().rev() {
                let parent = self.doc.nodes[start].parent;
                if end < total && self.doc.nodes[end].parent == parent {
                    let sibling_end = ends[end];
                    self.doc.nodes[start..sibling_end].rotate_left(end - start);
                    changed = true;
                }
            }
        } else {
            for (start, end) in runs {
                if let Some(sibling) = prev_sibling[start] {
                    self.doc.nodes[sibling..end].rotate_right(end - start);
                    changed = true;
                }
            }
        }
        if changed {
            self.doc.touch();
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

    /// Selected roots: a selected container carries its descendants,
    /// so a descendant that is also selected is not a root.
    fn movers(&self) -> Vec<NodeId> {
        self.covered_roots()
    }

    pub fn delete_selection(&mut self) {
        if self.selection.is_empty() {
            return;
        }
        self.push_undo_before();
        let ids = std::mem::take(&mut self.selection);
        self.doc.remove_many(&ids);
    }

    fn cycle_selection(&mut self, reverse: bool) {
        let visible = self.doc.effective_visible();
        let locked = self.locked_subtrees();
        let ids: Vec<NodeId> = self
            .doc
            .nodes
            .iter()
            .zip(&visible)
            .zip(&locked)
            .filter(|((node, shown), subtree_locked)| {
                **shown && !**subtree_locked && !matches!(node.kind, Kind::Group)
            })
            .map(|((node, _), _)| node.id)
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

    pub fn duplicate_selection(&mut self) {
        self.end_drag_for_structural_edit();
        let roots = self.movers();
        if roots.is_empty() {
            return;
        }
        // Resolve root subtrees once, in document order.
        let spans = self.root_spans(&roots);
        let clones_needed: usize = spans.iter().map(|(start, end)| end - start).sum();
        // Preflight ID capacity: a partial duplicate inserted
        // before mint() fails would leave the document changed
        // but not marked dirty. NodeId::new rejects 0, so the
        // last mintable id is u32::MAX - 1.
        if clones_needed == 0
            || u64::from(self.doc.next_id) + clones_needed as u64 > u64::from(u32::MAX)
        {
            return;
        }
        self.push_undo_before();
        // One traversal building originals interleaved with their
        // clones. Inserting each clone separately shifts the
        // suffix per node and is quadratic on stress documents.
        let mut out: Vec<Node> = Vec::with_capacity(self.doc.nodes.len() + clones_needed);
        let mut fresh_roots: Vec<NodeId> = Vec::new();
        let mut span_iter = spans.iter().peekable();
        let mut index = 0;
        while index < self.doc.nodes.len() {
            if span_iter.peek().is_some_and(|(start, _)| *start == index) {
                let (start, end) = *span_iter.next().expect("peeked");
                let slice: Vec<Node> = self.doc.nodes[start..end].to_vec();
                let mut map: std::collections::BTreeMap<NodeId, NodeId> =
                    std::collections::BTreeMap::new();
                let mut fresh_root = None;
                for old in &slice {
                    let new = self.doc.mint().expect("capacity preflighted");
                    fresh_root.get_or_insert(new);
                    map.insert(old.id, new);
                }
                out.extend(slice.iter().cloned());
                for old in &slice {
                    let mut node = old.clone();
                    node.id = map[&old.id];
                    node.parent = old
                        .parent
                        .map(|parent| map.get(&parent).copied().unwrap_or(parent));
                    node.xform.origin = clamp_origin(node.xform.origin + Vec2::new(16., 16.));
                    out.push(node);
                }
                if let Some(root) = fresh_root {
                    fresh_roots.push(root);
                }
                index = end;
            } else {
                out.push(self.doc.nodes[index].clone());
                index += 1;
            }
        }
        self.doc.nodes = out;
        self.doc.touch();
        self.selection = fresh_roots;
    }

    pub fn copy_selection(&mut self) {
        let roots = self.movers();
        let spans = self.root_spans(&roots);
        self.clipboard.clear();
        for (start, end) in spans {
            self.clipboard.push(self.doc.nodes[start..end].to_vec());
        }
    }

    pub fn cut_selection(&mut self) {
        self.end_drag_for_structural_edit();
        self.copy_selection();
        self.delete_selection();
    }

    pub fn paste(&mut self) {
        if self.clipboard.is_empty() {
            return;
        }
        // Commit an active drag first, or releasing it later
        // pushes the drag-start snapshot above the paste and
        // reverses their undo order.
        self.end_drag_for_structural_edit();
        let clones_needed: usize = self.clipboard.iter().map(Vec::len).sum();
        if u64::from(self.doc.next_id) + clones_needed as u64 > u64::from(u32::MAX) {
            return;
        }
        self.push_undo_before();
        self.paste_count = self.paste_count.wrapping_add(1).max(1);
        let offset = Vec2::new(16. * self.paste_count as f32, 16. * self.paste_count as f32);
        let mut roots: Vec<NodeId> = Vec::new();
        for blob in &self.clipboard {
            let mut map: std::collections::BTreeMap<NodeId, NodeId> =
                std::collections::BTreeMap::new();
            let mut root = None;
            for old in blob {
                let Some(new) = self.doc.mint() else {
                    return;
                };
                root.get_or_insert(new);
                map.insert(old.id, new);
            }
            for old in blob {
                let mut node = old.clone();
                node.id = map[&old.id];
                node.parent = old.parent.and_then(|parent| map.get(&parent).copied());
                node.xform.origin = clamp_origin(node.xform.origin + offset);
                self.doc.nodes.push(node);
            }
            if let Some(root) = root {
                roots.push(root);
            }
        }
        self.doc.touch();
        self.selection = roots;
    }

    pub fn group_selection(&mut self) {
        self.end_drag_for_structural_edit();
        let roots = self.movers();
        if roots.len() < 2 {
            return;
        }
        // One traversal for parent validation: a linear get per
        // root is quadratic when grouping a stress selection.
        let mut sorted = roots.clone();
        sorted.sort_unstable();
        let mut parent: Option<Option<NodeId>> = None;
        let mut found = 0usize;
        for node in &self.doc.nodes {
            if sorted.binary_search(&node.id).is_err() {
                continue;
            }
            found += 1;
            match parent {
                None => parent = Some(node.parent),
                Some(expected) if expected != node.parent => return,
                _ => {}
            }
        }
        if found != sorted.len() {
            return;
        }
        let Some((lo, hi)) = self.doc.union_aabb(&roots) else {
            return;
        };
        let Some(id) = self.doc.mint() else { return };
        self.push_undo_before();
        let group = Node::new(
            id,
            "Group",
            Kind::Group,
            Xform::new(
                clamp_origin(lo),
                clamp_size(Vec2::new(hi.x - lo.x, hi.y - lo.y)),
            ),
        );
        if self.doc.group_nodes(&roots, group).is_some() {
            self.select_only(id);
        }
    }

    pub fn ungroup_selection(&mut self) {
        self.end_drag_for_structural_edit();
        let mut sorted = self.selection.clone();
        sorted.sort_unstable();
        sorted.dedup();
        let groups: Vec<NodeId> = self
            .doc
            .nodes
            .iter()
            .filter(|node| {
                matches!(node.kind, Kind::Group) && sorted.binary_search(&node.id).is_ok()
            })
            .map(|node| node.id)
            .collect();
        if groups.is_empty() {
            return;
        }
        self.push_undo_before();
        self.selection = self.doc.ungroup_many(&groups);
    }

    /// Resolve root ids to subtree spans in one document scan.
    /// Per-root linear get/index searches make align, distribute
    /// and grouping quadratic on stress selections.
    fn root_spans(&self, roots: &[NodeId]) -> Vec<(usize, usize)> {
        let mut sorted = roots.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        self.doc.subtree_spans(&sorted)
    }

    fn shift_span(&mut self, span: (usize, usize), delta: Vec2) {
        for node in &mut self.doc.nodes[span.0..span.1] {
            node.xform.origin = clamp_origin(node.xform.origin + delta);
        }
    }

    pub fn align(&mut self, mode: AlignMode) {
        let roots = self.movers();
        if roots.len() < 2 {
            return;
        }
        let Some((lo, hi)) = self.doc.union_aabb(&roots) else {
            return;
        };
        let spans = self.root_spans(&roots);
        self.push_undo_before();
        for span in spans {
            let (nlo, nhi) = self.doc.nodes[span.0].xform.aabb();
            let delta = match mode {
                AlignMode::Left => Vec2::new(lo.x - nlo.x, 0.),
                AlignMode::CenterX => Vec2::new((lo.x + hi.x) * 0.5 - (nlo.x + nhi.x) * 0.5, 0.),
                AlignMode::Right => Vec2::new(hi.x - nhi.x, 0.),
                AlignMode::Top => Vec2::new(0., lo.y - nlo.y),
                AlignMode::CenterY => Vec2::new(0., (lo.y + hi.y) * 0.5 - (nlo.y + nhi.y) * 0.5),
                AlignMode::Bottom => Vec2::new(0., hi.y - nhi.y),
            };
            self.shift_span(span, delta);
        }
        self.doc.touch();
    }

    pub fn distribute(&mut self, horizontal: bool) {
        let roots = self.movers();
        if roots.len() < 3 {
            return;
        }
        let center = |editor: &Self, span: (usize, usize)| {
            let (lo, hi) = editor.doc.nodes[span.0].xform.aabb();
            if horizontal {
                (lo.x + hi.x) * 0.5
            } else {
                (lo.y + hi.y) * 0.5
            }
        };
        let mut spans = self.root_spans(&roots);
        spans.sort_by(|a, b| {
            center(self, *a)
                .partial_cmp(&center(self, *b))
                .unwrap_or(core::cmp::Ordering::Equal)
        });
        if spans.len() < 3 {
            return;
        }
        let first = center(self, spans[0]);
        let last = center(self, spans[spans.len() - 1]);
        let span_count = spans.len() - 1;
        self.push_undo_before();
        for (index, span) in spans.iter().enumerate().take(span_count).skip(1) {
            let current = center(self, *span);
            let target = first + (last - first) * (index as f32 / span_count as f32);
            let delta = if horizontal {
                Vec2::new(target - current, 0.)
            } else {
                Vec2::new(0., target - current)
            };
            self.shift_span(*span, delta);
        }
        self.doc.touch();
    }

    /// Per-node lock state including ancestors: a locked
    /// container freezes its whole subtree for selection entry
    /// points, matching the canvas hit test.
    fn locked_subtrees(&self) -> Vec<bool> {
        let mut out = Vec::with_capacity(self.doc.nodes.len());
        let mut stack: Vec<(NodeId, bool)> = Vec::new();
        for node in &self.doc.nodes {
            while stack.last().is_some_and(|(id, _)| Some(*id) != node.parent) {
                stack.pop();
            }
            let inherited = stack.last().is_some_and(|(_, locked)| *locked);
            let locked = inherited || node.locked;
            out.push(locked);
            stack.push((node.id, locked));
        }
        out
    }

    pub fn select_all(&mut self) {
        let visible = self.doc.effective_visible();
        let locked = self.locked_subtrees();
        self.selection = self
            .doc
            .nodes
            .iter()
            .zip(&visible)
            .zip(&locked)
            .filter(|((_, shown), subtree_locked)| **shown && !**subtree_locked)
            .map(|((node, _), _)| node.id)
            .collect();
    }

    /// Rebase a path onto the bounds enclosing its anchors and handles,
    /// preserving every point in document coordinates. The spatial
    /// grid and the painter both read candidates through xform bounds,
    /// so edited geometry outside the old box would otherwise be
    /// unselectable in its new cell and culled while visible.
    fn refit_path_bounds(node: &mut Node) {
        let (lo, hi) = {
            let Kind::Path { anchors, .. } = &node.kind else {
                return;
            };
            let Some(first) = anchors.first() else {
                return;
            };
            let mut lo = first.pos;
            let mut hi = first.pos;
            for anchor in anchors {
                for point in [
                    anchor.pos,
                    anchor.in_handle.unwrap_or(anchor.pos),
                    anchor.out_handle.unwrap_or(anchor.pos),
                ] {
                    lo.x = lo.x.min(point.x);
                    lo.y = lo.y.min(point.y);
                    hi.x = hi.x.max(point.x);
                    hi.y = hi.y.max(point.y);
                }
            }
            (lo, hi)
        };
        let old = node.xform;
        let new_size = clamp_size(Vec2::new(hi.x - lo.x, hi.y - lo.y));
        if lo == Vec2::new(0., 0.) && new_size == old.size {
            return;
        }
        let center = old.center() + (lo + new_size * 0.5 - old.size * 0.5).rotate(old.rotation);
        if let Kind::Path { anchors, .. } = &mut node.kind {
            for anchor in anchors.iter_mut() {
                anchor.pos = anchor.pos - lo;
                if let Some(handle) = &mut anchor.in_handle {
                    *handle = *handle - lo;
                }
                if let Some(handle) = &mut anchor.out_handle {
                    *handle = *handle - lo;
                }
            }
        }
        node.xform = Xform {
            origin: center - new_size * 0.5,
            size: new_size,
            rotation: old.rotation,
        };
    }

    fn pen_anchor_at(&self, screen: Vec2) -> Option<(NodeId, usize, Anchor, Xform)> {
        let visible = self.doc.effective_visible();
        for (node, shown) in self.doc.nodes.iter().zip(&visible).rev() {
            if !shown || node.locked {
                continue;
            }
            let Kind::Path { anchors, .. } = &node.kind else {
                continue;
            };
            for (index, anchor) in anchors.iter().enumerate() {
                let at = self.to_screen(node.xform.to_world(anchor.pos));
                if (screen - at).len() <= 10. {
                    return Some((node.id, index, *anchor, node.xform));
                }
            }
        }
        None
    }

    fn pen_handle_at(&self, screen: Vec2) -> Option<(NodeId, usize, bool, Anchor, Xform)> {
        let visible = self.doc.effective_visible();
        for (node, shown) in self.doc.nodes.iter().zip(&visible).rev() {
            if !shown || node.locked {
                continue;
            }
            let Kind::Path { anchors, .. } = &node.kind else {
                continue;
            };
            for (index, anchor) in anchors.iter().enumerate() {
                for (out, handle) in [(true, anchor.out_handle), (false, anchor.in_handle)] {
                    let Some(handle) = handle else { continue };
                    let at = self.to_screen(node.xform.to_world(handle));
                    if (screen - at).len() <= 10. {
                        return Some((node.id, index, out, *anchor, node.xform));
                    }
                }
            }
        }
        None
    }

    fn path_anchors(&self, id: NodeId) -> Vec<Anchor> {
        match self.doc.get(id).map(|node| &node.kind) {
            Some(Kind::Path { anchors, .. }) => anchors.clone(),
            _ => Vec::new(),
        }
    }

    fn pen_press(&mut self, world: Vec2) {
        if self.pen.is_some() {
            let (first, last) = {
                let pen = self.pen.as_ref().expect("checked above");
                let first = pen.anchors.first().map(|anchor| anchor.pos);
                let last = pen.anchors.last().map(|anchor| anchor.pos);
                (first, last)
            };
            let near = |point: Vec2| (self.pointer - self.to_screen(point)).len() <= 10.;
            if first.is_some_and(near)
                && self.pen.as_ref().is_some_and(|pen| pen.anchors.len() >= 3)
            {
                self.finish_pen(true);
                return;
            }
            if last.is_some_and(near) {
                self.finish_pen(false);
                return;
            }
            if let Some(pen) = &mut self.pen {
                pen.anchors.push(Anchor::plain(world));
            }
            self.drag = Drag::PenNew;
            return;
        }
        if let Some((id, index, out, anchor, xform)) = self.pen_handle_at(self.pointer) {
            self.select_only(id);
            self.begin_drag_snapshot();
            let start_anchors = self.path_anchors(id);
            self.drag = Drag::PenHandle {
                id,
                index,
                out,
                start_world: world,
                start_anchor: anchor,
                start: xform,
                start_anchors,
            };
            return;
        }
        if let Some((id, index, anchor, xform)) = self.pen_anchor_at(self.pointer) {
            self.select_only(id);
            self.begin_drag_snapshot();
            let start_anchors = self.path_anchors(id);
            self.drag = Drag::PenAnchor {
                id,
                index,
                start_world: world,
                start_anchor: anchor,
                start: xform,
                start_anchors,
            };
            return;
        }
        self.pen = Some(PenState {
            anchors: vec![Anchor::plain(world)],
        });
        self.drag = Drag::PenNew;
    }

    fn finish_pen(&mut self, closed: bool) {
        let Some(pen) = self.pen.take() else {
            return;
        };
        self.drag = Drag::None;
        let need = if closed { 3 } else { 2 };
        if pen.anchors.len() < need {
            return;
        }
        let mut lo = pen.anchors[0].pos;
        let mut hi = lo;
        for anchor in &pen.anchors {
            for point in [
                anchor.pos,
                anchor.in_handle.unwrap_or(anchor.pos),
                anchor.out_handle.unwrap_or(anchor.pos),
            ] {
                lo.x = lo.x.min(point.x);
                lo.y = lo.y.min(point.y);
                hi.x = hi.x.max(point.x);
                hi.y = hi.y.max(point.y);
            }
        }
        let Some(id) = self.doc.mint() else { return };
        self.push_undo_before();
        let local: Vec<Anchor> = pen
            .anchors
            .iter()
            .map(|anchor| Anchor {
                pos: anchor.pos - lo,
                in_handle: anchor.in_handle.map(|point| point - lo),
                out_handle: anchor.out_handle.map(|point| point - lo),
            })
            .collect();
        let mut node = Node::new(
            id,
            "Path",
            Kind::Path {
                anchors: local,
                closed,
            },
            Xform::new(
                clamp_origin(lo),
                clamp_size(Vec2::new(hi.x - lo.x, hi.y - lo.y)),
            ),
        );
        if closed {
            let color = PALETTE[self.next_color % PALETTE.len()];
            self.next_color = self.next_color.wrapping_add(1);
            node.fill = Some(color);
        }
        node.stroke = Some(Stroke {
            color: INK,
            width: 2.,
        });
        let parent = self.frame_at(pen.anchors[0].pos);
        match parent {
            Some(parent) => {
                let _ = self.doc.add_child(parent, node);
            }
            None => {
                self.doc.add_top(node);
            }
        }
        self.select_only(id);
    }

    fn glyph_width(&self, ch: char) -> u32 {
        crate::GLYPHS
            .binary_search_by_key(&ch, |glyph| glyph.ch)
            .map_or(5, |index| crate::GLYPHS[index].width)
    }

    fn update_text_size(&mut self, id: NodeId) {
        let (size_now, measured) = {
            let Some(node) = self.doc.get(id) else { return };
            let Kind::Text { content, size, .. } = &node.kind else {
                return;
            };
            match self.font.measure(content, *size) {
                Ok(measured) => (*size, measured),
                Err(_) => return,
            }
        };
        let _ = size_now;
        if let Some(node) = self.doc.get_mut(id) {
            node.xform.size = clamp_size(Vec2::new(measured.width, measured.height));
        }
    }

    fn start_text_edit(&mut self, id: NodeId, cursor: usize) {
        if self.text_edit.as_ref().is_some_and(|edit| edit.id != id) {
            self.commit_text_edit();
        }
        let before = self.doc.clone();
        let clamped = {
            let len = self
                .doc
                .get(id)
                .map(|node| match &node.kind {
                    Kind::Text { content, .. } => content.len(),
                    _ => 0,
                })
                .unwrap_or(0);
            cursor.min(len)
        };
        self.text_edit = Some(TextEdit {
            id,
            edit: EditState::new(clamped),
            before,
        });
        self.select_only(id);
    }

    fn commit_text_edit(&mut self) {
        let Some(edit) = self.text_edit.take() else {
            return;
        };
        let id = edit.id;
        // Content and box geometry both count: typing and deleting
        // back to the original text still auto-sizes the box, and
        // that move needs an undo entry too.
        let changed = match (self.doc.get(id), edit.before.get(id)) {
            (Some(now), Some(before)) => match (&now.kind, &before.kind) {
                (
                    Kind::Text {
                        content: now_text, ..
                    },
                    Kind::Text {
                        content: before_text,
                        ..
                    },
                ) => now_text != before_text || now.xform != before.xform,
                _ => false,
            },
            _ => false,
        };
        if changed {
            self.push_history(edit.before);
        }
        if self.doc.get(id).is_some() {
            self.select_only(id);
        }
    }

    fn text_cursor_at(&mut self, id: NodeId, world: Vec2) -> usize {
        let Some(node) = self.doc.get(id) else {
            return 0;
        };
        let Kind::Text {
            content,
            size,
            align,
        } = &node.kind
        else {
            return 0;
        };
        let local = node.xform.to_local(world);
        let scale = *size;
        let line_h = (self.font.height() as f32 + 1.) * scale;
        let line_index = if line_h > 0. {
            (local.y / line_h).floor().max(0.) as usize
        } else {
            0
        };
        let mut offset = 0usize;
        for (index, line) in content.split('\n').enumerate() {
            if index == line_index {
                // The renderer shifts each line by its alignment inside
                // the box. Clicks compare against the shifted run.
                let line_w = self.font.measure(line, scale).map_or(0., |m| m.width);
                let box_w = node.xform.size.x;
                let align_offset = match align {
                    Align::Left => 0.,
                    Align::Center => ((box_w - line_w) * 0.5).max(0.),
                    Align::Right => (box_w - line_w).max(0.),
                };
                let local_x = local.x - align_offset;
                let mut x = 0f32;
                let mut best = offset;
                let mut best_dist = f32::MAX;
                for (at, ch) in line.char_indices() {
                    let dist = (x - local_x).abs();
                    if dist < best_dist {
                        best_dist = dist;
                        best = offset + at;
                    }
                    x += (self.glyph_width(ch) + 1) as f32 * scale;
                }
                if (x - local_x).abs() < best_dist {
                    best = offset + line.len();
                }
                return best;
            }
            offset += line.len() + 1;
        }
        content.len()
    }

    fn text_range(edit: &TextEdit) -> (usize, usize) {
        edit.edit.range(usize::MAX)
    }

    fn edit_text_mut(&mut self, f: impl FnOnce(&mut String, &mut EditState)) {
        let Some(edit) = &mut self.text_edit else {
            return;
        };
        let id = edit.id;
        let Some(node) = self.doc.get_mut(id) else {
            return;
        };
        let Kind::Text { content, .. } = &mut node.kind else {
            return;
        };
        fn fingerprint(text: &str) -> u64 {
            text.bytes().fold(0xcbf29ce484222325u64, |hash, byte| {
                (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
            })
        }
        let before = fingerprint(content);
        let state = &mut edit.edit;
        f(content, state);
        if fingerprint(content) == before {
            // Deleting at a boundary changed nothing; do not resize
            // or invalidate the document.
            return;
        }
        self.doc.touch();
        self.update_text_size(id);
    }

    fn insert_text(&mut self, replacement: &str) {
        // Borrow only the range: cloning TextEdit would clone its
        // whole pre-edit document snapshot on every keystroke.
        let Some((lo, hi)) = self.text_edit.as_ref().map(Self::text_range) else {
            return;
        };
        let inserted = replacement.len();
        self.edit_text_mut(|content, state| {
            content.replace_range(lo..hi, replacement);
            state.caret = lo + inserted;
        });
        if let Some(edit) = &mut self.text_edit {
            edit.edit.anchor = None;
        }
    }

    fn delete_text_range(&mut self) -> bool {
        let Some((lo, hi)) = self.text_edit.as_ref().map(Self::text_range) else {
            return false;
        };
        if lo == hi {
            // An empty selection anchor must not survive into the
            // next deletion, where it would point past the cursor.
            if let Some(edit) = &mut self.text_edit {
                edit.edit.anchor = None;
            }
            return false;
        }
        self.edit_text_mut(|content, state| {
            content.replace_range(lo..hi, "");
            state.caret = lo;
        });
        if let Some(edit) = &mut self.text_edit {
            edit.edit.anchor = None;
        }
        true
    }

    fn prev_char_boundary(content: &str, at: usize) -> usize {
        content[..at.min(content.len())]
            .char_indices()
            .last()
            .map(|(index, _)| index)
            .unwrap_or(0)
    }

    fn next_char_boundary(content: &str, at: usize) -> usize {
        content[at.min(content.len())..]
            .char_indices()
            .nth(1)
            .map(|(index, _)| at + index)
            .unwrap_or(content.len())
    }

    fn text_key(&mut self, key: Key) {
        let shift = self.shift_held();
        let ctrl = self.ctrl_held();
        if ctrl {
            match key {
                Key::S => {
                    self.commit_text_edit();
                    self.save_document();
                    return;
                }
                Key::O => {
                    self.commit_text_edit();
                    self.open_document();
                    return;
                }
                Key::E => {
                    self.commit_text_edit();
                    self.export_svg();
                    return;
                }
                _ => {}
            }
        }
        if ctrl && key == Key::A {
            if let Some(edit) = &mut self.text_edit {
                let len = self
                    .doc
                    .get(edit.id)
                    .map(|node| match &node.kind {
                        Kind::Text { content, .. } => content.len(),
                        _ => 0,
                    })
                    .unwrap_or(0);
                edit.edit.select_all(len);
            }
            return;
        }
        match key {
            Key::ESCAPE => self.commit_text_edit(),
            Key::ENTER => {
                // insert_text consumes the selection, like typing.
                self.insert_text("\n");
            }
            Key::BACKSPACE => {
                if !self.delete_text_range() {
                    self.edit_text_mut(|content, state| {
                        if ctrl {
                            let target = prev_word_boundary(content, state.caret);
                            content.replace_range(target..state.caret, "");
                            state.caret = target;
                        } else if state.caret > 0 {
                            let prev = Self::prev_char_boundary(content, state.caret);
                            content.replace_range(prev..state.caret, "");
                            state.caret = prev;
                        }
                    });
                }
            }
            Key::DELETE => {
                if !self.delete_text_range() {
                    self.edit_text_mut(|content, state| {
                        if ctrl {
                            let target = next_word_boundary(content, state.caret);
                            content.replace_range(state.caret..target, "");
                        } else if state.caret < content.len() {
                            let next = Self::next_char_boundary(content, state.caret);
                            content.replace_range(state.caret..next, "");
                        }
                    });
                }
            }
            Key::LEFT | Key::RIGHT => {
                // Cursor motion alone must not touch the document or
                // resize the text box to its measured size.
                let Some((edit_id, state)) =
                    self.text_edit.as_ref().map(|edit| (edit.id, edit.edit))
                else {
                    return;
                };
                let Some(node) = self.doc.get(edit_id) else {
                    return;
                };
                let Kind::Text { content, .. } = &node.kind else {
                    return;
                };
                let (lo, hi) = state.range(content.len());
                if !shift && !ctrl && lo != hi {
                    let edge = if key == Key::LEFT { lo } else { hi };
                    if let Some(edit) = &mut self.text_edit {
                        edit.edit.collapse(edge);
                    }
                    return;
                }
                let target = if key == Key::LEFT {
                    if ctrl {
                        prev_word_boundary(content, state.caret)
                    } else {
                        Self::prev_char_boundary(content, state.caret)
                    }
                } else if ctrl {
                    next_word_boundary(content, state.caret)
                } else {
                    Self::next_char_boundary(content, state.caret)
                };
                if let Some(edit) = &mut self.text_edit {
                    if shift {
                        edit.edit.extend_to(target);
                    } else {
                        edit.edit.collapse(target);
                    }
                }
            }
            Key::UP | Key::DOWN => {
                let Some((edit_id, state)) =
                    self.text_edit.as_ref().map(|edit| (edit.id, edit.edit))
                else {
                    return;
                };
                let Some(node) = self.doc.get(edit_id) else {
                    return;
                };
                let Kind::Text { content, .. } = &node.kind else {
                    return;
                };
                let (line_start, _) = line_bounds(content, state.caret);
                let column = content[line_start..state.caret].chars().count();
                let target = if key == Key::UP {
                    prev_line_cursor(content, state.caret, column)
                } else {
                    next_line_cursor(content, state.caret, column)
                };
                if let Some(edit) = &mut self.text_edit {
                    if shift {
                        edit.edit.extend_to(target);
                    } else {
                        edit.edit.collapse(target);
                    }
                }
            }
            Key::HOME | Key::END => {
                let Some((edit_id, state)) =
                    self.text_edit.as_ref().map(|edit| (edit.id, edit.edit))
                else {
                    return;
                };
                let (start, end) = match self.doc.get(edit_id).map(|node| &node.kind) {
                    Some(Kind::Text { content, .. }) => {
                        if ctrl {
                            (0, content.len())
                        } else {
                            line_bounds(content, state.caret)
                        }
                    }
                    _ => return,
                };
                if let Some(edit) = &mut self.text_edit {
                    let target = if key == Key::HOME { start } else { end };
                    if shift {
                        edit.edit.extend_to(target);
                    } else {
                        edit.edit.collapse(target);
                    }
                }
            }
            _ => {}
        }
    }

    fn set_tool(&mut self, tool: Tool) {
        if self.text_edit.is_some() {
            self.commit_text_edit();
        }
        if tool != Tool::Pen && self.pen.is_some() {
            self.finish_pen(false);
        }
        self.tool = tool;
    }

    fn focus_index(&self) -> i64 {
        match self.focus {
            Focus::Canvas => -1,
            Focus::Field(field) => field.index() as i64,
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub(crate) fn field_applicable(&self, field: FieldId) -> bool {
        match field {
            FieldId::DocName => true,
            FieldId::FontSize | FieldId::TextContent => self
                .single()
                .is_some_and(|node| matches!(node.kind, Kind::Text { .. })),
            _ => self.single().is_some(),
        }
    }

    pub(crate) fn write_field_text(&self, field: FieldId, out: &mut String) {
        out.clear();
        match field {
            FieldId::DocName => out.push_str(&self.doc.name),
            FieldId::NodeName => {
                if let Some(node) = self.single() {
                    out.push_str(&node.name);
                }
            }
            FieldId::TextContent => {
                if let Some(Kind::Text { content, .. }) = self.single().map(|node| &node.kind) {
                    out.push_str(content);
                }
            }
            FieldId::FontSize => {
                if let Some(Kind::Text { size, .. }) = self.single().map(|node| &node.kind) {
                    write_num(out, *size);
                }
            }
            _ => {
                let Some(node) = self.single() else {
                    return;
                };
                let value = match field {
                    FieldId::X => node.xform.origin.x,
                    FieldId::Y => node.xform.origin.y,
                    FieldId::W => node.xform.size.x,
                    FieldId::H => node.xform.size.y,
                    FieldId::Rotation => node.xform.rotation.to_degrees(),
                    FieldId::Opacity => f32::from(node.opacity) * 100. / 255.,
                    FieldId::Radius => node.corner_radius,
                    FieldId::StrokeWidth => node.stroke.map_or(0., |stroke| stroke.width),
                    _ => 0.,
                };
                write_num(out, value);
            }
        }
    }

    pub(crate) fn current_field_text(&self, field: FieldId) -> String {
        let mut out = String::new();
        self.write_field_text(field, &mut out);
        out
    }

    fn current_numeric(&self, field: FieldId) -> Option<f32> {
        let text = self.current_field_text(field);
        text.trim().parse().ok()
    }

    fn start_field(&mut self, field: FieldId) {
        if !self.field_applicable(field) {
            return;
        }
        if self.text_edit.is_some() {
            self.commit_text_edit();
        }
        self.edit_buffer = self.current_field_text(field);
        self.focus = Focus::Field(field);
        self.field_edit = EditState::new(self.edit_buffer.len());
        self.field_undo.clear();
        self.field_redo.clear();
        self.field_drag = false;
        self.text_drag = false;
        self.last_press = None;
        self.field_error = false;
    }

    /// Leave field editing without applying: buffer and caret
    /// state reset, the document keeps its pre-edit value.
    fn end_field_edit(&mut self) {
        self.focus = Focus::Canvas;
        self.field_error = false;
        self.field_edit = EditState::default();
        self.field_undo.clear();
        self.field_redo.clear();
        self.field_drag = false;
        self.last_press = None;
        self.edit_buffer.clear();
    }

    fn field_push_undo(&mut self) {
        self.field_undo
            .push((self.edit_buffer.clone(), self.field_edit));
        if self.field_undo.len() > 100 {
            self.field_undo.remove(0);
        }
        self.field_redo.clear();
    }

    fn field_replace_range(&mut self, lo: usize, hi: usize, replacement: &str) {
        self.field_push_undo();
        let inserted = replacement.len();
        self.edit_buffer.replace_range(lo..hi, replacement);
        self.field_edit.collapse(lo + inserted);
        self.field_error = false;
    }

    fn field_delete_selection(&mut self) -> bool {
        let (lo, hi) = self.field_edit.range(self.edit_buffer.len());
        if lo == hi {
            self.field_edit.anchor = None;
            return false;
        }
        self.field_replace_range(lo, hi, "");
        true
    }

    fn field_undo_once(&mut self) {
        let Some((buffer, state)) = self.field_undo.pop() else {
            return;
        };
        self.field_redo
            .push((self.edit_buffer.clone(), self.field_edit));
        self.edit_buffer = buffer;
        self.field_edit = state;
        self.field_error = false;
    }

    fn field_redo_once(&mut self) {
        let Some((buffer, state)) = self.field_redo.pop() else {
            return;
        };
        self.field_undo
            .push((self.edit_buffer.clone(), self.field_edit));
        self.edit_buffer = buffer;
        self.field_edit = state;
        self.field_error = false;
    }

    fn field_rect(&self, field: FieldId, layout_now: layout::Layout) -> Option<risco::Rect> {
        if field == FieldId::DocName {
            let rect = layout_now.doc_name_rect();
            (rect.size.width > 0.).then_some(rect)
        } else {
            layout_now.inspector_field_rect(field)
        }
    }

    /// Byte caret nearest the pointer inside the focused field,
    /// mirroring the fitted glyph advance the field renderer uses.
    fn field_caret_at(&self, field: FieldId, layout_now: layout::Layout) -> usize {
        let Some(rect) = self.field_rect(field, layout_now) else {
            return self.edit_buffer.len();
        };
        let row = ((self.pointer.y - (rect.origin.y + 8.)) / 12.)
            .floor()
            .max(0.) as usize;
        let mut line_start = 0usize;
        let mut last_start = 0usize;
        let mut last_line = "";
        for (index, line) in self.edit_buffer.split('\n').enumerate() {
            if index == row {
                return line_start + self.field_caret_in_line(line, rect.origin.x + 6.);
            }
            last_start = line_start;
            last_line = line;
            line_start += line.len() + 1;
        }
        last_start + self.field_caret_in_line(last_line, rect.origin.x + 6.)
    }

    fn field_caret_in_line(&self, line: &str, x0: f32) -> usize {
        let mut x = 0f32;
        let mut best = 0usize;
        let mut best_dist = f32::MAX;
        for (at, ch) in line.char_indices() {
            let dist = (x0 + x - self.pointer.x).abs();
            if dist < best_dist {
                best_dist = dist;
                best = at;
            }
            x += (self.glyph_width(ch) + 1) as f32;
        }
        if (x0 + x - self.pointer.x).abs() < best_dist {
            best = line.len();
        }
        best
    }

    /// A press on a field places the caret, anchors a possible
    /// drag selection, and a second quick press selects the word.
    fn field_press(&mut self, field: FieldId, layout_now: layout::Layout) {
        let at = self.field_caret_at(field, layout_now);
        let now = std::time::Instant::now();
        let is_double = self.last_press.is_some_and(|(previous, when)| {
            (previous - self.pointer).len() <= 6.
                && now.duration_since(when) <= std::time::Duration::from_millis(400)
        });
        self.last_press = if is_double {
            None
        } else {
            Some((self.pointer, now))
        };
        if is_double {
            let (lo, hi) = word_range_at(&self.edit_buffer, at);
            self.field_edit.select_range(lo, hi);
        } else {
            self.field_edit.anchor = Some(at);
            self.field_edit.caret = at;
        }
        self.field_drag = true;
    }

    fn commit_field(&mut self) -> bool {
        let Focus::Field(field) = self.focus else {
            return true;
        };
        let text = if field == FieldId::TextContent {
            self.edit_buffer.clone()
        } else {
            self.edit_buffer.trim().to_string()
        };
        match field {
            FieldId::DocName => {
                if text.is_empty() {
                    self.field_error = true;
                    return false;
                }
                if text != self.doc.name {
                    self.push_undo_before();
                    self.doc.name = text;
                    self.doc.touch();
                }
            }
            FieldId::NodeName => {
                let Some(id) = self.single().map(|node| node.id) else {
                    self.end_field_edit();
                    return true;
                };
                let value = if text.is_empty() {
                    self.doc
                        .get(id)
                        .map(|node| node.kind.label().to_string())
                        .unwrap_or_default()
                } else {
                    text
                };
                if self.doc.get(id).is_some_and(|node| node.name != value) {
                    self.push_undo_before();
                    if let Some(node) = self.doc.get_mut(id) {
                        node.name = value;
                    }
                    self.doc.touch();
                }
            }
            FieldId::TextContent => {
                let Some(id) = self.single().map(|node| node.id) else {
                    self.end_field_edit();
                    return true;
                };
                let changed = match self.doc.get(id).map(|node| &node.kind) {
                    Some(Kind::Text { content, .. }) => *content != text,
                    _ => false,
                };
                if changed {
                    self.push_undo_before();
                    if let Some(node) = self.doc.get_mut(id)
                        && let Kind::Text { content, .. } = &mut node.kind
                    {
                        *content = text;
                    }
                    self.doc.touch();
                    self.update_text_size(id);
                }
            }
            _ => {
                let Ok(value) = text.parse::<f32>() else {
                    self.field_error = true;
                    return false;
                };
                if !value.is_finite() {
                    self.field_error = true;
                    return false;
                }
                let Some(id) = self.single().map(|node| node.id) else {
                    self.end_field_edit();
                    return true;
                };
                if self
                    .current_numeric(field)
                    .is_some_and(|current| (current - value).abs() < 0.001)
                {
                    self.end_field_edit();
                    return true;
                }
                self.push_undo_before();
                let mut resize_text = false;
                let old_xform = self.doc.get(id).map(|node| node.xform);
                if let Some(node) = self.doc.get_mut(id) {
                    match field {
                        FieldId::X => node.xform.origin.x = value.clamp(-1e6, 1e6),
                        FieldId::Y => node.xform.origin.y = value.clamp(-1e6, 1e6),
                        FieldId::W => node.xform.size.x = value.clamp(MIN_SIZE, 1e5),
                        FieldId::H => node.xform.size.y = value.clamp(MIN_SIZE, 1e5),
                        FieldId::Rotation => node.xform.rotation = value.to_radians(),
                        FieldId::Opacity => {
                            node.opacity = (value.clamp(0., 100.) / 100. * 255.).round() as u8
                        }
                        FieldId::Radius => {
                            let max_radius =
                                (node.xform.size.x.min(node.xform.size.y) * 0.5).max(0.);
                            node.corner_radius = value.clamp(0., max_radius);
                        }
                        FieldId::StrokeWidth => {
                            let color = node.stroke.map_or(INK, |stroke| stroke.color);
                            node.stroke = Some(Stroke {
                                color,
                                width: value.clamp(0.5, 512.),
                            });
                        }
                        FieldId::FontSize => {
                            if let Kind::Text { size, .. } = &mut node.kind {
                                *size = value.clamp(0.5, 32.);
                                resize_text = true;
                            }
                        }
                        _ => {}
                    }
                }
                if let Some(old) = old_xform {
                    self.propagate_field_transform(id, field, old);
                }
                self.doc.touch();
                if resize_text {
                    self.update_text_size(id);
                }
            }
        }
        self.end_field_edit();
        true
    }

    /// Inspector transform fields act on the whole subtree like a
    /// canvas drag does: moving or rotating a frame carries its
    /// children, and resizing scales path anchors and child offsets.
    fn propagate_field_transform(&mut self, id: NodeId, field: FieldId, old: Xform) {
        let Some(index) = self.doc.index(id) else {
            return;
        };
        let new = self.doc.nodes[index].xform;
        match field {
            FieldId::X | FieldId::Y => {
                let delta = new.origin - old.origin;
                if delta == Vec2::new(0., 0.) {
                    return;
                }
                let (start, end) = self.doc.subtree_range(index);
                for node in &mut self.doc.nodes[start + 1..end] {
                    node.xform.origin = clamp_origin(node.xform.origin + delta);
                }
            }
            FieldId::Rotation => {
                let delta = new.rotation - old.rotation;
                if delta == 0. {
                    return;
                }
                let center = old.center();
                let (start, end) = self.doc.subtree_range(index);
                for node in &mut self.doc.nodes[start + 1..end] {
                    let node_center = node.xform.center();
                    let turned = center + (node_center - center).rotate(delta);
                    node.xform.origin = clamp_origin(turned - node.xform.size * 0.5);
                    node.xform.rotation += delta;
                }
            }
            FieldId::W | FieldId::H => {
                let ratio = Vec2::new(new.size.x / old.size.x, new.size.y / old.size.y);
                if let Kind::Path { anchors, .. } = &mut self.doc.nodes[index].kind {
                    for anchor in anchors.iter_mut() {
                        anchor.pos = Vec2::new(anchor.pos.x * ratio.x, anchor.pos.y * ratio.y);
                        if let Some(handle) = &mut anchor.in_handle {
                            *handle = Vec2::new(handle.x * ratio.x, handle.y * ratio.y);
                        }
                        if let Some(handle) = &mut anchor.out_handle {
                            *handle = Vec2::new(handle.x * ratio.x, handle.y * ratio.y);
                        }
                    }
                }
                let (start, end) = self.doc.subtree_range(index);
                for node in &mut self.doc.nodes[start + 1..end] {
                    // Scale child offsets in the container local frame.
                    let offset = (node.xform.center() - old.center()).rotate(-old.rotation);
                    let scaled = Vec2::new(offset.x * ratio.x, offset.y * ratio.y);
                    let center = new.center() + scaled.rotate(old.rotation);
                    let old_child_size = node.xform.size;
                    let relative = node.xform.rotation - old.rotation;
                    let (new_size, new_relative) = scaled_child(old_child_size, relative, ratio);
                    node.xform.size = new_size;
                    node.xform.rotation = old.rotation + new_relative;
                    node.xform.origin = clamp_origin(center - node.xform.size * 0.5);
                    if let Kind::Path { anchors, .. } = &mut node.kind {
                        scale_descendant_anchors(
                            anchors,
                            old_child_size,
                            node.xform.size,
                            relative,
                            new_relative,
                            ratio,
                        );
                    }
                }
            }
            _ => {}
        }
    }

    fn field_key(&mut self, key: Key) {
        let ctrl = self.ctrl_held();
        let shift = self.shift_held();
        if ctrl {
            match key {
                Key::S | Key::O | Key::E => {
                    if self.commit_field() {
                        match key {
                            Key::S => self.save_document(),
                            Key::O => self.open_document(),
                            _ => self.export_svg(),
                        }
                    }
                    return;
                }
                Key::A => {
                    self.field_edit.select_all(self.edit_buffer.len());
                    return;
                }
                Key::Z => {
                    if shift {
                        self.field_redo_once();
                    } else {
                        self.field_undo_once();
                    }
                    return;
                }
                Key::Y => {
                    self.field_redo_once();
                    return;
                }
                _ => {}
            }
        }
        match key {
            Key::ENTER => {
                self.commit_field();
            }
            Key::ESCAPE => {
                self.end_field_edit();
            }
            Key::TAB => {
                let Focus::Field(current) = self.focus else {
                    return;
                };
                let len = FieldId::ORDER.len();
                let next = if shift {
                    FieldId::ORDER[(current.index() + len - 1) % len]
                } else {
                    FieldId::ORDER[(current.index() + 1) % len]
                };
                if self.commit_field() {
                    self.start_field(next);
                }
            }
            Key::BACKSPACE => {
                if !self.field_delete_selection() {
                    let caret = self.field_edit.caret.min(self.edit_buffer.len());
                    if ctrl {
                        let target = prev_word_boundary(&self.edit_buffer, caret);
                        if target != caret {
                            self.field_replace_range(target, caret, "");
                        }
                    } else if caret > 0 {
                        let prev = Self::prev_char_boundary(&self.edit_buffer, caret);
                        self.field_replace_range(prev, caret, "");
                    }
                }
            }
            Key::DELETE => {
                if !self.field_delete_selection() {
                    let caret = self.field_edit.caret.min(self.edit_buffer.len());
                    if ctrl {
                        let target = next_word_boundary(&self.edit_buffer, caret);
                        if target != caret {
                            self.field_replace_range(caret, target, "");
                        }
                    } else if caret < self.edit_buffer.len() {
                        let next = Self::next_char_boundary(&self.edit_buffer, caret);
                        self.field_replace_range(caret, next, "");
                    }
                }
            }
            Key::LEFT | Key::RIGHT => {
                let len = self.edit_buffer.len();
                let (lo, hi) = self.field_edit.range(len);
                if !shift && !ctrl && lo != hi {
                    self.field_edit
                        .collapse(if key == Key::LEFT { lo } else { hi });
                    return;
                }
                let caret = self.field_edit.caret.min(len);
                let target = if key == Key::LEFT {
                    if ctrl {
                        prev_word_boundary(&self.edit_buffer, caret)
                    } else {
                        Self::prev_char_boundary(&self.edit_buffer, caret)
                    }
                } else if ctrl {
                    next_word_boundary(&self.edit_buffer, caret)
                } else {
                    Self::next_char_boundary(&self.edit_buffer, caret)
                };
                if shift {
                    self.field_edit.extend_to(target);
                } else {
                    self.field_edit.collapse(target);
                }
            }
            Key::HOME | Key::END => {
                let target = if key == Key::HOME {
                    0
                } else {
                    self.edit_buffer.len()
                };
                if shift {
                    self.field_edit.extend_to(target);
                } else {
                    self.field_edit.collapse(target);
                }
            }
            _ => {}
        }
    }

    pub fn ensure_layer_visible(&mut self, layout_now: layout::Layout) {
        // Clamp against the current viewport first: enlarging the
        // window until every row fits must not leave a stale
        // scroll offset hiding the leading rows.
        let visible = layout_now.layer_visible_rows();
        let total = self.doc.nodes.len();
        self.layer_scroll = self.layer_scroll.min(total.saturating_sub(visible));
        if self.selection == self.last_layer_selection {
            return;
        }
        self.last_layer_selection = self.selection.clone();
        if visible == 0 {
            return;
        }
        let mut sorted = self.selection.clone();
        sorted.sort_unstable();
        if let Some(row) = self
            .doc
            .nodes
            .iter()
            .rev()
            .position(|node| sorted.binary_search(&node.id).is_ok())
        {
            if row < self.layer_scroll {
                self.layer_scroll = row;
            } else if row >= self.layer_scroll + visible {
                self.layer_scroll = row + 1 - visible;
            }
        }
        self.layer_scroll = self.layer_scroll.min(total.saturating_sub(visible));
    }

    fn apply_slider(&mut self, kind: SliderKind, id: NodeId, layout_now: layout::Layout) {
        let Some(track) = layout_now.inspector_slider_rect(kind) else {
            return;
        };
        if track.size.width <= 0. {
            return;
        }
        let frac = ((self.pointer.x - track.origin.x) / track.size.width).clamp(0., 1.);
        if let Some(node) = self.doc.get_mut(id) {
            match kind {
                SliderKind::Opacity => node.opacity = (frac * 255.).round() as u8,
                SliderKind::Radius => {
                    let max_radius = (node.xform.size.x.min(node.xform.size.y) * 0.5).max(0.);
                    node.corner_radius = frac * max_radius;
                }
            }
        }
        self.doc.touch();
    }

    fn top_button_action(&mut self, button: TopButton, size: [f32; 2]) {
        match button {
            TopButton::Undo => self.undo(),
            TopButton::Redo => self.redo(),
            TopButton::Snap => self.snap_enabled = !self.snap_enabled,
            TopButton::Save => self.save_document(),
            TopButton::Open => self.open_document(),
            TopButton::Export => self.export_svg(),
            TopButton::ZoomIn | TopButton::ZoomOut | TopButton::ZoomPct => {
                let canvas = layout::compute(size).canvas_size();
                let origin = self.canvas_origin;
                let center = origin + canvas * 0.5;
                let factor = match button {
                    TopButton::ZoomIn => 1.25,
                    TopButton::ZoomOut => 0.8,
                    _ => 1. / self.camera.zoom,
                };
                self.camera.zoom_at(center, origin, canvas, factor);
            }
            TopButton::Fit => self.fit_all(size),
        }
    }

    fn handle_topbar_press(&mut self, layout_now: layout::Layout, size: [f32; 2]) -> bool {
        if layout_now.topbar.size.height <= 0. {
            return false;
        }
        if layout::rect_contains(layout_now.doc_name_rect(), self.pointer) {
            self.start_field(FieldId::DocName);
            self.field_press(FieldId::DocName, layout_now);
            return true;
        }
        for button in [
            TopButton::Undo,
            TopButton::Redo,
            TopButton::Snap,
            TopButton::Save,
            TopButton::Open,
            TopButton::Export,
            TopButton::ZoomOut,
            TopButton::ZoomPct,
            TopButton::ZoomIn,
            TopButton::Fit,
        ] {
            if layout::rect_contains(layout_now.top_button_rect(button), self.pointer) {
                self.top_button_action(button, size);
                return true;
            }
        }
        layout::rect_contains(layout_now.topbar, self.pointer)
    }

    fn handle_layers_press(&mut self, layout_now: layout::Layout) -> bool {
        let Some(rows) = layout_now.layers_rows_rect() else {
            return false;
        };
        if !layout::rect_contains(rows, self.pointer) {
            return layout_now.in_layers(self.pointer);
        }
        let visible_index = ((self.pointer.y - rows.origin.y) / layout::ROW_H)
            .floor()
            .max(0.) as usize;
        let row = self.layer_scroll + visible_index;
        let total = self.doc.nodes.len();
        if row >= total {
            return true;
        }
        let doc_index = total - 1 - row;
        let id = self.doc.nodes[doc_index].id;
        if let Some(eye) = layout_now.layer_eye_rect(visible_index)
            && layout::rect_contains(eye, self.pointer)
        {
            self.push_undo_before();
            if let Some(node) = self.doc.get_mut(id) {
                node.visible = !node.visible;
            }
            self.doc.touch();
            return true;
        }
        if self.shift_held() {
            self.toggle_select(id);
        } else {
            self.select_only(id);
        }
        true
    }

    fn inspector_button_action(&mut self, button: InspectorButton) {
        match button {
            InspectorButton::BringForward | InspectorButton::SendBackward => {
                if self.selection.is_empty() {
                    return;
                }
                self.push_undo_before();
                self.step_selection(button == InspectorButton::BringForward);
            }
            InspectorButton::Duplicate => self.duplicate_selection(),
            InspectorButton::Group => self.group_selection(),
            InspectorButton::Ungroup => self.ungroup_selection(),
            InspectorButton::Delete => self.delete_selection(),
            InspectorButton::Align(mode) => self.align(mode),
            InspectorButton::DistributeH => self.distribute(true),
            InspectorButton::DistributeV => self.distribute(false),
            InspectorButton::TextLeft
            | InspectorButton::TextCenter
            | InspectorButton::TextRight => {
                let Some(id) = self
                    .single()
                    .filter(|node| matches!(node.kind, Kind::Text { .. }))
                    .map(|node| node.id)
                else {
                    return;
                };
                let align = match button {
                    InspectorButton::TextLeft => Align::Left,
                    InspectorButton::TextCenter => Align::Center,
                    _ => Align::Right,
                };
                self.push_undo_before();
                if let Some(node) = self.doc.get_mut(id)
                    && let Kind::Text { align: slot, .. } = &mut node.kind
                {
                    *slot = align;
                }
                self.doc.touch();
            }
            InspectorButton::FillNone => {
                let Some(id) = self.single().map(|node| node.id) else {
                    return;
                };
                self.push_undo_before();
                if let Some(node) = self.doc.get_mut(id) {
                    node.fill = None;
                }
                self.doc.touch();
            }
            InspectorButton::StrokeNone => {
                let Some(id) = self.single().map(|node| node.id) else {
                    return;
                };
                self.push_undo_before();
                if let Some(node) = self.doc.get_mut(id) {
                    node.stroke = None;
                }
                self.doc.touch();
            }
        }
    }

    fn handle_inspector_press(&mut self, layout_now: layout::Layout) -> bool {
        let Some(panel) = layout_now.inspector else {
            return false;
        };
        // Sections below the panel bottom are not drawn; their hit
        // rects must not act either.
        if self.pointer.y > panel.origin.y + panel.size.height {
            return false;
        }
        for field in FieldId::ORDER {
            // DocName lives in the top bar; its inspector rect alias
            // would shadow the node name field.
            if field == FieldId::DocName {
                continue;
            }
            if layout_now
                .inspector_field_rect(field)
                .is_some_and(|rect| layout::rect_contains(rect, self.pointer))
            {
                self.start_field(field);
                self.field_press(field, layout_now);
                return true;
            }
        }
        for kind in [SliderKind::Opacity, SliderKind::Radius] {
            if layout_now
                .inspector_slider_rect(kind)
                .is_some_and(|rect| layout::rect_contains(rect, self.pointer))
            {
                if let Some(node) = self.single() {
                    let (id, start) = (
                        node.id,
                        match kind {
                            SliderKind::Opacity => f32::from(node.opacity),
                            SliderKind::Radius => node.corner_radius,
                        },
                    );
                    self.push_undo_before();
                    // The gesture stays bound to the node it started
                    // on, even if Tab changes the selection mid-drag.
                    self.slider = Some((kind, id, start));
                    self.apply_slider(kind, id, layout_now);
                }
                return true;
            }
        }
        if self.single().is_some() {
            for fill in [true, false] {
                for (index, color) in SWATCHES.iter().enumerate() {
                    if layout_now
                        .swatch_rect(fill, index)
                        .is_some_and(|rect| layout::rect_contains(rect, self.pointer))
                    {
                        let id = self.single().map(|node| node.id).expect("checked above");
                        self.push_undo_before();
                        if let Some(node) = self.doc.get_mut(id) {
                            if fill {
                                node.fill = Some(*color);
                            } else {
                                let width = node.stroke.map_or(2., |stroke| stroke.width);
                                node.stroke = Some(Stroke {
                                    color: *color,
                                    width,
                                });
                            }
                        }
                        self.doc.touch();
                        return true;
                    }
                }
            }
        }
        for button in INSPECTOR_BUTTONS {
            if layout_now
                .inspector_button_rect(button)
                .is_some_and(|rect| layout::rect_contains(rect, self.pointer))
            {
                self.inspector_button_action(button);
                return true;
            }
        }
        layout_now.in_inspector(self.pointer)
    }

    pub fn input(&mut self, event: InputEvent, size: [f32; 2]) {
        self.sync_layout(size);
        let layout_now = layout::compute(size);
        match event {
            InputEvent::PointerEnter { position } | InputEvent::PointerMotion { position } => {
                self.pointer = Vec2::new(position[0], position[1]);
                let world = self.pointer_world();
                let shift = self.shift_held();
                if let Some((kind, id, _)) = self.slider {
                    self.apply_slider(kind, id, layout_now);
                    return;
                }
                if self.field_drag
                    && let Focus::Field(active) = self.focus
                {
                    self.field_edit.caret = self.field_caret_at(active, layout_now);
                    return;
                }
                if self.text_drag && self.text_edit.is_some() {
                    let edit_id = self.text_edit.as_ref().map(|edit| edit.id);
                    if let Some(edit_id) = edit_id {
                        let cursor = self.text_cursor_at(edit_id, world);
                        if let Some(edit) = &mut self.text_edit {
                            edit.edit.caret = cursor;
                        }
                    }
                    return;
                }
                if matches!(self.drag, Drag::Move { .. }) {
                    self.move_motion(world, size);
                    return;
                }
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
                    Drag::Move { .. } => unreachable!("handled above"),
                    Drag::Resize {
                        id,
                        handle,
                        start_world,
                        start,
                        subtree,
                        ..
                    } => {
                        let mut pointer = world;
                        if self.snap_enabled {
                            pointer = snap_point_to_grid(pointer, 16., 6. / self.camera.zoom);
                        }
                        let next = Self::resized(*start, *handle, pointer, *start_world);
                        let (id, start) = (*id, *start);
                        let subtree = std::mem::take(subtree);
                        if let Some(node) = self.doc.get_mut(id)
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
                        // Descendants follow the container: offsets
                        // and sizes scale in its local frame, rebuilt
                        // from the drag-start snapshot each motion.
                        if !subtree.is_empty() {
                            let ratio =
                                Vec2::new(next.size.x / start.size.x, next.size.y / start.size.y);
                            for saved in &subtree {
                                if let Some(node) = self.doc.nodes.get_mut(saved.index) {
                                    let offset = (saved.xform.center() - start.center())
                                        .rotate(-start.rotation);
                                    let scaled = Vec2::new(offset.x * ratio.x, offset.y * ratio.y);
                                    let center = next.center() + scaled.rotate(start.rotation);
                                    let relative = saved.xform.rotation - start.rotation;
                                    let (new_size, new_relative) =
                                        scaled_child(saved.xform.size, relative, ratio);
                                    node.xform.size = new_size;
                                    node.xform.origin =
                                        clamp_origin(center - node.xform.size * 0.5);
                                    node.xform.rotation = start.rotation + new_relative;
                                    if let (Kind::Path { anchors, .. }, Some(kept)) =
                                        (&mut node.kind, &saved.anchors)
                                    {
                                        anchors.clone_from(kept);
                                        scale_descendant_anchors(
                                            anchors,
                                            saved.xform.size,
                                            node.xform.size,
                                            relative,
                                            new_relative,
                                            ratio,
                                        );
                                    }
                                }
                            }
                        }
                        if let Drag::Resize { subtree: slot, .. } = &mut self.drag {
                            *slot = subtree;
                        }
                    }
                    Drag::Rotate {
                        id,
                        start_pointer_angle,
                        start_rotation,
                        start,
                        subtree,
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
                        let (id, start) = (*id, *start);
                        let subtree = std::mem::take(subtree);
                        if let Some(node) = self.doc.get_mut(id)
                            && node.xform.rotation != rotation
                        {
                            node.xform.rotation = rotation;
                            self.doc.touch();
                        }
                        let delta = rotation - start.rotation;
                        {
                            // Rebuild even at delta zero so returning
                            // to the start angle restores descendants.
                            for saved in &subtree {
                                if let Some(node) = self.doc.nodes.get_mut(saved.index) {
                                    let turned = start.center()
                                        + (saved.xform.center() - start.center()).rotate(delta);
                                    node.xform.size = saved.xform.size;
                                    node.xform.origin =
                                        clamp_origin(turned - node.xform.size * 0.5);
                                    node.xform.rotation = saved.xform.rotation + delta;
                                }
                            }
                        }
                        if let Drag::Rotate { subtree: slot, .. } = &mut self.drag {
                            *slot = subtree;
                        }
                    }
                    Drag::Create { cur_world, .. } => *cur_world = world,
                    Drag::Marquee { cur_world, .. } => *cur_world = world,
                    Drag::PenNew => {
                        if let Some(pen) = &mut self.pen
                            && let Some(anchor) = pen.anchors.last_mut()
                        {
                            anchor.out_handle = Some(world);
                            anchor.in_handle = Some(anchor.pos * 2. - world);
                        }
                    }
                    Drag::PenAnchor {
                        id,
                        index,
                        start_world,
                        start_anchor,
                        start,
                        start_anchors,
                    } => {
                        // Rebuild from the drag-start snapshot: the
                        // previous motion refit the bounds and rebased
                        // every anchor, so start coordinates only mean
                        // anything in the original frame.
                        let delta_local = (world - *start_world).rotate(-start.rotation);
                        if let Some(node) = self.doc.get_mut(*id) {
                            node.xform = *start;
                            if let Kind::Path { anchors, .. } = &mut node.kind
                                && anchors.len() == start_anchors.len()
                            {
                                anchors.copy_from_slice(start_anchors);
                                if let Some(slot) = anchors.get_mut(*index) {
                                    slot.pos = start_anchor.pos + delta_local;
                                    slot.in_handle =
                                        start_anchor.in_handle.map(|point| point + delta_local);
                                    slot.out_handle =
                                        start_anchor.out_handle.map(|point| point + delta_local);
                                }
                            }
                            Self::refit_path_bounds(node);
                            self.doc.touch();
                        }
                    }
                    Drag::PenHandle {
                        id,
                        index,
                        out,
                        start,
                        start_anchors,
                        ..
                    } => {
                        let local = start.to_local(world);
                        if let Some(node) = self.doc.get_mut(*id) {
                            node.xform = *start;
                            if let Kind::Path { anchors, .. } = &mut node.kind
                                && anchors.len() == start_anchors.len()
                            {
                                anchors.copy_from_slice(start_anchors);
                                if let Some(slot) = anchors.get_mut(*index) {
                                    let anchor_pos = slot.pos;
                                    if *out {
                                        slot.out_handle = Some(local);
                                        slot.in_handle = Some(anchor_pos * 2. - local);
                                    } else {
                                        slot.in_handle = Some(local);
                                        slot.out_handle = Some(anchor_pos * 2. - local);
                                    }
                                }
                            }
                            Self::refit_path_bounds(node);
                            self.doc.touch();
                        }
                    }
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
                if button == PointerButton::LEFT {
                    if let Focus::Field(active) = self.focus {
                        let doc_rect = layout_now.doc_name_rect();
                        let inside = if active == FieldId::DocName {
                            layout::rect_contains(doc_rect, self.pointer)
                        } else {
                            layout_now
                                .inspector_field_rect(active)
                                .is_some_and(|rect| layout::rect_contains(rect, self.pointer))
                        };
                        if inside {
                            self.field_press(active, layout_now);
                            return;
                        }
                        if !self.commit_field() {
                            return;
                        }
                    }
                    if layout_now.in_chrome(self.pointer) && self.text_edit.is_some() {
                        self.commit_text_edit();
                    }
                    if self.handle_topbar_press(layout_now, size) {
                        return;
                    }
                    if self.handle_layers_press(layout_now) {
                        return;
                    }
                    if self.handle_inspector_press(layout_now) {
                        return;
                    }
                }
                if button == PointerButton::LEFT
                    && let Some(tool) = layout_now.tool_at(self.pointer)
                {
                    self.set_tool(tool);
                    self.drag = Drag::None;
                    return;
                }
                if !layout_now.in_canvas(self.pointer) {
                    return;
                }
                let world = self.pointer_world();
                // Only buttons with a release handler may start a pan,
                // or a right-button press would stick the drag.
                if button == PointerButton::MIDDLE
                    || (button == PointerButton::LEFT && (self.space || self.tool == Tool::Hand))
                {
                    if self.text_edit.is_some() {
                        self.commit_text_edit();
                    }
                    // Commit any active geometry drag first:
                    // replacing it with a pan would strand its
                    // snapshot, and Escape during the pan would
                    // discard the snapshot without restoring.
                    self.end_drag_for_structural_edit();
                    self.drag = Drag::Pan {
                        start_screen: self.pointer,
                        start_origin: self.camera.origin,
                    };
                    return;
                }
                if button != PointerButton::LEFT {
                    return;
                }
                if self.text_edit.is_some() {
                    let edit_id = self.text_edit.as_ref().map(|edit| edit.id);
                    let inside = edit_id.is_some_and(|id| {
                        self.doc
                            .get(id)
                            .is_some_and(|node| node.contains(world, 0.))
                    });
                    if inside {
                        let id = edit_id.expect("inside implies an edit");
                        let cursor = self.text_cursor_at(id, world);
                        let now = std::time::Instant::now();
                        let is_double = self.last_press.is_some_and(|(previous, when)| {
                            (previous - self.pointer).len() <= 6.
                                && now.duration_since(when) <= std::time::Duration::from_millis(400)
                        });
                        self.last_press = if is_double {
                            None
                        } else {
                            Some((self.pointer, now))
                        };
                        let word = is_double.then(|| {
                            self.doc.get(id).and_then(|node| match &node.kind {
                                Kind::Text { content, .. } => Some(word_range_at(content, cursor)),
                                _ => None,
                            })
                        });
                        let shift = self.shift_held();
                        if let Some(edit) = &mut self.text_edit {
                            if let Some(Some((lo, hi))) = word {
                                edit.edit.select_range(lo, hi);
                            } else if shift {
                                // Extend from where the caret was,
                                // not from the click itself.
                                edit.edit.extend_to(cursor);
                            } else {
                                edit.edit.anchor = Some(cursor);
                                edit.edit.caret = cursor;
                            }
                        }
                        self.text_drag = true;
                        return;
                    }
                    self.commit_text_edit();
                }
                match self.tool {
                    Tool::Zoom => {
                        let factor = if self.shift_held() { 0.8 } else { 1.25 };
                        self.camera.zoom_at(
                            self.pointer,
                            self.canvas_origin,
                            layout_now.canvas_size(),
                            factor,
                        );
                    }
                    Tool::Frame
                    | Tool::Rect
                    | Tool::Ellipse
                    | Tool::Line
                    | Tool::Polygon
                    | Tool::Star
                    | Tool::Text
                    | Tool::Image => {
                        self.drag = Drag::Create {
                            tool: self.tool,
                            start_world: world,
                            cur_world: world,
                            square: self.shift_held(),
                        };
                    }
                    Tool::Pen => self.pen_press(world),
                    Tool::Move | Tool::Hand => {
                        let now = std::time::Instant::now();
                        let is_double = self.last_press.is_some_and(|(previous, at)| {
                            (previous - self.pointer).len() <= 6.
                                && now.duration_since(at) <= std::time::Duration::from_millis(400)
                        });
                        self.last_press = if is_double {
                            None
                        } else {
                            Some((self.pointer, now))
                        };
                        if self.tool == Tool::Move
                            && let Some(hit) = self.handle_at(self.pointer)
                        {
                            self.begin_handle_drag(hit, world);
                            return;
                        }
                        match self.hit_node(world) {
                            Some(id) => {
                                if is_double
                                    && self
                                        .doc
                                        .get(id)
                                        .is_some_and(|node| matches!(node.kind, Kind::Text { .. }))
                                {
                                    let cursor = self.text_cursor_at(id, world);
                                    let word = self.doc.get(id).and_then(|node| match &node.kind {
                                        Kind::Text { content, .. } => {
                                            Some(word_range_at(content, cursor))
                                        }
                                        _ => None,
                                    });
                                    self.select_only(id);
                                    self.start_text_edit(id, cursor);
                                    if let (Some(edit), Some((lo, hi))) =
                                        (&mut self.text_edit, word)
                                    {
                                        edit.edit.select_range(lo, hi);
                                    }
                                    self.text_drag = true;
                                    return;
                                }
                                if self.shift_held() {
                                    self.toggle_select(id);
                                    if !self.selection.contains(&id) {
                                        return;
                                    }
                                } else if !self.selection.contains(&id) {
                                    self.select_only(id);
                                }
                                let starts = self.move_starts();
                                self.begin_drag_snapshot();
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
            } => {
                self.slider = None;
                self.field_drag = false;
                self.text_drag = false;
                match std::mem::replace(&mut self.drag, Drag::None) {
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
                    Drag::PenNew => {}
                    _ => self.commit_drag_snapshot(),
                }
            }
            InputEvent::PointerButton { .. } => {}
            InputEvent::PointerAxis { axis, value } => {
                if !value.is_finite() || value == 0. {
                    return;
                }
                if layout_now.in_layers(self.pointer) {
                    let step = if value > 0. { 3 } else { -3 };
                    let max = self
                        .doc
                        .nodes
                        .len()
                        .saturating_sub(layout_now.layer_visible_rows());
                    let next = self.layer_scroll as i64 + step;
                    self.layer_scroll = (next.max(0) as usize).min(max);
                    return;
                }
                if layout_now.in_chrome(self.pointer) {
                    return;
                }
                let canvas = layout_now.canvas_size();
                if self.ctrl_held() {
                    let factor = 0.9f32.powf(value / 15.);
                    self.camera
                        .zoom_at(self.pointer, self.canvas_origin, canvas, factor);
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
                self.slider = None;
                if matches!(self.focus, Focus::Field(_)) {
                    self.end_field_edit();
                }
                if self.text_edit.is_some() {
                    self.commit_text_edit();
                }
                self.shift_l = false;
                self.shift_r = false;
                self.ctrl_l = false;
                self.ctrl_r = false;
                self.alt_l = false;
                self.alt_r = false;
                self.space = false;
            }
            InputEvent::KeyboardEnter => {}
            InputEvent::HeldKey { key } => self.set_modifier(key, true),
            InputEvent::Key { key, pressed } => {
                self.set_modifier(key, pressed);
                if pressed {
                    if matches!(self.focus, Focus::Field(_)) {
                        self.field_key(key);
                    } else if self.text_edit.is_some() {
                        self.text_key(key);
                    } else {
                        self.key_action(key, size);
                    }
                }
            }
            InputEvent::Text(ch) => {
                if matches!(self.focus, Focus::Field(_)) {
                    // Tab also arrives as a committed scalar on
                    // Windows; the key handler owns navigation, so
                    // the scalar must not land in the next field.
                    if ch != '\n' && ch != '\r' && ch != '\t' {
                        let (lo, hi) = self.field_edit.range(self.edit_buffer.len());
                        let mut text = [0u8; 4];
                        let text = ch.encode_utf8(&mut text);
                        self.field_replace_range(lo, hi, text);
                    }
                } else if self.text_edit.is_some() && ch != '\n' && ch != '\r' {
                    // Enter arrives as both a key event and a committed
                    // scalar on some platforms. The key path owns line
                    // breaks, so committed line endings never double up.
                    let replacement = if ch == '\t' {
                        " ".to_string()
                    } else {
                        ch.to_string()
                    };
                    self.insert_text(&replacement);
                }
            }
        }
    }

    fn move_motion(&mut self, world: Vec2, size: [f32; 2]) {
        let _ = size;
        let Drag::Move {
            start_world,
            starts,
        } = &self.drag
        else {
            return;
        };
        let start_world = *start_world;
        let mut delta = world - start_world;
        self.snap_guides.clear();
        if self.snap_enabled {
            let tol = (6. / self.camera.zoom.max(0.01)).min(64.);
            delta = snap_move(
                &self.doc,
                &self.grid,
                starts,
                delta,
                tol,
                &mut self.snap_scratch,
                &mut self.snap_guides,
            );
        }
        let mut changed = false;
        for (index, origin) in starts.iter() {
            if let Some(node) = self.doc.nodes.get_mut(*index) {
                let next = clamp_origin(*origin + delta);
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

    fn set_modifier(&mut self, key: Key, down: bool) {
        match key {
            Key::LEFT_SHIFT => self.shift_l = down,
            Key::RIGHT_SHIFT => self.shift_r = down,
            Key::LEFT_CONTROL => self.ctrl_l = down,
            Key::RIGHT_CONTROL => self.ctrl_r = down,
            Key::LEFT_ALT => self.alt_l = down,
            Key::RIGHT_ALT => self.alt_r = down,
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
        let subtree = self.subtree_starts(id);
        self.begin_drag_snapshot();
        self.drag = match hit {
            HitKind::Resize(handle) => Drag::Resize {
                id,
                handle,
                start_world: world,
                start: xform,
                start_anchors,
                subtree,
            },
            HitKind::Rotate => {
                let center = xform.center();
                Drag::Rotate {
                    id,
                    start_pointer_angle: (world.y - center.y).atan2(world.x - center.x),
                    start_rotation: xform.rotation,
                    start: xform,
                    subtree,
                }
            }
        };
    }

    fn key_action(&mut self, key: Key, size: [f32; 2]) {
        let layout_now = layout::compute(size);
        if self.ctrl_held() {
            match key {
                Key::Q => self.quit = true,
                Key::S => self.save_document(),
                Key::O => self.open_document(),
                Key::E => self.export_svg(),
                Key::Z => {
                    if self.shift_held() {
                        self.redo();
                    } else {
                        self.undo();
                    }
                }
                Key::Y => self.redo(),
                Key::D => self.duplicate_selection(),
                Key::C => self.copy_selection(),
                Key::X => self.cut_selection(),
                Key::V => self.paste(),
                Key::A => self.select_all(),
                Key::G => {
                    if self.shift_held() {
                        self.ungroup_selection();
                    } else {
                        self.group_selection();
                    }
                }
                Key::EQUAL => {
                    let canvas = layout_now.canvas_size();
                    self.camera.zoom_at(
                        self.canvas_origin + canvas * 0.5,
                        self.canvas_origin,
                        canvas,
                        1.2,
                    );
                }
                Key::MINUS => {
                    let canvas = layout_now.canvas_size();
                    self.camera.zoom_at(
                        self.canvas_origin + canvas * 0.5,
                        self.canvas_origin,
                        canvas,
                        1. / 1.2,
                    );
                }
                Key::DIGIT_0 => {
                    let canvas = layout_now.canvas_size();
                    let factor = 1. / self.camera.zoom;
                    self.camera.zoom_at(
                        self.canvas_origin + canvas * 0.5,
                        self.canvas_origin,
                        canvas,
                        factor,
                    );
                }
                Key::DIGIT_1 if self.shift_held() => self.fit_all(size),
                Key::RIGHT_BRACE => {
                    self.end_drag_for_structural_edit();
                    if !self.selection.is_empty() {
                        self.push_undo_before();
                    }
                    self.step_selection(true);
                }
                Key::LEFT_BRACE => {
                    self.end_drag_for_structural_edit();
                    if !self.selection.is_empty() {
                        self.push_undo_before();
                    }
                    self.step_selection(false);
                }
                _ => {}
            }
            return;
        }
        if key == Key::ENTER && self.pen.is_some() {
            self.finish_pen(false);
            return;
        }
        if self.alt_held() {
            let shift = self.shift_held();
            match key {
                Key::A if shift => self.align(AlignMode::CenterX),
                Key::A => self.align(AlignMode::Left),
                Key::D if shift => self.align(AlignMode::Bottom),
                Key::D => self.align(AlignMode::Right),
                Key::T if shift => self.align(AlignMode::CenterY),
                Key::T => self.align(AlignMode::Top),
                Key::W if shift => self.distribute(false),
                Key::W => self.distribute(true),
                _ => {}
            }
            return;
        }
        if let Some(tool) = Tool::from_key(key) {
            self.set_tool(tool);
            return;
        }
        match key {
            Key::ESCAPE => {
                if let Some((kind, id, start)) = self.slider.take() {
                    // Cancel the slider gesture: restore the
                    // press-time value and drop its undo snapshot.
                    if let Some(node) = self.doc.get_mut(id) {
                        match kind {
                            SliderKind::Opacity => node.opacity = start as u8,
                            SliderKind::Radius => node.corner_radius = start,
                        }
                        self.doc.touch();
                    }
                    self.undo.pop();
                } else if self.pen.is_some() {
                    self.finish_pen(false);
                } else if self.drag.is_active() {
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
                if self.selection.is_empty() {
                    return;
                }
                let step = if self.shift_held() { 10. } else { 1. };
                let delta = match key {
                    Key::LEFT => Vec2::new(-step, 0.),
                    Key::RIGHT => Vec2::new(step, 0.),
                    Key::UP => Vec2::new(0., -step),
                    _ => Vec2::new(0., step),
                };
                self.push_undo_before();
                let starts = self.move_starts();
                self.apply_move_starts(&starts, delta);
            }
            Key::EQUAL => {
                let canvas = layout_now.canvas_size();
                self.camera.zoom_at(
                    self.canvas_origin + canvas * 0.5,
                    self.canvas_origin,
                    canvas,
                    1.2,
                );
            }
            Key::MINUS => {
                let canvas = layout_now.canvas_size();
                self.camera.zoom_at(
                    self.canvas_origin + canvas * 0.5,
                    self.canvas_origin,
                    canvas,
                    1. / 1.2,
                );
            }
            _ => {}
        }
    }
}

fn write_num(out: &mut String, value: f32) {
    use std::fmt::Write as _;
    if !value.is_finite() {
        out.push('0');
        return;
    }
    if (value - value.round()).abs() < 0.005 && value.abs() < 1_000_000. {
        let _ = write!(out, "{}", value.round() as i64);
        return;
    }
    let start = out.len();
    let _ = write!(out, "{value:.2}");
    while out[start..].ends_with('0') {
        out.pop();
    }
    if out[start..].ends_with('.') {
        out.pop();
    }
}

fn line_bounds(content: &str, at: usize) -> (usize, usize) {
    let at = at.min(content.len());
    let start = content[..at].rfind('\n').map_or(0, |index| index + 1);
    let end = content[at..]
        .find('\n')
        .map_or(content.len(), |index| at + index);
    (start, end)
}

fn prev_line_cursor(content: &str, at: usize, column: usize) -> usize {
    let (start, _) = line_bounds(content, at);
    if start == 0 {
        return at;
    }
    let prev_end = start - 1;
    let (prev_start, _) = line_bounds(content, prev_end);
    let mut cursor = prev_start;
    for _ in 0..column {
        let next = Editor::next_char_boundary(content, cursor);
        if next >= prev_end {
            return prev_end;
        }
        cursor = next;
    }
    cursor
}

fn next_line_cursor(content: &str, at: usize, column: usize) -> usize {
    let (_, end) = line_bounds(content, at);
    if end >= content.len() {
        return at;
    }
    let next_start = end + 1;
    let (_, next_end) = line_bounds(content, next_start);
    let mut cursor = next_start;
    for _ in 0..column {
        if cursor >= next_end {
            break;
        }
        cursor = Editor::next_char_boundary(content, cursor);
    }
    cursor.min(next_end)
}

pub fn snap_point_to_grid(point: Vec2, step: f32, tol: f32) -> Vec2 {
    let snap_axis = |value: f32| {
        let nearest = (value / step).round() * step;
        if (value - nearest).abs() <= tol {
            nearest
        } else {
            value
        }
    };
    Vec2::new(snap_axis(point.x), snap_axis(point.y))
}

/// Reused snap candidate storage: motion events must not allocate.
#[derive(Default)]
struct SnapScratch {
    candidates: Vec<usize>,
    lines_x: Vec<f32>,
    lines_y: Vec<f32>,
}

fn snap_move(
    doc: &Document,
    grid: &SpatialGrid,
    starts: &[(usize, Vec2)],
    delta: Vec2,
    tol: f32,
    scratch: &mut SnapScratch,
    guides: &mut Vec<(bool, f32)>,
) -> Vec2 {
    let mut lo: Option<Vec2> = None;
    let mut hi: Option<Vec2> = None;
    for (index, origin) in starts {
        let Some(node) = doc.nodes.get(*index) else {
            continue;
        };
        let shift = *origin - node.xform.origin;
        // Node origins in the live document already sit at starts plus
        // the previous motion delta. shift is start minus live, which
        // is the negative previous delta, so adding it to the live
        // bounds recovers the drag start bounds.
        let (live_lo, live_hi) = node.xform.aabb();
        let start_lo = live_lo + shift;
        let start_hi = live_hi + shift;
        lo = Some(match lo {
            Some(current) => Vec2::new(current.x.min(start_lo.x), current.y.min(start_lo.y)),
            None => start_lo,
        });
        hi = Some(match hi {
            Some(current) => Vec2::new(current.x.max(start_hi.x), current.y.max(start_hi.y)),
            None => start_hi,
        });
    }
    let (Some(lo), Some(hi)) = (lo, hi) else {
        return delta;
    };
    let mut adjusted = delta;
    let edges_x = [
        lo.x + delta.x,
        (lo.x + hi.x) * 0.5 + delta.x,
        hi.x + delta.x,
    ];
    let edges_y = [
        lo.y + delta.y,
        (lo.y + hi.y) * 0.5 + delta.y,
        hi.y + delta.y,
    ];
    // Object candidates first. They win over the coarse grid.
    let search_lo = Vec2::new(lo.x + delta.x - tol * 4., lo.y + delta.y - tol * 4.);
    let search_hi = Vec2::new(hi.x + delta.x + tol * 4., hi.y + delta.y + tol * 4.);
    // The grid holds drag start positions. Movers are excluded below,
    // so their stale entries never contribute a snap line. Starts are
    // ascending indices, so exclusion is a binary search.
    grid.query_rect(search_lo, search_hi, &mut scratch.candidates);
    scratch.lines_x.clear();
    scratch.lines_y.clear();
    for &index in &scratch.candidates {
        if starts.binary_search_by_key(&index, |(at, _)| *at).is_ok() {
            continue;
        }
        let Some(node) = doc.nodes.get(index) else {
            continue;
        };
        let (nlo, nhi) = node.xform.aabb();
        scratch
            .lines_x
            .extend([nlo.x, (nlo.x + nhi.x) * 0.5, nhi.x]);
        scratch
            .lines_y
            .extend([nlo.y, (nlo.y + nhi.y) * 0.5, nhi.y]);
    }
    for axis in 0..2 {
        let (edges, lines) = if axis == 0 {
            (edges_x, &scratch.lines_x)
        } else {
            (edges_y, &scratch.lines_y)
        };
        let mut best: Option<(f32, f32)> = None;
        for edge in edges {
            for line in lines.iter().copied() {
                let diff = line - edge;
                if diff.abs() <= tol && best.is_none_or(|(current, _)| diff.abs() < current.abs()) {
                    best = Some((diff, line));
                }
            }
        }
        if best.is_none() && axis == 0 {
            for edge in edges_x {
                let nearest = (edge / 16.).round() * 16.;
                let diff = nearest - edge;
                if diff.abs() <= tol && best.is_none_or(|(current, _)| diff.abs() < current.abs()) {
                    best = Some((diff, nearest));
                }
            }
        }
        if best.is_none() && axis == 1 {
            for edge in edges_y {
                let nearest = (edge / 16.).round() * 16.;
                let diff = nearest - edge;
                if diff.abs() <= tol && best.is_none_or(|(current, _)| diff.abs() < current.abs()) {
                    best = Some((diff, nearest));
                }
            }
        }
        if let Some((diff, line)) = best {
            if axis == 0 {
                adjusted.x += diff;
                guides.push((true, line));
            } else {
                adjusted.y += diff;
                guides.push((false, line));
            }
        }
    }
    adjusted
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

    fn ctrl_press(editor: &mut Editor, which: Key) {
        editor.input(key(Key::LEFT_CONTROL, true), SIZE);
        press(editor, which);
        editor.input(key(Key::LEFT_CONTROL, false), SIZE);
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

    fn named_id(editor: &Editor, name: &str) -> NodeId {
        editor
            .doc
            .nodes
            .iter()
            .find(|node| node.name == name)
            .unwrap()
            .id
    }

    #[test]
    fn click_selects_topmost_and_empty_click_clears_via_marquee() {
        let mut editor = Editor::new(demo_document());
        editor.fit_all(SIZE);
        let point = screen(&editor, Vec2::new(200., 250.));
        click(&mut editor, point);
        let hero_id = hero(&editor).id;
        assert_eq!(editor.selection, vec![hero_id]);
        let empty = screen(&editor, Vec2::new(100., 900.));
        at(&mut editor, empty);
        editor.input(button(PointerButton::LEFT, true), SIZE);
        assert_eq!(editor.selection.len(), 1);
        editor.input(button(PointerButton::LEFT, false), SIZE);
        assert!(editor.selection.is_empty());
    }

    #[test]
    fn drag_moves_frame_children_once() {
        let mut editor = Editor::new(demo_document());
        editor.snap_enabled = false;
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
        // Canvas starts right of the toolbar and below the topbar, so
        // screen (100, 80) is world (44, 40).
        assert_eq!(first.xform.origin, Vec2::new(44., 40.));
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
        editor.sync_layout(SIZE);
        at(&mut editor, [450., 325.]);
        let before = editor.camera;
        editor.input(axis(PointerAxis::VERTICAL, 30.), SIZE);
        assert_eq!(editor.camera.origin.y, before.origin.y + 30. / before.zoom);
        let anchored_before = editor
            .camera
            .to_world(Vec2::new(450., 325.), editor.canvas_origin());
        editor.input(key(Key::LEFT_CONTROL, true), SIZE);
        editor.input(axis(PointerAxis::VERTICAL, -15.), SIZE);
        editor.input(key(Key::LEFT_CONTROL, false), SIZE);
        assert!(editor.camera.zoom > before.zoom);
        let anchored_after = editor
            .camera
            .to_world(Vec2::new(450., 325.), editor.canvas_origin());
        assert!((anchored_after.x - anchored_before.x).abs() < 0.01);
        assert!((anchored_after.y - anchored_before.y).abs() < 0.01);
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
        // Screen x is offset by the toolbar width.
        assert_eq!(line.xform.center(), Vec2::new(244., 60.));
        assert_eq!(line.xform.size.x, 400.);
        assert_eq!(line.xform.rotation, 0.);
        press(&mut editor, Key::L);
        at(&mut editor, [100., 100.]);
        editor.input(button(PointerButton::LEFT, true), SIZE);
        editor.input(motion([300., 300.]), SIZE);
        editor.input(button(PointerButton::LEFT, false), SIZE);
        let diagonal = &editor.doc.nodes[1];
        assert_eq!(diagonal.xform.center(), Vec2::new(144., 160.));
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
    fn pen_places_anchors_with_mirrored_handles_and_closes() {
        let mut editor = Editor::new(Document::empty("t"));
        editor.camera = Camera2 {
            origin: Vec2::new(0., 0.),
            zoom: 1.,
        };
        editor.sync_layout([200., 200.]);
        press(&mut editor, Key::P);
        assert_eq!(editor.tool, Tool::Pen);
        let click_world = |editor: &mut Editor, world: Vec2| {
            let point = editor.to_screen(world);
            at(editor, [point.x, point.y]);
            editor.input(button(PointerButton::LEFT, true), SIZE);
            editor.input(button(PointerButton::LEFT, false), SIZE);
        };
        click_world(&mut editor, Vec2::new(100., 100.));
        // Dragging from the second anchor pulls a mirrored handle pair.
        let second = editor.to_screen(Vec2::new(200., 100.));
        at(&mut editor, [second.x, second.y]);
        editor.input(button(PointerButton::LEFT, true), SIZE);
        let pulled = editor.to_screen(Vec2::new(240., 140.));
        editor.input(motion([pulled.x, pulled.y]), SIZE);
        editor.input(button(PointerButton::LEFT, false), SIZE);
        click_world(&mut editor, Vec2::new(240., 220.));
        // Pressing near the first anchor closes with three anchors.
        click_world(&mut editor, Vec2::new(100., 100.));
        let path = editor
            .doc
            .nodes
            .iter()
            .find(|node| matches!(node.kind, Kind::Path { .. }))
            .expect("finished path node");
        let Kind::Path { anchors, closed } = &path.kind else {
            unreachable!()
        };
        assert_eq!(anchors.len(), 3);
        assert!(*closed);
        let pulled_anchor = &anchors[1];
        let out = pulled_anchor.out_handle.expect("dragged handle");
        let inn = pulled_anchor.in_handle.expect("mirrored handle");
        assert!((out.x - (inn.x)).abs() > 1. || (out.y - inn.y).abs() > 1.);
        assert!(editor.pen.is_none());
    }

    #[test]
    fn pen_anchor_drag_moves_only_that_anchor() {
        let mut editor = Editor::new(demo_document());
        editor.fit_all(SIZE);
        press(&mut editor, Key::P);
        let blob = editor
            .doc
            .nodes
            .iter()
            .find(|n| n.name == "Blob path")
            .unwrap()
            .clone();
        let Kind::Path { anchors, .. } = &blob.kind else {
            unreachable!()
        };
        let first = anchors[0].pos;
        let second_before = anchors[1].pos;
        let at_first = editor.to_screen(blob.xform.to_world(first));
        at(&mut editor, [at_first.x, at_first.y]);
        editor.input(button(PointerButton::LEFT, true), SIZE);
        assert!(matches!(editor.drag, Drag::PenAnchor { .. }));
        let moved = editor.to_screen(blob.xform.to_world(first + Vec2::new(30., 10.)));
        editor.input(motion([moved.x, moved.y]), SIZE);
        editor.input(button(PointerButton::LEFT, false), SIZE);
        let after = editor.doc.get(blob.id).unwrap().clone();
        let Kind::Path { anchors, .. } = &after.kind else {
            unreachable!()
        };
        // Bounds refit rebases local coordinates, so compare in world
        // space. The untouched anchor keeps its world position too.
        let expect_first = blob.xform.to_world(first + Vec2::new(30., 10.));
        let landed = after.xform.to_world(anchors[0].pos);
        assert!((landed.x - expect_first.x).abs() < 0.01);
        assert!((landed.y - expect_first.y).abs() < 0.01);
        let expect_second = blob.xform.to_world(second_before);
        let landed_second = after.xform.to_world(anchors[1].pos);
        assert!((landed_second.x - expect_second.x).abs() < 0.01);
        assert!((landed_second.y - expect_second.y).abs() < 0.01);
    }

    #[test]
    fn text_tool_creates_and_edits_with_cursor_and_selection() {
        let mut editor = Editor::new(Document::empty("t"));
        press(&mut editor, Key::T);
        click(&mut editor, [200., 200.]);
        assert!(editor.text_edit.is_some());
        for ch in "hi".chars() {
            editor.input(InputEvent::Text(ch), SIZE);
        }
        let id = editor.text_edit.as_ref().unwrap().id;
        let content = |editor: &Editor| match &editor.doc.get(id).unwrap().kind {
            Kind::Text { content, .. } => content.clone(),
            _ => unreachable!(),
        };
        assert_eq!(content(&editor), "hi");
        press(&mut editor, Key::BACKSPACE);
        assert_eq!(content(&editor), "h");
        editor.input(InputEvent::Text('!'), SIZE);
        assert_eq!(content(&editor), "h!");
        // Shift+left selects "!", typing replaces it.
        editor.input(key(Key::LEFT_SHIFT, true), SIZE);
        press(&mut editor, Key::LEFT);
        editor.input(key(Key::LEFT_SHIFT, false), SIZE);
        editor.input(InputEvent::Text('?'), SIZE);
        assert_eq!(content(&editor), "h?");
        press(&mut editor, Key::ENTER);
        editor.input(InputEvent::Text('x'), SIZE);
        assert_eq!(content(&editor), "h?\nx");
        press(&mut editor, Key::ESCAPE);
        assert!(editor.text_edit.is_none());
        assert_eq!(editor.selection, vec![id]);
        // Undo returns to the pre-edit empty content document state.
        editor.undo();
        let restored = match &editor.doc.get(id).unwrap().kind {
            Kind::Text { content, .. } => content.clone(),
            _ => unreachable!(),
        };
        assert_eq!(restored, "");
    }

    #[test]
    fn group_ungroup_align_and_distribute_keep_order() {
        let mut doc = Document::empty("t");
        let add = |doc: &mut Document, name: &str, x: f32, y: f32| {
            let id = doc.mint().unwrap();
            let mut node = Node::new(
                id,
                name,
                Kind::Rect,
                Xform::new(Vec2::new(x, y), Vec2::new(50., 40.)),
            );
            node.fill = Some([255, 255, 255, 255]);
            doc.add_top(node);
            id
        };
        let a = add(&mut doc, "a", 0., 0.);
        let b = add(&mut doc, "b", 100., 10.);
        let c = add(&mut doc, "c", 300., 20.);
        let mut editor = Editor::new(doc);
        editor.selection = vec![a, b, c];
        editor.align(AlignMode::Top);
        for id in [a, b, c] {
            assert_eq!(editor.doc.get(id).unwrap().xform.origin.y, 0.);
        }
        editor.selection = vec![a, b, c];
        editor.distribute(true);
        let centers: Vec<f32> = [a, b, c]
            .iter()
            .map(|id| editor.doc.get(*id).unwrap().xform.origin.x)
            .collect();
        assert!((centers[1] - (centers[0] + centers[2]) * 0.5).abs() < 0.01);
        editor.selection = vec![a, b];
        editor.group_selection();
        let group_id = editor.selection[0];
        assert!(matches!(
            editor.doc.get(group_id).unwrap().kind,
            Kind::Group
        ));
        assert_eq!(editor.doc.descendants(group_id).len(), 2);
        editor.ungroup_selection();
        assert_eq!(editor.selection.len(), 2);
        assert!(editor.doc.get(group_id).is_none());
        editor.undo();
        assert!(editor.doc.get(group_id).is_some());
    }

    #[test]
    fn select_all_includes_group_roots_for_copy_and_delete() {
        let mut doc = Document::empty("t");
        let a = doc.mint().unwrap();
        doc.add_top(Node::new(
            a,
            "a",
            Kind::Rect,
            Xform::new(Vec2::new(0., 0.), Vec2::new(10., 10.)),
        ));
        let b = doc.mint().unwrap();
        doc.add_top(Node::new(
            b,
            "b",
            Kind::Rect,
            Xform::new(Vec2::new(20., 0.), Vec2::new(10., 10.)),
        ));
        let mut editor = Editor::new(doc);
        editor.selection = vec![a, b];
        editor.group_selection();
        let group_id = editor.selection[0];
        assert!(matches!(
            editor.doc.get(group_id).unwrap().kind,
            Kind::Group
        ));
        editor.select_all();
        assert!(
            editor.selection.contains(&group_id),
            "select all must include the group root"
        );
        editor.copy_selection();
        editor.paste();
        let pasted_groups: Vec<_> = editor
            .doc
            .nodes
            .iter()
            .filter(|node| matches!(node.kind, Kind::Group))
            .collect();
        assert_eq!(pasted_groups.len(), 2, "paste must keep the grouping");
        let pasted_group = pasted_groups
            .iter()
            .find(|node| node.id != group_id)
            .expect("pasted group");
        assert_eq!(editor.doc.descendants(pasted_group.id).len(), 2);
        editor.undo();
        editor.select_all();
        editor.delete_selection();
        assert!(editor.doc.nodes.is_empty(), "delete leaves no empty group");
    }

    #[test]
    fn locked_group_child_hit_cannot_drag_the_group() {
        let mut doc = Document::empty("t");
        let a = doc.mint().unwrap();
        doc.add_top(Node::new(
            a,
            "a",
            Kind::Rect,
            Xform::new(Vec2::new(100., 100.), Vec2::new(40., 40.)),
        ));
        let b = doc.mint().unwrap();
        doc.add_top(Node::new(
            b,
            "b",
            Kind::Rect,
            Xform::new(Vec2::new(160., 100.), Vec2::new(40., 40.)),
        ));
        let mut editor = Editor::new(doc);
        editor.selection = vec![a, b];
        editor.group_selection();
        let group_id = editor.selection[0];
        let group_origin = editor.doc.get(group_id).unwrap().xform.origin;
        editor.doc.get_mut(group_id).unwrap().locked = true;
        editor.doc.touch();
        editor.fit_all(SIZE);
        // World (120, 120) is inside the unlocked first child,
        // whose group ancestor is locked: no hit, and no drag.
        assert_eq!(editor.hit_node(Vec2::new(120., 120.)), None);
        let start = screen(&editor, Vec2::new(120., 120.));
        let moved = screen(&editor, Vec2::new(150., 120.));
        at(&mut editor, start);
        editor.input(button(PointerButton::LEFT, true), SIZE);
        editor.input(motion(moved), SIZE);
        editor.input(button(PointerButton::LEFT, false), SIZE);
        assert_eq!(editor.doc.get(group_id).unwrap().xform.origin, group_origin);
    }

    #[test]
    fn select_all_and_marquee_skip_locked_subtrees() {
        let mut doc = Document::empty("t");
        let a = doc.mint().unwrap();
        doc.add_top(Node::new(
            a,
            "a",
            Kind::Rect,
            Xform::new(Vec2::new(100., 100.), Vec2::new(40., 40.)),
        ));
        let b = doc.mint().unwrap();
        doc.add_top(Node::new(
            b,
            "b",
            Kind::Rect,
            Xform::new(Vec2::new(160., 100.), Vec2::new(40., 40.)),
        ));
        let mut editor = Editor::new(doc);
        editor.selection = vec![a, b];
        editor.group_selection();
        let group_id = editor.selection[0];
        editor.doc.get_mut(group_id).unwrap().locked = true;
        editor.doc.touch();
        editor.fit_all(SIZE);
        // Ctrl+A path: neither the locked group nor its unlocked
        // children are eligible, so nudging cannot move them.
        editor.select_all();
        assert!(
            editor.selection.is_empty(),
            "selection: {:?}",
            editor.selection
        );
        press(&mut editor, Key::RIGHT);
        assert_eq!(editor.doc.get(a).unwrap().xform.origin.x, 100.);
        // Marquee path: dragging a box over the locked subtree
        // selects nothing inside it.
        let start = screen(&editor, Vec2::new(90., 90.));
        let end = screen(&editor, Vec2::new(210., 150.));
        at(&mut editor, start);
        editor.input(button(PointerButton::LEFT, true), SIZE);
        editor.input(motion(end), SIZE);
        editor.input(button(PointerButton::LEFT, false), SIZE);
        assert!(
            editor.selection.is_empty(),
            "selection: {:?}",
            editor.selection
        );
    }

    #[test]
    fn duplicate_copy_paste_and_undo_redo() {
        let mut editor = Editor::new(demo_document());
        editor.fit_all(SIZE);
        let hero_id = hero(&editor).id;
        editor.selection = vec![hero_id];
        editor.duplicate_selection();
        assert_eq!(editor.selection.len(), 1);
        let copy_id = editor.selection[0];
        assert_ne!(copy_id, hero_id);
        assert_eq!(
            editor.doc.get(copy_id).unwrap().xform.origin,
            hero(&editor).xform.origin + Vec2::new(16., 16.)
        );
        editor.copy_selection();
        editor.paste();
        let pasted = editor.selection[0];
        assert_ne!(pasted, copy_id);
        editor.undo();
        assert!(editor.doc.get(pasted).is_none());
        editor.redo();
        assert!(editor.doc.get(pasted).is_some());
        editor.selection = vec![pasted];
        editor.delete_selection();
        assert!(editor.doc.get(pasted).is_none());
        editor.undo();
        assert!(editor.doc.get(pasted).is_some());
    }

    #[test]
    fn keyboard_undo_redo_shortcuts_round_trip() {
        let mut editor = Editor::new(demo_document());
        let hero_id = hero(&editor).id;
        editor.selection = vec![hero_id];
        let origin = hero(&editor).xform.origin;
        press(&mut editor, Key::RIGHT);
        assert_ne!(hero(&editor).xform.origin, origin);
        ctrl_press(&mut editor, Key::Z);
        assert_eq!(hero(&editor).xform.origin, origin);
        ctrl_press(&mut editor, Key::Y);
        assert_ne!(hero(&editor).xform.origin, origin);
        ctrl_press(&mut editor, Key::Z);
        assert_eq!(hero(&editor).xform.origin, origin);
    }

    #[test]
    fn undo_after_cancelling_a_drag_records_nothing() {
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
        press(&mut editor, Key::ESCAPE);
        assert_eq!(hero(&editor).xform.origin, origin);
        assert!(editor.undo.is_empty());
    }

    #[test]
    fn move_drag_snaps_to_the_grid_with_a_guide() {
        let mut editor = Editor::new(Document::empty("t"));
        editor.camera = Camera2 {
            origin: Vec2::new(0., 0.),
            zoom: 1.,
        };
        let id = editor.doc.mint().unwrap();
        let mut node = Node::new(
            id,
            "box",
            Kind::Rect,
            Xform::new(Vec2::new(10., 10.), Vec2::new(40., 40.)),
        );
        node.fill = Some([255, 255, 255, 255]);
        editor.doc.add_top(node);
        editor.selection = vec![id];
        editor.sync_layout(SIZE);
        let start = editor.to_screen(Vec2::new(20., 20.));
        at(&mut editor, [start.x, start.y]);
        editor.input(button(PointerButton::LEFT, true), SIZE);
        // Aim the left edge at 47, just beside the 48 grid line.
        let target = editor.to_screen(Vec2::new(57., 20.));
        editor.input(motion([target.x, target.y]), SIZE);
        let origin = editor.doc.get(id).unwrap().xform.origin;
        assert!((origin.x - 48.).abs() < 0.01, "origin {origin:?}");
        assert!(editor.snap_guides.contains(&(true, 48.)));
        editor.input(button(PointerButton::LEFT, false), SIZE);
    }

    const SIZE2: [f32; 2] = [1440., 900.];

    fn tap_rect(editor: &mut Editor, size: [f32; 2], rect: risco::Rect) {
        let center = [
            rect.origin.x + rect.size.width * 0.5,
            rect.origin.y + rect.size.height * 0.5,
        ];
        editor.input(enter(center), size);
        editor.input(button(PointerButton::LEFT, true), size);
        editor.input(button(PointerButton::LEFT, false), size);
    }

    fn tap_key(editor: &mut Editor, size: [f32; 2], which: Key) {
        editor.input(key(which, true), size);
        editor.input(key(which, false), size);
    }

    #[test]
    fn inspector_x_field_commits_rejects_and_cancels() {
        let mut editor = Editor::new(demo_document());
        editor.fit_all(SIZE2);
        let hero_id = named_id(&editor, "Hero");
        editor.selection = vec![hero_id];
        let layout_now = crate::layout::compute(SIZE2);
        let field = layout_now.inspector_field_rect(FieldId::X).unwrap();
        tap_rect(&mut editor, SIZE2, field);
        assert_eq!(editor.focus, Focus::Field(FieldId::X));
        assert_eq!(editor.edit_buffer, "64");
        for ch in "abc".chars() {
            editor.input(InputEvent::Text(ch), SIZE2);
        }
        tap_key(&mut editor, SIZE2, Key::ENTER);
        assert_eq!(editor.focus, Focus::Field(FieldId::X));
        assert!(editor.field_error);
        for _ in 0..5 {
            tap_key(&mut editor, SIZE2, Key::BACKSPACE);
        }
        for ch in "120".chars() {
            editor.input(InputEvent::Text(ch), SIZE2);
        }
        tap_key(&mut editor, SIZE2, Key::ENTER);
        assert_eq!(editor.focus, Focus::Canvas);
        assert_eq!(editor.doc.get(hero_id).unwrap().xform.origin.x, 120.);
        editor.undo();
        assert_eq!(editor.doc.get(hero_id).unwrap().xform.origin.x, 64.);
        // Escape cancels without applying.
        editor.selection = vec![hero_id];
        tap_rect(&mut editor, SIZE2, field);
        editor.input(InputEvent::Text('9'), SIZE2);
        tap_key(&mut editor, SIZE2, Key::ESCAPE);
        assert_eq!(editor.focus, Focus::Canvas);
        assert_eq!(editor.doc.get(hero_id).unwrap().xform.origin.x, 64.);
    }

    fn ctrl_tap(editor: &mut Editor, size: [f32; 2], which: Key) {
        editor.input(key(Key::LEFT_CONTROL, true), size);
        tap_key(editor, size, which);
        editor.input(key(Key::LEFT_CONTROL, false), size);
    }

    fn shift_tap(editor: &mut Editor, size: [f32; 2], which: Key) {
        editor.input(key(Key::LEFT_SHIFT, true), size);
        tap_key(editor, size, which);
        editor.input(key(Key::LEFT_SHIFT, false), size);
    }

    #[test]
    fn field_typing_inserts_at_the_caret_instead_of_replacing() {
        let mut editor = Editor::new(demo_document());
        editor.fit_all(SIZE2);
        let hero_id = named_id(&editor, "Hero");
        editor.selection = vec![hero_id];
        let layout_now = crate::layout::compute(SIZE2);
        let field = layout_now.inspector_field_rect(FieldId::X).unwrap();
        tap_rect(&mut editor, SIZE2, field);
        assert_eq!(editor.edit_buffer, "64");
        // Focus alone selects nothing: typing appends at the end
        // like any other program instead of clearing the value.
        editor.input(InputEvent::Text('9'), SIZE2);
        assert_eq!(editor.edit_buffer, "649");
        // Left moves the caret, typing inserts there.
        tap_key(&mut editor, SIZE2, Key::LEFT);
        editor.input(InputEvent::Text('0'), SIZE2);
        assert_eq!(editor.edit_buffer, "6409");
        // Home and End jump to the bounds; Delete erases forward
        // one scalar, never the whole buffer.
        tap_key(&mut editor, SIZE2, Key::HOME);
        tap_key(&mut editor, SIZE2, Key::DELETE);
        assert_eq!(editor.edit_buffer, "409");
        tap_key(&mut editor, SIZE2, Key::END);
        tap_key(&mut editor, SIZE2, Key::BACKSPACE);
        assert_eq!(editor.edit_buffer, "40");
        tap_key(&mut editor, SIZE2, Key::ESCAPE);
    }

    #[test]
    fn field_ctrl_a_selects_all_and_selection_edits_replace() {
        let mut editor = Editor::new(demo_document());
        editor.fit_all(SIZE2);
        let hero_id = named_id(&editor, "Hero");
        editor.selection = vec![hero_id];
        let layout_now = crate::layout::compute(SIZE2);
        let field = layout_now.inspector_field_rect(FieldId::X).unwrap();
        tap_rect(&mut editor, SIZE2, field);
        ctrl_tap(&mut editor, SIZE2, Key::A);
        editor.input(InputEvent::Text('7'), SIZE2);
        assert_eq!(editor.edit_buffer, "7");
        // A selection collapsed by a bare arrow lands on its edge.
        ctrl_tap(&mut editor, SIZE2, Key::A);
        tap_key(&mut editor, SIZE2, Key::LEFT);
        editor.input(InputEvent::Text('8'), SIZE2);
        assert_eq!(editor.edit_buffer, "87");
        // Shift+Right extends, typing replaces the extension.
        shift_tap(&mut editor, SIZE2, Key::HOME);
        tap_key(&mut editor, SIZE2, Key::BACKSPACE);
        assert_eq!(editor.edit_buffer, "7");
        tap_key(&mut editor, SIZE2, Key::ESCAPE);
    }

    #[test]
    fn field_word_jump_and_ctrl_z_edit_the_buffer() {
        let mut editor = Editor::new(demo_document());
        editor.fit_all(SIZE2);
        editor.doc.name = "hello world demo".to_string();
        let layout_now = crate::layout::compute(SIZE2);
        tap_rect(&mut editor, SIZE2, layout_now.doc_name_rect());
        assert_eq!(editor.edit_buffer, "hello world demo");
        tap_key(&mut editor, SIZE2, Key::HOME);
        editor.input(key(Key::LEFT_CONTROL, true), SIZE2);
        tap_key(&mut editor, SIZE2, Key::RIGHT);
        editor.input(key(Key::LEFT_CONTROL, false), SIZE2);
        editor.input(InputEvent::Text('X'), SIZE2);
        assert_eq!(editor.edit_buffer, "hello Xworld demo");
        // Ctrl+Z undoes the buffer edit, redo reapplies it.
        ctrl_tap(&mut editor, SIZE2, Key::Z);
        assert_eq!(editor.edit_buffer, "hello world demo");
        ctrl_tap(&mut editor, SIZE2, Key::Y);
        assert_eq!(editor.edit_buffer, "hello Xworld demo");
        tap_key(&mut editor, SIZE2, Key::ESCAPE);
        assert_eq!(editor.doc.name, "hello world demo");
    }

    #[test]
    fn field_click_positions_caret_and_drag_selects() {
        let mut editor = Editor::new(demo_document());
        editor.fit_all(SIZE2);
        let hero_id = named_id(&editor, "Hero");
        editor.selection = vec![hero_id];
        let layout_now = crate::layout::compute(SIZE2);
        let rect = layout_now.inspector_field_rect(FieldId::X).unwrap();
        let one = editor.font.measure("6", 1.).unwrap().width;
        let between = [rect.origin.x + 7. + one, rect.origin.y + 13.];
        editor.input(enter(between), SIZE2);
        editor.input(button(PointerButton::LEFT, true), SIZE2);
        editor.input(button(PointerButton::LEFT, false), SIZE2);
        assert_eq!(editor.focus, Focus::Field(FieldId::X));
        editor.input(InputEvent::Text('0'), SIZE2);
        assert_eq!(editor.edit_buffer, "604");
        tap_key(&mut editor, SIZE2, Key::ESCAPE);
        // Press after the first digit, drag past the end, type
        // over the dragged range.
        editor.input(enter(between), SIZE2);
        editor.input(button(PointerButton::LEFT, true), SIZE2);
        editor.input(
            motion([rect.origin.x + rect.size.width - 4., rect.origin.y + 13.]),
            SIZE2,
        );
        editor.input(button(PointerButton::LEFT, false), SIZE2);
        editor.input(InputEvent::Text('9'), SIZE2);
        assert_eq!(editor.edit_buffer, "69");
        tap_key(&mut editor, SIZE2, Key::ESCAPE);
    }

    #[test]
    fn canvas_text_word_jump_and_double_click_word_selection() {
        let mut editor = Editor::new(Document::empty("t"));
        press(&mut editor, Key::T);
        click(&mut editor, [200., 200.]);
        assert!(editor.text_edit.is_some());
        let id = editor.text_edit.as_ref().unwrap().id;
        let content = |editor: &Editor| match &editor.doc.get(id).unwrap().kind {
            Kind::Text { content, .. } => content.clone(),
            _ => unreachable!(),
        };
        for ch in "hello world".chars() {
            editor.input(InputEvent::Text(ch), SIZE);
        }
        tap_key(&mut editor, SIZE, Key::HOME);
        editor.input(key(Key::LEFT_CONTROL, true), SIZE);
        tap_key(&mut editor, SIZE, Key::RIGHT);
        editor.input(key(Key::LEFT_CONTROL, false), SIZE);
        editor.input(InputEvent::Text('X'), SIZE);
        assert_eq!(content(&editor), "hello Xworld");
        // Double-clicking a word selects it for replacement.
        let origin = editor.doc.get(id).unwrap().xform.origin;
        let at_world = screen(&editor, origin + Vec2::new(3., 3.));
        click(&mut editor, at_world);
        click(&mut editor, at_world);
        editor.input(InputEvent::Text('Y'), SIZE);
        assert_eq!(content(&editor), "Y Xworld");
        press(&mut editor, Key::ESCAPE);
    }

    #[test]
    fn hover_cursor_matches_the_region_under_the_pointer() {
        let mut editor = Editor::new(demo_document());
        editor.fit_all(SIZE2);
        let hero_id = named_id(&editor, "Hero");
        editor.selection = vec![hero_id];
        let layout_now = crate::layout::compute(SIZE2);
        let field = layout_now.inspector_field_rect(FieldId::X).unwrap();
        editor.input(enter([field.origin.x + 10., field.origin.y + 10.]), SIZE2);
        assert_eq!(editor.hover_cursor(SIZE2), risco::CursorShape::Text);
        let undo = layout_now.top_button_rect(crate::layout::TopButton::Undo);
        editor.input(enter([undo.origin.x + 4., undo.origin.y + 4.]), SIZE2);
        assert_eq!(editor.hover_cursor(SIZE2), risco::CursorShape::Pointer);
        let canvas = layout_now.canvas_origin();
        editor.input(enter([canvas.x + 30., canvas.y + 30.]), SIZE2);
        assert_eq!(editor.hover_cursor(SIZE2), risco::CursorShape::Move);
    }

    #[test]
    fn typing_in_a_field_never_fires_tool_shortcuts() {
        let mut editor = Editor::new(demo_document());
        editor.fit_all(SIZE2);
        let hero_id = named_id(&editor, "Hero");
        editor.selection = vec![hero_id];
        editor.tool = Tool::Rect;
        let layout_now = crate::layout::compute(SIZE2);
        let field = layout_now.inspector_field_rect(FieldId::X).unwrap();
        tap_rect(&mut editor, SIZE2, field);
        // T and V are tool shortcuts on the canvas. Inside the
        // field they are inert keys; the character arrives as
        // text instead and the tool stays put.
        tap_key(&mut editor, SIZE2, Key::T);
        tap_key(&mut editor, SIZE2, Key::V);
        assert_eq!(editor.tool, Tool::Rect);
        editor.input(InputEvent::Text('t'), SIZE2);
        assert!(editor.edit_buffer.ends_with('t'));
        assert_eq!(editor.tool, Tool::Rect);
        tap_key(&mut editor, SIZE2, Key::ESCAPE);
    }

    #[test]
    fn ctrl_z_is_inert_while_editing_canvas_text() {
        let mut editor = Editor::new(Document::empty("t"));
        press(&mut editor, Key::T);
        click(&mut editor, [200., 200.]);
        for ch in "hi".chars() {
            editor.input(InputEvent::Text(ch), SIZE);
        }
        let id = editor.text_edit.as_ref().unwrap().id;
        ctrl_tap(&mut editor, SIZE, Key::Z);
        // The edit session owns the text until it commits; the
        // document undo stack is untouched mid-edit.
        assert!(editor.text_edit.is_some());
        let content = match &editor.doc.get(id).unwrap().kind {
            Kind::Text { content, .. } => content.clone(),
            _ => unreachable!(),
        };
        assert_eq!(content, "hi");
        press(&mut editor, Key::ESCAPE);
    }

    #[test]
    fn layers_panel_selects_toggles_eye_and_scrolls() {
        let mut editor = Editor::new(demo_document());
        editor.fit_all(SIZE2);
        let layout_now = crate::layout::compute(SIZE2);
        let total = editor.doc.nodes.len();
        let hero_id = named_id(&editor, "Hero");
        let hero_at = editor.doc.index(hero_id).unwrap();
        let row = total - 1 - hero_at;
        assert!(row < layout_now.layer_visible_rows());
        let row_rect = layout_now.layer_row_rect(row).unwrap();
        tap_rect(&mut editor, SIZE2, row_rect);
        assert_eq!(editor.selection, vec![hero_id]);
        let eye = layout_now.layer_eye_rect(row).unwrap();
        tap_rect(&mut editor, SIZE2, eye);
        assert!(!editor.doc.get(hero_id).unwrap().visible);
        tap_rect(&mut editor, SIZE2, eye);
        assert!(editor.doc.get(hero_id).unwrap().visible);
        // Everything fits, so scrolling clamps at zero instead of
        // pushing the list past its end.
        editor.input(enter([120., 200.]), SIZE2);
        editor.input(axis(PointerAxis::VERTICAL, 30.), SIZE2);
        assert_eq!(editor.layer_scroll, 0);
        // A short window hides rows; now the wheel scrolls, still
        // clamped to the last full page.
        let short = [SIZE2[0], 300.];
        editor.input(enter([120., 200.]), short);
        editor.input(axis(PointerAxis::VERTICAL, 30.), short);
        let visible = crate::layout::compute(short).layer_visible_rows();
        assert_eq!(editor.layer_scroll, (total - visible).min(3));
        assert!(editor.layer_scroll > 0);
    }

    #[test]
    fn opacity_slider_swatch_and_topbar_undo_work() {
        let mut editor = Editor::new(demo_document());
        editor.fit_all(SIZE2);
        let hero_id = named_id(&editor, "Hero");
        editor.selection = vec![hero_id];
        let layout_now = crate::layout::compute(SIZE2);
        let track = layout_now
            .inspector_slider_rect(crate::layout::SliderKind::Opacity)
            .unwrap();
        let start = [track.origin.x + track.size.width * 0.1, track.origin.y + 3.];
        editor.input(enter(start), SIZE2);
        editor.input(button(PointerButton::LEFT, true), SIZE2);
        let target = [track.origin.x + track.size.width * 0.8, track.origin.y + 3.];
        editor.input(motion(target), SIZE2);
        editor.input(button(PointerButton::LEFT, false), SIZE2);
        let opacity = editor.doc.get(hero_id).unwrap().opacity;
        assert!(opacity > 180, "opacity {opacity}");
        let swatch = layout_now.swatch_rect(true, 4).unwrap();
        tap_rect(&mut editor, SIZE2, swatch);
        assert_eq!(editor.doc.get(hero_id).unwrap().fill, Some(SWATCHES[4]));
        tap_key(&mut editor, SIZE2, Key::DELETE);
        assert!(editor.doc.get(hero_id).is_none());
        let undo = layout_now.top_button_rect(crate::layout::TopButton::Undo);
        tap_rect(&mut editor, SIZE2, undo);
        assert!(editor.doc.get(hero_id).is_some());
    }

    #[test]
    fn align_button_aligns_the_selection() {
        let mut editor = Editor::new(demo_document());
        editor.fit_all(SIZE2);
        let hero_id = named_id(&editor, "Hero");
        let sun_id = named_id(&editor, "Sun");
        editor.selection = vec![hero_id, sun_id];
        let layout_now = crate::layout::compute(SIZE2);
        let button = layout_now
            .inspector_button_rect(InspectorButton::Align(AlignMode::Left))
            .unwrap();
        tap_rect(&mut editor, SIZE2, button);
        assert_eq!(
            editor.doc.get(sun_id).unwrap().xform.origin.x,
            editor.doc.get(hero_id).unwrap().xform.origin.x
        );
    }

    #[test]
    fn snap_reconstructs_drag_start_bounds_on_later_motions() {
        let mut editor = Editor::new(Document::empty("t"));
        editor.camera = Camera2 {
            origin: Vec2::new(0., 0.),
            zoom: 1.,
        };
        let id = editor.doc.mint().unwrap();
        let mut node = Node::new(
            id,
            "box",
            Kind::Rect,
            Xform::new(Vec2::new(10., 10.), Vec2::new(40., 40.)),
        );
        node.fill = Some([255, 255, 255, 255]);
        editor.doc.add_top(node);
        editor.selection = vec![id];
        editor.sync_layout(SIZE);
        let start = editor.to_screen(Vec2::new(20., 20.));
        at(&mut editor, [start.x, start.y]);
        editor.input(button(PointerButton::LEFT, true), SIZE);
        let first = editor.to_screen(Vec2::new(77., 20.));
        editor.input(motion([first.x, first.y]), SIZE);
        let target = editor.to_screen(Vec2::new(57., 20.));
        editor.input(motion([target.x, target.y]), SIZE);
        let origin = editor.doc.get(id).unwrap().xform.origin;
        assert!((origin.x - 48.).abs() < 0.01, "origin {origin:?}");
        assert!(editor.snap_guides.contains(&(true, 48.)));
        editor.input(button(PointerButton::LEFT, false), SIZE);
    }

    #[test]
    fn undo_restores_a_fresh_version_so_the_frame_stays_dirty() {
        let mut editor = Editor::new(demo_document());
        editor.fit_all(SIZE);
        let hero_id = hero(&editor).id;
        editor.selection = vec![hero_id];
        press(&mut editor, Key::RIGHT);
        editor.mark_presented(SIZE);
        assert!(!editor.visual_dirty(SIZE));
        ctrl_press(&mut editor, Key::Z);
        press(&mut editor, Key::RIGHT);
        assert!(editor.visual_dirty(SIZE));
    }

    #[test]
    fn pen_anchor_drag_refits_bounds_and_stays_hit_testable() {
        let mut editor = Editor::new(demo_document());
        editor.fit_all(SIZE);
        press(&mut editor, Key::P);
        let blob = editor
            .doc
            .nodes
            .iter()
            .find(|n| n.name == "Blob path")
            .unwrap()
            .clone();
        let Kind::Path { anchors, .. } = &blob.kind else {
            unreachable!()
        };
        let first_world = blob.xform.to_world(anchors[0].pos);
        let at_first = editor.to_screen(first_world);
        at(&mut editor, [at_first.x, at_first.y]);
        editor.input(button(PointerButton::LEFT, true), SIZE);
        let target_world = first_world + Vec2::new(-160., -90.);
        let moved = editor.to_screen(target_world);
        editor.input(motion([moved.x, moved.y]), SIZE);
        editor.input(button(PointerButton::LEFT, false), SIZE);
        let after = editor.doc.get(blob.id).unwrap().clone();
        let Kind::Path { anchors, .. } = &after.kind else {
            unreachable!()
        };
        let landed = after.xform.to_world(anchors[0].pos);
        assert!((landed.x - target_world.x).abs() < 0.01);
        assert!((landed.y - target_world.y).abs() < 0.01);
        assert_eq!(editor.hit_node(target_world), Some(blob.id));
    }

    #[test]
    fn cursor_navigation_never_resizes_the_text_box() {
        let mut editor = Editor::new(demo_document());
        let title_id = named_id(&editor, "Title");
        let size_before = editor.doc.get(title_id).unwrap().xform.size;
        editor.start_text_edit(title_id, 0);
        press(&mut editor, Key::RIGHT);
        assert_eq!(editor.text_edit.as_ref().unwrap().edit.caret, 1);
        assert_eq!(editor.doc.get(title_id).unwrap().xform.size, size_before);
        press(&mut editor, Key::LEFT);
        assert_eq!(editor.doc.get(title_id).unwrap().xform.size, size_before);
    }

    #[test]
    fn clicked_cursor_accounts_for_center_alignment() {
        let mut editor = Editor::new(demo_document());
        let title_id = named_id(&editor, "Title");
        let node = editor.doc.get(title_id).unwrap().clone();
        let Kind::Text { size, .. } = &node.kind else {
            unreachable!()
        };
        let line_w = editor.font.measure("Atelier demo", *size).unwrap().width;
        let offset = (node.xform.size.x - line_w) * 0.5;
        let click = Vec2::new(node.xform.origin.x + offset + 2., node.xform.origin.y + 8.);
        assert_eq!(editor.text_cursor_at(title_id, click), 0);
    }

    #[test]
    fn down_cursor_clamps_to_the_short_line_end() {
        assert_eq!(next_line_cursor("abcd\nx\nyz", 3, 3), 6);
        assert_eq!(next_line_cursor("abcd\nxy\nyz", 3, 3), 7);
    }

    #[test]
    fn committed_newlines_do_not_double_insert() {
        let mut editor = Editor::new(Document::empty("t"));
        press(&mut editor, Key::T);
        click(&mut editor, [200., 200.]);
        editor.input(InputEvent::Text('a'), SIZE);
        editor.input(InputEvent::Text('\n'), SIZE);
        editor.input(InputEvent::Text('\r'), SIZE);
        let id = editor.text_edit.as_ref().unwrap().id;
        let content = match &editor.doc.get(id).unwrap().kind {
            Kind::Text { content, .. } => content.clone(),
            _ => unreachable!(),
        };
        assert_eq!(content, "a");
        press(&mut editor, Key::ENTER);
        let content = match &editor.doc.get(id).unwrap().kind {
            Kind::Text { content, .. } => content.clone(),
            _ => unreachable!(),
        };
        assert_eq!(content, "a\n");
    }

    #[test]
    fn clipboard_preserves_document_order_not_selection_order() {
        let mut editor = Editor::new(demo_document());
        let hero_id = named_id(&editor, "Hero");
        let sun_id = named_id(&editor, "Sun");
        // Sun stacks above Hero but is selected first.
        editor.selection = vec![sun_id, hero_id];
        editor.copy_selection();
        editor.paste();
        let tail: Vec<&str> = editor
            .doc
            .nodes
            .iter()
            .rev()
            .take(2)
            .map(|node| node.name.as_str())
            .collect();
        assert_eq!(tail, ["Sun", "Hero"]);
    }

    #[test]
    fn toolbar_press_selects_the_tool() {
        let mut editor = Editor::new(Document::empty("t"));
        let layout_now = crate::layout::compute(SIZE);
        let rect = layout_now.tool_button_rect(Tool::Ellipse).unwrap();
        let center = [rect.origin.x + 20., rect.origin.y + 20.];
        click(&mut editor, center);
        assert_eq!(editor.tool, Tool::Ellipse);
        assert!(editor.doc.nodes.is_empty());
    }

    #[test]
    fn pan_keeps_the_grabbed_point_under_the_pointer() {
        let mut editor = Editor::new(demo_document());
        editor.fit_all(SIZE);
        at(&mut editor, [450., 325.]);
        let origin = editor.canvas_origin();
        let grabbed = editor.camera.to_world(Vec2::new(450., 325.), origin);
        editor.input(button(PointerButton::MIDDLE, true), SIZE);
        editor.input(motion([550., 375.]), SIZE);
        let under = editor.camera.to_world(Vec2::new(550., 375.), origin);
        assert!((under.x - grabbed.x).abs() < 0.01 && (under.y - grabbed.y).abs() < 0.01);
        editor.input(button(PointerButton::MIDDLE, false), SIZE);
    }

    #[test]
    fn square_create_keeps_the_start_corner_fixed() {
        let mut editor = Editor::new(Document::empty("t"));
        editor.sync_layout(SIZE);
        press(&mut editor, Key::R);
        editor.input(key(Key::LEFT_SHIFT, true), SIZE);
        let start = editor.to_screen(Vec2::new(100., 100.));
        at(&mut editor, [start.x, start.y]);
        editor.input(button(PointerButton::LEFT, true), SIZE);
        let cur = editor.to_screen(Vec2::new(50., 20.));
        editor.input(motion([cur.x, cur.y]), SIZE);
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
        assert_eq!(editor.hit_node(Vec2::new(200., 255.)), Some(id));
    }

    #[test]
    fn pen_anchor_drag_beyond_bounds_tracks_the_pointer_and_cancels_clean() {
        let mut editor = Editor::new(demo_document());
        editor.fit_all(SIZE);
        press(&mut editor, Key::P);
        let blob = editor
            .doc
            .nodes
            .iter()
            .find(|n| n.name == "Blob path")
            .unwrap()
            .clone();
        let Kind::Path { anchors, .. } = &blob.kind else {
            unreachable!()
        };
        let first_world = blob.xform.to_world(anchors[0].pos);
        let at_first = editor.to_screen(first_world);
        at(&mut editor, [at_first.x, at_first.y]);
        editor.input(button(PointerButton::LEFT, true), SIZE);
        assert!(matches!(editor.drag, Drag::PenAnchor { .. }));
        // Two motions past the original bounds: refit rebases anchors
        // after the first, the second must not drift.
        for step in [Vec2::new(-80., 0.), Vec2::new(-160., 0.)] {
            let target = editor.to_screen(first_world + step);
            editor.input(motion([target.x, target.y]), SIZE);
            let node = editor.doc.get(blob.id).unwrap();
            let Kind::Path { anchors, .. } = &node.kind else {
                unreachable!()
            };
            let landed = node.xform.to_world(anchors[0].pos);
            let expect = first_world + step;
            assert!(
                (landed.x - expect.x).abs() < 0.01 && (landed.y - expect.y).abs() < 0.01,
                "landed {landed:?} expect {expect:?}"
            );
        }
        press(&mut editor, Key::ESCAPE);
        let after = editor.doc.get(blob.id).unwrap();
        assert_eq!(after.kind, blob.kind);
        assert_eq!(after.xform, blob.xform);
    }

    #[test]
    fn enter_replaces_the_text_selection() {
        let mut editor = Editor::new(Document::empty("t"));
        press(&mut editor, Key::T);
        click(&mut editor, [200., 200.]);
        for ch in "hello".chars() {
            editor.input(InputEvent::Text(ch), SIZE);
        }
        editor.input(key(Key::LEFT_CONTROL, true), SIZE);
        press(&mut editor, Key::A);
        editor.input(key(Key::LEFT_CONTROL, false), SIZE);
        press(&mut editor, Key::ENTER);
        let id = editor.text_edit.as_ref().unwrap().id;
        let content = match &editor.doc.get(id).unwrap().kind {
            Kind::Text { content, .. } => content.clone(),
            _ => unreachable!(),
        };
        assert_eq!(content, "\n");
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
        // Unequal subtrees swap intact: Loose steps behind Board
        // without splitting Board's children from their parent.
        let mut editor = Editor::new(demo_document());
        let loose = named_id(&editor, "Loose");
        editor.selection = vec![loose];
        editor.step_selection(false);
        let board_at = editor.doc.index(named_id(&editor, "Board")).unwrap();
        assert_eq!(editor.doc.index(loose).unwrap() + 1, board_at);
        assert_eq!(editor.doc.nodes[board_at + 1].name, "Hexagon");
        assert_eq!(editor.doc.nodes[board_at + 3].name, "Photo");
        editor.step_selection(true);
        let board_at = editor.doc.index(named_id(&editor, "Board")).unwrap();
        assert_eq!(editor.doc.nodes[board_at + 4].name, "Loose");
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

    #[test]
    fn save_open_and_export_round_trip_through_disk() {
        let dir = std::env::temp_dir().join(format!("atelier-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("doc.atelier");
        let mut editor = Editor::new(demo_document());
        editor.doc_path = Some(path.clone());
        assert!(!editor.is_dirty());
        editor.selection = vec![editor.doc.nodes[1].id];
        editor.delete_selection();
        assert!(editor.is_dirty());
        let saved_nodes = editor.doc.nodes.clone();
        editor.save_document();
        assert!(!editor.is_dirty());
        assert!(editor.status.starts_with("Saved"));
        editor.export_svg();
        let svg = std::fs::read_to_string(dir.join("doc.svg")).unwrap();
        assert!(svg.contains("<svg "));
        let mut reopened = Editor::new(Document::empty("blank"));
        reopened.doc_path = Some(path);
        reopened.open_document();
        assert_eq!(reopened.doc.nodes, saved_nodes);
        assert!(!reopened.is_dirty());
        assert!(reopened.status.starts_with("Opened"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn slider_gesture_stays_on_its_starting_node_after_tab() {
        let mut editor = Editor::new(demo_document());
        editor.fit_all(SIZE2);
        let hero_id = named_id(&editor, "Hero");
        editor.selection = vec![hero_id];
        let layout_now = crate::layout::compute(SIZE2);
        let track = layout_now
            .inspector_slider_rect(crate::layout::SliderKind::Opacity)
            .unwrap();
        let start = [track.origin.x + track.size.width * 0.9, track.origin.y + 3.];
        editor.input(enter(start), SIZE2);
        editor.input(button(PointerButton::LEFT, true), SIZE2);
        // Tab moves the selection while the slider is held; motion
        // must keep editing Hero, not the newly selected node.
        press(&mut editor, Key::TAB);
        let other_id = editor.selection[0];
        assert_ne!(other_id, hero_id);
        let other_opacity = editor.doc.get(other_id).unwrap().opacity;
        let target = [track.origin.x + track.size.width * 0.1, track.origin.y + 3.];
        editor.input(motion(target), SIZE2);
        editor.input(button(PointerButton::LEFT, false), SIZE2);
        assert!(editor.doc.get(hero_id).unwrap().opacity < 60);
        assert_eq!(editor.doc.get(other_id).unwrap().opacity, other_opacity);
    }

    #[test]
    fn text_session_that_only_moves_the_box_records_history() {
        let mut editor = Editor::new(demo_document());
        editor.fit_all(SIZE);
        let title_id = named_id(&editor, "Title");
        let before = editor.doc.get(title_id).unwrap().xform;
        editor.start_text_edit(title_id, 0);
        editor.input(InputEvent::Text('x'), SIZE);
        press(&mut editor, Key::BACKSPACE);
        editor.commit_text_edit();
        let after = editor.doc.get(title_id).unwrap().xform;
        assert_ne!(after, before, "auto-size moved the box");
        assert!(editor.can_undo(), "geometry change needs history");
        editor.undo();
        assert_eq!(editor.doc.get(title_id).unwrap().xform, before);
    }

    #[test]
    fn reopening_assigns_a_fresh_presented_revision() {
        let dir = std::env::temp_dir().join(format!("atelier-reopen-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("doc.atelier");
        let mut editor = Editor::new(demo_document());
        editor.doc_path = Some(path.clone());
        editor.save_document();
        editor.mark_presented(SIZE);
        assert!(!editor.visual_dirty(SIZE));
        // External change to the same path, then reopen: the parsed
        // version repeats, so the editor must freshen it.
        let mut changed = demo_document();
        changed.nodes[1].fill = Some([1, 2, 3, 255]);
        std::fs::write(&path, crate::file::serialize(&changed)).unwrap();
        editor.open_document();
        assert!(editor.visual_dirty(SIZE));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn container_resize_scales_rotated_descendant_path_in_container_frame() {
        let mut doc = Document::empty("t");
        let frame_id = doc.mint().unwrap();
        doc.add_top(Node::new(
            frame_id,
            "frame",
            Kind::Frame,
            Xform::new(Vec2::new(0., 0.), Vec2::new(200., 200.)),
        ));
        let path_id = doc.mint().unwrap();
        let mut path = Node::new(
            path_id,
            "curve",
            Kind::Path {
                anchors: vec![
                    Anchor::plain(Vec2::new(10., 0.)),
                    Anchor::plain(Vec2::new(90., 10.)),
                ],
                closed: false,
            },
            Xform::new(Vec2::new(50., 95.), Vec2::new(100., 10.)),
        );
        path.xform.rotation = std::f32::consts::FRAC_PI_2;
        doc.add_child(frame_id, path).unwrap();
        let mut editor = Editor::new(doc);
        editor.selection = vec![frame_id];
        // Double the frame width through the inspector W field.
        editor.start_field(FieldId::W);
        editor.edit_buffer = "400".to_string();
        assert!(editor.commit_field());
        let node = editor.doc.get(path_id).unwrap();
        // The child's local x axis runs along container y, whose
        // ratio is 1: anchor x stays, size x stays, size y doubles.
        assert!(
            (node.xform.size.x - 100.).abs() < 0.01,
            "{:?}",
            node.xform.size
        );
        assert!(
            (node.xform.size.y - 20.).abs() < 0.01,
            "{:?}",
            node.xform.size
        );
        let Kind::Path { anchors, .. } = &node.kind else {
            unreachable!()
        };
        assert!(
            (anchors[0].pos.x - 10.).abs() < 0.01,
            "{:?}",
            anchors[0].pos
        );
        assert!(
            (anchors[1].pos.x - 90.).abs() < 0.01,
            "{:?}",
            anchors[1].pos
        );
    }

    #[test]
    fn hidden_container_descendants_stay_out_of_keyboard_selection() {
        let mut doc = Document::empty("t");
        let frame_id = doc.mint().unwrap();
        let mut frame = Node::new(
            frame_id,
            "frame",
            Kind::Frame,
            Xform::new(Vec2::new(0., 0.), Vec2::new(200., 200.)),
        );
        frame.visible = false;
        doc.add_top(frame);
        let child_id = doc.mint().unwrap();
        doc.add_child(
            frame_id,
            Node::new(
                child_id,
                "child",
                Kind::Rect,
                Xform::new(Vec2::new(10., 10.), Vec2::new(50., 50.)),
            ),
        )
        .unwrap();
        let loose_id = doc.mint().unwrap();
        doc.add_top(Node::new(
            loose_id,
            "loose",
            Kind::Rect,
            Xform::new(Vec2::new(300., 10.), Vec2::new(50., 50.)),
        ));
        let mut editor = Editor::new(doc);
        editor.select_all();
        assert_eq!(editor.selection, [loose_id]);
        editor.selection.clear();
        editor.cycle_selection(false);
        assert_eq!(editor.selection, [loose_id]);
        editor.cycle_selection(false);
        assert_eq!(editor.selection, [loose_id]);
    }

    #[test]
    fn ungroup_nested_selection_keeps_live_unique_children() {
        let mut doc = Document::empty("t");
        let outer = doc.mint().unwrap();
        doc.add_top(Node::new(
            outer,
            "outer",
            Kind::Group,
            Xform::new(Vec2::new(0., 0.), Vec2::new(200., 200.)),
        ));
        let inner = doc.mint().unwrap();
        doc.add_child(
            outer,
            Node::new(
                inner,
                "inner",
                Kind::Group,
                Xform::new(Vec2::new(0., 0.), Vec2::new(100., 100.)),
            ),
        )
        .unwrap();
        let mut leaves = Vec::new();
        for at in 0..2 {
            let leaf = doc.mint().unwrap();
            doc.add_child(
                inner,
                Node::new(
                    leaf,
                    "leaf",
                    Kind::Rect,
                    Xform::new(Vec2::new(at as f32 * 60., 0.), Vec2::new(50., 50.)),
                ),
            )
            .unwrap();
            leaves.push(leaf);
        }
        let mut editor = Editor::new(doc);
        editor.selection = vec![outer, inner];
        editor.ungroup_selection();
        assert_eq!(editor.selection, leaves);
        assert!(editor.doc.get(outer).is_none() && editor.doc.get(inner).is_none());
    }

    #[test]
    fn duplicate_and_paste_preflight_id_capacity() {
        let mut editor = Editor::new(demo_document());
        let hero = named_id(&editor, "Hero");
        let badge = named_id(&editor, "Sun");
        editor.selection = vec![hero, badge];
        let nodes_before = editor.doc.nodes.len();
        let version_before = editor.doc.version;
        editor.doc.next_id = u32::MAX - 1;
        editor.duplicate_selection();
        assert_eq!(editor.doc.nodes.len(), nodes_before);
        assert_eq!(editor.doc.version, version_before);
        editor.copy_selection();
        editor.paste();
        assert_eq!(editor.doc.nodes.len(), nodes_before);
        assert_eq!(editor.doc.version, version_before);
    }

    #[test]
    fn resize_at_size_limit_keeps_the_opposite_edge() {
        let start = Xform::new(Vec2::new(0., 0.), Vec2::new(10_000_000., 100.));
        let next = Editor::resized(
            start,
            Handle8::E,
            Vec2::new(10_000_100., 50.),
            Vec2::new(10_000_000., 50.),
        );
        assert_eq!(next.size.x, 10_000_000.);
        assert_eq!(next.origin.x, 0.);
    }

    #[test]
    fn container_resize_does_not_collapse_a_45_degree_child() {
        let mut doc = Document::empty("t");
        let frame_id = doc.mint().unwrap();
        doc.add_top(Node::new(
            frame_id,
            "frame",
            Kind::Frame,
            Xform::new(Vec2::new(0., 0.), Vec2::new(200., 200.)),
        ));
        let child_id = doc.mint().unwrap();
        let mut child = Node::new(
            child_id,
            "child",
            Kind::Rect,
            Xform::new(Vec2::new(50., 0.), Vec2::new(100., 200.)),
        );
        child.xform.rotation = std::f32::consts::FRAC_PI_4;
        doc.add_child(frame_id, child).unwrap();
        let mut editor = Editor::new(doc);
        editor.selection = vec![frame_id];
        editor.start_field(FieldId::W);
        editor.edit_buffer = "600".to_string();
        assert!(editor.commit_field());
        let node = editor.doc.get(child_id).unwrap();
        // Basis lengths: |x axis| = 100*sqrt((3cos45)^2+(sin45)^2),
        // |y axis| = 200*sqrt((3sin45)^2+(cos45)^2); neither collapses.
        assert!(
            (node.xform.size.x - 223.6).abs() < 0.5,
            "{:?}",
            node.xform.size
        );
        assert!(
            (node.xform.size.y - 447.2).abs() < 0.5,
            "{:?}",
            node.xform.size
        );
    }

    #[test]
    fn layer_scroll_clamps_when_the_viewport_grows() {
        let mut editor = Editor::new(demo_document());
        editor.layer_scroll = 5;
        let layout_now = layout::compute([1600., 1400.]);
        editor.ensure_layer_visible(layout_now);
        assert_eq!(editor.layer_scroll, 0);
    }

    #[test]
    fn empty_click_in_an_ellipse_corner_clears_instead_of_selecting() {
        let mut doc = Document::empty("t");
        let id = doc.mint().unwrap();
        doc.add_top(Node::new(
            id,
            "ellipse",
            Kind::Ellipse,
            Xform::new(Vec2::new(100., 100.), Vec2::new(100., 100.)),
        ));
        let mut editor = Editor::new(doc);
        editor.fit_all(SIZE);
        editor.selection = vec![id];
        let corner = screen(&editor, Vec2::new(102., 102.));
        click(&mut editor, corner);
        assert!(editor.selection.is_empty(), "{:?}", editor.selection);
        // A real marquee drag over the same corner still selects.
        at(&mut editor, corner);
        editor.input(button(PointerButton::LEFT, true), SIZE);
        let far = screen(&editor, Vec2::new(160., 160.));
        editor.input(motion(far), SIZE);
        editor.input(button(PointerButton::LEFT, false), SIZE);
        assert_eq!(editor.selection, [id]);
    }

    #[test]
    fn container_resize_maps_anchors_into_the_new_rotation_frame() {
        let mut doc = Document::empty("t");
        let frame_id = doc.mint().unwrap();
        doc.add_top(Node::new(
            frame_id,
            "frame",
            Kind::Frame,
            Xform::new(Vec2::new(0., 0.), Vec2::new(200., 200.)),
        ));
        let path_id = doc.mint().unwrap();
        let mut path = Node::new(
            path_id,
            "curve",
            Kind::Path {
                anchors: vec![
                    Anchor::plain(Vec2::new(0., 50.)),
                    Anchor::plain(Vec2::new(100., 50.)),
                ],
                closed: false,
            },
            Xform::new(Vec2::new(50., 50.), Vec2::new(100., 100.)),
        );
        path.xform.rotation = std::f32::consts::FRAC_PI_4;
        doc.add_child(frame_id, path).unwrap();
        let mut editor = Editor::new(doc);
        editor.selection = vec![frame_id];
        editor.start_field(FieldId::W);
        editor.edit_buffer = "600".to_string();
        assert!(editor.commit_field());
        let node = editor.doc.get(path_id).unwrap();
        let Kind::Path { anchors, .. } = &node.kind else {
            unreachable!()
        };
        // Anchor (100,50) sat at center-relative (50,0); rotated
        // 45deg and scaled 3x in container x it must land at
        // (106.07, 35.36) from the child center in world space.
        let offset = (anchors[1].pos - node.xform.size * 0.5).rotate(node.xform.rotation);
        assert!(
            (offset.x - 106.07).abs() < 0.5 && (offset.y - 35.36).abs() < 0.5,
            "{offset:?}"
        );
    }

    #[test]
    fn undo_during_a_drag_reverts_the_gesture_not_the_previous_edit() {
        let mut editor = Editor::new(demo_document());
        editor.fit_all(SIZE);
        editor.snap_enabled = false;
        let hero_id = hero(&editor).id;
        editor.selection = vec![hero_id];
        editor.duplicate_selection();
        let nodes_after_duplicate = editor.doc.nodes.len();
        let clone_id = editor.selection[0];
        let origin = editor.doc.get(clone_id).unwrap().xform.origin;
        let start = screen(&editor, origin + Vec2::new(20., 20.));
        at(&mut editor, start);
        editor.input(button(PointerButton::LEFT, true), SIZE);
        let moved = screen(&editor, origin + Vec2::new(120., 90.));
        editor.input(motion(moved), SIZE);
        assert_ne!(editor.doc.get(clone_id).unwrap().xform.origin, origin);
        // Ctrl+Z before releasing the mouse.
        editor.undo();
        assert_eq!(editor.doc.nodes.len(), nodes_after_duplicate);
        assert_eq!(editor.doc.get(clone_id).unwrap().xform.origin, origin);
        editor.redo();
        assert_ne!(editor.doc.get(clone_id).unwrap().xform.origin, origin);
    }

    #[cfg(unix)]
    #[test]
    fn save_never_follows_a_precreated_temp_symlink() {
        let dir = std::env::temp_dir().join(format!("atelier-symlink-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let victim = dir.join("victim.txt");
        std::fs::write(&victim, "keep").unwrap();
        let target = dir.join("doc.atelier");
        let tmp = dir.join(format!(".doc.atelier.tmp{}", std::process::id()));
        std::os::unix::fs::symlink(&victim, &tmp).unwrap();
        write_atomic(&target, "saved").unwrap();
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "saved");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tab_scalar_does_not_replace_the_next_field() {
        let mut editor = Editor::new(demo_document());
        editor.fit_all(SIZE);
        let hero_id = hero(&editor).id;
        editor.selection = vec![hero_id];
        editor.start_field(FieldId::X);
        editor.input(key(Key::TAB, true), SIZE);
        editor.input(InputEvent::Text('\t'), SIZE);
        assert_eq!(editor.focus, Focus::Field(FieldId::Y));
        assert_ne!(editor.edit_buffer, "\t");
        assert!(!editor.edit_buffer.is_empty());
    }
}
