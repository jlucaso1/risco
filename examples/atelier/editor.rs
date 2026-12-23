use crate::layout::{self, InspectorButton, SliderKind, TopButton};
use crate::model::*;
use risco::{BitmapFont, Color, InputEvent, Key, PointerAxis, PointerButton};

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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Focus {
    #[default]
    Canvas,
    Field(FieldId),
}

/// One chrome control a tooltip can name. The rect comes from
/// the same layout hit-test the press handlers use, so a tooltip
/// can never describe a control the pointer is not over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TooltipTarget {
    Tool(Tool),
    Top(TopButton),
    LayerEye(usize),
    LayerRow(usize),
    Field(FieldId),
    Slider(SliderKind),
    Swatch { fill: bool, index: usize },
    Preview { fill: bool },
    Inspector(InspectorButton),
}

/// Hover tooltip lifecycle. `Pending` carries the instant the
/// pointer entered the control; the main loop waits until
/// `deadline` instead of polling, so an idle window with no
/// pending tooltip never wakes. `warm_until` is the short grace
/// after a shown tooltip hides during which the next control
/// only waits the short delay, like adjacent Figma tooltips.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TooltipState {
    Hidden {
        warm_until: Option<std::time::Instant>,
    },
    Pending {
        target: TooltipTarget,
        since: std::time::Instant,
        warm: bool,
    },
    Shown(TooltipTarget),
}

const TOOLTIP_DELAY: std::time::Duration = std::time::Duration::from_millis(500);
const TOOLTIP_WARM_DELAY: std::time::Duration = std::time::Duration::from_millis(80);
const TOOLTIP_WARM_GRACE: std::time::Duration = std::time::Duration::from_millis(300);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tool {
    #[default]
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
    /// Anchor side per axis: west/north +1, east/south -1,
    /// centered handles 0.
    fn sign(self) -> Vec2 {
        match self {
            Self::Nw => Vec2::new(1., 1.),
            Self::N => Vec2::new(0., 1.),
            Self::Ne => Vec2::new(-1., 1.),
            Self::E => Vec2::new(-1., 0.),
            Self::Se => Vec2::new(-1., -1.),
            Self::S => Vec2::new(0., -1.),
            Self::Sw => Vec2::new(1., -1.),
            Self::W => Vec2::new(1., 0.),
        }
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
        let anchor = self.anchor.map_or(caret, |anchor| anchor.min(len));
        (anchor.min(caret), anchor.max(caret))
    }

    pub fn select_all(&mut self, len: usize) {
        self.select_range(0, len);
    }

    pub fn collapse(&mut self, at: usize) {
        self.caret = at;
        self.anchor = None;
    }

    pub fn extend_to(&mut self, at: usize) {
        self.anchor.get_or_insert(self.caret);
        self.caret = at;
    }

    pub fn move_to(&mut self, at: usize, extend: bool) {
        if extend {
            self.extend_to(at);
        } else {
            self.collapse(at);
        }
    }

    pub fn select_range(&mut self, lo: usize, hi: usize) {
        self.anchor = Some(lo);
        self.caret = hi;
    }
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

fn text_content(node: &Node) -> Option<&str> {
    match &node.kind {
        Kind::Text { content, .. } => Some(content),
        _ => None,
    }
}

/// Scan one run of word (or separator) characters from `at` in
/// one direction, stopping at the first character of the other
/// class. Word boundaries and double-click ranges are two runs.
fn scan_run(text: &str, at: usize, forward: bool, word: bool) -> usize {
    let mut pos = at.min(text.len());
    loop {
        let (ch, next) = if forward {
            if pos >= text.len() {
                break;
            }
            let next = Editor::next_char_boundary(text, pos);
            (text[pos..next].chars().next().unwrap_or(' '), next)
        } else {
            if pos == 0 {
                break;
            }
            let prev = Editor::prev_char_boundary(text, pos);
            (text[prev..pos].chars().next().unwrap_or(' '), prev)
        };
        if is_word_char(ch) != word {
            break;
        }
        pos = next;
    }
    pos
}

/// Start of the word at or before `at`, skipping the separator
/// run first, as Ctrl+Left lands.
fn prev_word_boundary(text: &str, at: usize) -> usize {
    scan_run(text, scan_run(text, at, false, false), false, true)
}

/// Start of the next word after `at`, as Ctrl+Right lands: the
/// rest of the current word and its separators are skipped.
fn next_word_boundary(text: &str, at: usize) -> usize {
    scan_run(text, scan_run(text, at, true, true), true, false)
}

fn word_range_at(text: &str, at: usize) -> (usize, usize) {
    let at = at.min(text.len());
    if at >= text.len() {
        return (prev_word_boundary(text, at), at);
    }
    // On a separator, select the separator run itself so a
    // double-click there still gives a visible selection.
    let word = is_word_char(text[at..].chars().next().unwrap_or(' '));
    (
        scan_run(text, at, false, word),
        scan_run(text, at, true, word),
    )
}

/// Byte range one Backspace or Delete removes at `caret`: a word
/// with Ctrl, one character otherwise, empty at the text edge.
/// Shared by inspector fields and canvas text editing.
fn delete_range(content: &str, caret: usize, ctrl: bool, forward: bool) -> (usize, usize) {
    let caret = caret.min(content.len());
    match (ctrl, forward) {
        (true, true) => (caret, next_word_boundary(content, caret)),
        (true, false) => (prev_word_boundary(content, caret), caret),
        (false, true) => (caret, Editor::next_char_boundary(content, caret)),
        (false, false) => (Editor::prev_char_boundary(content, caret), caret),
    }
}

fn horizontal_target(content: &str, caret: usize, ctrl: bool, key: Key) -> usize {
    let (lo, hi) = delete_range(content, caret, ctrl, key == Key::RIGHT);
    if key == Key::RIGHT { hi } else { lo }
}

#[derive(Clone, Debug)]
pub struct TextEdit {
    pub id: NodeId,
    pub edit: EditState,
    before: Document,
}

#[derive(Clone, Debug, Default, PartialEq)]
enum DragSummary {
    #[default]
    None,
    Pan,
    Move(Vec2),
    Resize(Vec2),
    Rotate(Vec2),
    Create {
        tool: Tool,
        start: Vec2,
        cur: Vec2,
    },
    Marquee {
        start: Vec2,
        cur: Vec2,
    },
    PenNew(Vec2),
    PenEdit(Vec2),
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Presented {
    doc_version: u64,
    origin_bits: [u32; 2],
    zoom_bits: u32,
    size_bits: [u32; 2],
    selection: Vec<NodeId>,
    tool: Tool,
    drag: DragSummary,
    pen: (usize, [u32; 2]),
    text: Option<(NodeId, EditState)>,
    guides: usize,
    focus: Focus,
    edit_buffer: String,
    field_error: bool,
    field_edit: EditState,
    layer_scroll: usize,
    slider: bool,
    status: String,
    dirty: bool,
    snap: bool,
    hover_row: Option<usize>,
    tooltip: Option<TooltipTarget>,
}

/// Modifier keys currently held, reset as one on keyboard leave.
#[derive(Clone, Copy, Debug, Default)]
struct Keys {
    shift_l: bool,
    shift_r: bool,
    alt_l: bool,
    alt_r: bool,
    ctrl_l: bool,
    ctrl_r: bool,
    space: bool,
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
    keys: Keys,
    /// An Enter key already inserted its newline; swallow the
    /// one committed scalar that may follow it.
    enter_scalar_pending: bool,
    next_color: usize,
    presented: Option<Presented>,
    presented_scratch: Presented,
    scratch: Vec<usize>,
    snap_scratch: SnapScratch,
    undo: Vec<Document>,
    redo: Vec<Document>,
    drag_snapshot: Option<Document>,
    clipboard: Vec<Vec<Node>>,
    paste_count: u32,
    last_press: Option<(Vec2, std::time::Instant)>,
    tooltip: TooltipState,
    version_counter: u64,
}

/// Place every moved node at its drag-start origin plus `delta`,
/// touching the document only when a position actually changes.
fn apply_move_starts(doc: &mut Document, starts: &[(usize, Vec2)], delta: Vec2) {
    let mut changed = false;
    for &(index, origin) in starts {
        if let Some(node) = doc.nodes.get_mut(index) {
            let next = clamp_origin(origin + delta);
            if node.xform.origin != next {
                node.xform.origin = next;
                changed = true;
            }
        }
    }
    if changed {
        for &(index, _) in starts {
            doc.refit_group_ancestors(index);
        }
        doc.touch();
    }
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

fn anchors_bounds(anchors: &[Anchor]) -> Option<(Vec2, Vec2)> {
    let first = anchors.first()?;
    let (mut lo, mut hi) = (first.pos, first.pos);
    for point in anchors.iter().flat_map(|anchor| {
        [
            anchor.pos,
            anchor.in_handle.unwrap_or(anchor.pos),
            anchor.out_handle.unwrap_or(anchor.pos),
        ]
    }) {
        lo = Vec2::new(lo.x.min(point.x), lo.y.min(point.y));
        hi = Vec2::new(hi.x.max(point.x), hi.y.max(point.y));
    }
    Some((lo, hi))
}

fn map_anchors(anchors: &mut [Anchor], map: impl Fn(Vec2) -> Vec2) {
    for anchor in anchors {
        anchor.pos = map(anchor.pos);
        anchor.in_handle = anchor.in_handle.map(&map);
        anchor.out_handle = anchor.out_handle.map(&map);
    }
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
    map_anchors(anchors, |point| {
        let offset = (point - old_size * 0.5).rotate(old_relative);
        let scaled = Vec2::new(offset.x * ratio.x, offset.y * ratio.y);
        new_size * 0.5 + scaled.rotate(-new_relative)
    });
}

/// Scale one descendant by a container resize, rebuilt from its
/// pre-resize transform `old` so repeated motions do not
/// compound. `saved_anchors` replaces live anchors first when
/// the caller rebuilds from a drag-start snapshot.
fn scale_descendant(
    node: &mut Node,
    old: Xform,
    container_old: Xform,
    container_new: Xform,
    ratio: Vec2,
    saved_anchors: Option<&[Anchor]>,
) {
    let offset = (old.center() - container_old.center()).rotate(-container_old.rotation);
    let scaled = Vec2::new(offset.x * ratio.x, offset.y * ratio.y);
    let center = container_new.center() + scaled.rotate(container_old.rotation);
    let relative = old.rotation - container_old.rotation;
    let (new_size, new_relative) = scaled_child(old.size, relative, ratio);
    node.xform.size = new_size;
    node.xform.rotation = container_old.rotation + new_relative;
    node.xform.origin = clamp_origin(center - node.xform.size * 0.5);
    if let Kind::Path { anchors, .. } = &mut node.kind {
        if let Some(kept) = saved_anchors {
            anchors.clone_from_slice(kept);
        }
        scale_descendant_anchors(anchors, old.size, new_size, relative, new_relative, ratio);
    }
}

/// Rotate one descendant around `center` by `delta`, rebuilt
/// from its pre-rotation transform `old`.
fn rotate_descendant(node: &mut Node, old: Xform, center: Vec2, delta: f32) {
    let turned = center + (old.center() - center).rotate(delta);
    node.xform.size = old.size;
    node.xform.origin = clamp_origin(turned - node.xform.size * 0.5);
    node.xform.rotation = old.rotation + delta;
}

fn restore_subtree(nodes: &mut [Node], subtree: &[SubtreeStart]) {
    for saved in subtree {
        if let Some(node) = nodes.get_mut(saved.index) {
            node.xform = saved.xform;
            if let (Kind::Path { anchors, .. }, Some(kept)) = (&mut node.kind, &saved.anchors) {
                anchors.clone_from(kept);
            }
        }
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
            keys: Keys::default(),
            enter_scalar_pending: false,
            next_color: 0,
            presented: None,
            presented_scratch: Presented::default(),
            scratch: Vec::new(),
            snap_scratch: SnapScratch::default(),
            undo: Vec::new(),
            redo: Vec::new(),
            drag_snapshot: None,
            clipboard: Vec::new(),
            paste_count: 0,
            last_press: None,
            tooltip: TooltipState::Hidden { warm_until: None },
            version_counter,
        }
    }

    pub fn shift_held(&self) -> bool {
        self.keys.shift_l || self.keys.shift_r
    }

    pub fn ctrl_held(&self) -> bool {
        self.keys.ctrl_l || self.keys.ctrl_r
    }

    /// Ctrl for shortcuts: Windows reports AltGr as Left Ctrl +
    /// Right Alt, and that combination types text instead of
    /// invoking shortcuts.
    fn shortcut_ctrl(&self) -> bool {
        self.ctrl_held() && !(self.keys.ctrl_l && self.keys.alt_r && !self.keys.ctrl_r)
    }

    pub fn alt_held(&self) -> bool {
        self.keys.alt_l || self.keys.alt_r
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
        let Some(pen) = &self.pen else {
            return (0, [0, 0]);
        };
        let bits = pen.anchors.last().map_or([0, 0], |anchor| {
            [
                anchor.pos.x.to_bits(),
                anchor
                    .out_handle
                    .map_or(anchor.pos.y, |handle| handle.x)
                    .to_bits(),
            ]
        });
        (pen.anchors.len(), bits)
    }

    /// Fill `out` with the current visual key, reusing its
    /// selection and string storage. Single source for both
    /// `visual_dirty` (into the retained scratch) and
    /// `mark_presented`, so the two can never drift apart.
    fn fill_presented(&self, out: &mut Presented, size: [f32; 2]) {
        out.doc_version = self.doc.version;
        out.origin_bits = [
            self.camera.origin.x.to_bits(),
            self.camera.origin.y.to_bits(),
        ];
        out.zoom_bits = self.camera.zoom.to_bits();
        out.size_bits = [size[0].to_bits(), size[1].to_bits()];
        out.selection.clear();
        out.selection.extend_from_slice(&self.selection);
        out.tool = self.tool;
        out.drag = self.drag_summary();
        out.pen = self.pen_summary();
        out.text = self.text_edit.as_ref().map(|edit| (edit.id, edit.edit));
        out.guides = self.snap_guides.len();
        out.focus = self.focus;
        out.edit_buffer.clone_from(&self.edit_buffer);
        out.field_error = self.field_error;
        out.field_edit = self.field_edit;
        out.layer_scroll = self.layer_scroll;
        out.slider = self.slider.is_some();
        out.status.clone_from(&self.status);
        out.dirty = self.is_dirty();
        out.snap = self.snap_enabled;
        out.hover_row = self.hover_row(size);
        out.tooltip = match self.tooltip {
            TooltipState::Shown(target) => Some(target),
            _ => None,
        };
    }

    pub fn visual_dirty(&mut self, size: [f32; 2]) -> bool {
        if self.presented.is_none() {
            return true;
        }
        // Retained scratch: comparing a fresh key each frame
        // must not allocate once its storage has warmed up.
        let mut scratch = std::mem::take(&mut self.presented_scratch);
        self.fill_presented(&mut scratch, size);
        let dirty = self.presented.as_ref() != Some(&scratch);
        self.presented_scratch = scratch;
        dirty
    }

    /// Cursor shape for the current pointer position: text over
    /// editable fields and active canvas text, a pointing hand
    /// over chrome controls, move over the canvas in move and
    /// hand tools, and the platform default elsewhere.
    pub fn hover_cursor(&self, size: [f32; 2]) -> risco::CursorShape {
        use risco::CursorShape;
        if let Some(edit) = &self.text_edit
            && self
                .doc
                .get(edit.id)
                .is_some_and(|node| node.contains(self.pointer_world(), 0.))
        {
            return CursorShape::Text;
        }
        let layout_now = layout::compute(size);
        for field in FieldId::ORDER {
            let rect = self.field_rect(field, layout_now);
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

    fn hover_row(&self, size: [f32; 2]) -> Option<usize> {
        let rows = layout::compute(size).layers_rows_rect()?;
        layout::rect_contains(rows, self.pointer)
            .then_some(((self.pointer.y - rows.origin.y) / layout::ROW_H) as usize)
    }

    /// The chrome control under the pointer and its rect, in
    /// press-handler priority: topbar, toolbar, layers, then
    /// inspector controls before the fields they overlap.
    fn tooltip_target_at(
        &self,
        layout_now: layout::Layout,
    ) -> Option<(TooltipTarget, risco::Rect)> {
        let at = |rect: risco::Rect| {
            (rect.size.width > 0. && layout::rect_contains(rect, self.pointer)).then_some(rect)
        };
        for button in TopButton::ORDER {
            if let Some(rect) = at(layout_now.top_button_rect(button)) {
                return Some((TooltipTarget::Top(button), rect));
            }
        }
        if let Some(tool) = layout_now.tool_at(self.pointer) {
            let rect = layout_now.tool_button_rect(tool)?;
            return Some((TooltipTarget::Tool(tool), rect));
        }
        if layout_now.in_layers(self.pointer) {
            let visible = layout_now.layer_visible_rows();
            for index in 0..visible {
                let row = self.layer_scroll + index;
                if row >= self.doc.nodes.len() {
                    break;
                }
                let doc_index = self.doc.nodes.len() - 1 - row;
                if let Some(rect) = layout_now.layer_eye_rect(index).and_then(at) {
                    return Some((TooltipTarget::LayerEye(doc_index), rect));
                }
                if let Some(rect) = layout_now.layer_row_rect(index).and_then(at) {
                    return Some((TooltipTarget::LayerRow(doc_index), rect));
                }
            }
            return None;
        }
        if layout_now.in_inspector(self.pointer) {
            for button in INSPECTOR_BUTTONS {
                if let Some(rect) = layout_now.inspector_button_rect(button).and_then(at) {
                    return Some((TooltipTarget::Inspector(button), rect));
                }
            }
            for kind in [SliderKind::Opacity, SliderKind::Radius] {
                if let Some(rect) = layout_now.inspector_slider_rect(kind).and_then(at) {
                    // The knob sticks out of the track; grow the
                    // hover rect to the drawn knob height.
                    let rect = risco::Rect::new(
                        rect.origin.x,
                        rect.origin.y - 4.,
                        rect.size.width,
                        rect.size.height + 8.,
                    );
                    return Some((TooltipTarget::Slider(kind), rect));
                }
            }
            for fill in [true, false] {
                if let Some(rect) = layout_now.preview_rect(fill).and_then(at) {
                    return Some((TooltipTarget::Preview { fill }, rect));
                }
                for index in 0..SWATCHES.len() {
                    if let Some(rect) = layout_now.swatch_rect(fill, index).and_then(at) {
                        return Some((TooltipTarget::Swatch { fill, index }, rect));
                    }
                }
            }
        }
        for field in FieldId::ORDER {
            if let Some(rect) = self.field_rect(field, layout_now).and_then(at) {
                return Some((TooltipTarget::Field(field), rect));
            }
        }
        None
    }

    /// Tooltip copy: name plus the real shortcut where one
    /// exists. Dynamic text only where the control itself is
    /// dynamic (layer name/visibility, swatch color).
    pub fn tooltip_text(&self, target: TooltipTarget) -> std::borrow::Cow<'static, str> {
        use std::borrow::Cow;
        let fixed: &'static str = match target {
            TooltipTarget::Tool(tool) => match tool {
                Tool::Move => "Move (V)",
                Tool::Frame => "Frame (F)",
                Tool::Rect => "Rectangle (R)",
                Tool::Ellipse => "Ellipse (O)",
                Tool::Line => "Line (L)",
                Tool::Polygon => "Polygon",
                Tool::Star => "Star",
                Tool::Pen => "Pen (P)",
                Tool::Image => "Image",
                Tool::Text => "Text (T)",
                Tool::Hand => "Hand (H)",
                Tool::Zoom => "Zoom (Z)",
            },
            TooltipTarget::Top(button) => match button {
                TopButton::Undo => "Undo (Ctrl+Z)",
                TopButton::Redo => "Redo (Ctrl+Shift+Z)",
                TopButton::Snap => "Snap to guides and grid",
                TopButton::Save => "Save (Ctrl+S)",
                TopButton::Open => "Open (Ctrl+O)",
                TopButton::Export => "Export SVG (Ctrl+E)",
                TopButton::ZoomOut => "Zoom out (Ctrl+-)",
                TopButton::ZoomPct => "Zoom to 100% (Ctrl+0)",
                TopButton::ZoomIn => "Zoom in (Ctrl++)",
                TopButton::Fit => "Fit to screen (Ctrl+Shift+1)",
            },
            TooltipTarget::Field(field) => match field {
                FieldId::DocName => "Document name",
                FieldId::NodeName => "Layer name",
                FieldId::X => "X position",
                FieldId::Y => "Y position",
                FieldId::W => "Width",
                FieldId::H => "Height",
                FieldId::Rotation => "Rotation (degrees)",
                FieldId::Opacity => "Opacity (%)",
                FieldId::Radius => "Corner radius",
                FieldId::StrokeWidth => "Stroke width",
                FieldId::FontSize => "Font size",
                FieldId::TextContent => "Text content",
            },
            TooltipTarget::Slider(SliderKind::Opacity) => "Opacity",
            TooltipTarget::Slider(SliderKind::Radius) => "Corner radius",
            TooltipTarget::Preview { fill: true } => "Current fill color",
            TooltipTarget::Preview { fill: false } => "Current stroke color",
            TooltipTarget::Inspector(button) => match button {
                InspectorButton::BringForward => "Bring forward (Ctrl+])",
                InspectorButton::SendBackward => "Send backward (Ctrl+[)",
                InspectorButton::Duplicate => "Duplicate (Ctrl+D)",
                InspectorButton::Group => "Group selection (Ctrl+G)",
                InspectorButton::Ungroup => "Ungroup (Ctrl+Shift+G)",
                InspectorButton::Delete => "Delete (Del)",
                InspectorButton::Align(AlignMode::Left) => "Align left (Alt+A)",
                InspectorButton::Align(AlignMode::CenterX) => {
                    "Align horizontal centers (Alt+Shift+A)"
                }
                InspectorButton::Align(AlignMode::Right) => "Align right (Alt+D)",
                InspectorButton::Align(AlignMode::Top) => "Align top (Alt+T)",
                InspectorButton::Align(AlignMode::CenterY) => {
                    "Align vertical centers (Alt+Shift+T)"
                }
                InspectorButton::Align(AlignMode::Bottom) => "Align bottom (Alt+Shift+D)",
                InspectorButton::DistributeH => "Distribute horizontally (Alt+W)",
                InspectorButton::DistributeV => "Distribute vertically (Alt+Shift+W)",
                InspectorButton::TextLeft => "Align text left",
                InspectorButton::TextCenter => "Align text center",
                InspectorButton::TextRight => "Align text right",
                InspectorButton::FillNone => "Remove fill",
                InspectorButton::StrokeNone => "Remove stroke",
            },
            TooltipTarget::LayerEye(index) => {
                return Cow::Borrowed(
                    if self.doc.nodes.get(index).is_some_and(|node| node.visible) {
                        "Hide layer"
                    } else {
                        "Show layer"
                    },
                );
            }
            TooltipTarget::LayerRow(index) => {
                return match self.doc.nodes.get(index) {
                    Some(node) => Cow::Owned(format!("{} ({})", node.name, node.kind.label())),
                    None => Cow::Borrowed("Layer"),
                };
            }
            TooltipTarget::Swatch { fill, index } => {
                let color = SWATCHES[index.min(SWATCHES.len() - 1)];
                return Cow::Owned(format!(
                    "{} color #{:02X}{:02X}{:02X}",
                    if fill { "Fill" } else { "Stroke" },
                    color[0],
                    color[1],
                    color[2]
                ));
            }
        };
        Cow::Borrowed(fixed)
    }

    fn hide_tooltip(&mut self, now: std::time::Instant) {
        let warm_until = match self.tooltip {
            TooltipState::Shown(_) => Some(now + TOOLTIP_WARM_GRACE),
            TooltipState::Hidden { warm_until } => warm_until,
            TooltipState::Pending { .. } => None,
        };
        self.tooltip = TooltipState::Hidden { warm_until };
    }

    /// Re-evaluate hover after the pointer moved. Staying inside
    /// the same control keeps the original entry instant, so
    /// small jitter does not restart the delay; entering a new
    /// control while one is shown (or just hid) waits only the
    /// warm delay. Any active gesture or field edit hides it.
    fn update_tooltip(&mut self, layout_now: layout::Layout, now: std::time::Instant) {
        let busy = self.drag.is_active()
            || self.slider.is_some()
            || self.field_drag
            || self.text_drag
            || self.pen.is_some()
            || self.text_edit.is_some()
            || matches!(self.focus, Focus::Field(_));
        let target = if busy {
            None
        } else {
            self.tooltip_target_at(layout_now).map(|(target, _)| target)
        };
        match (self.tooltip, target) {
            (TooltipState::Shown(current), Some(next)) if current == next => {}
            (
                TooltipState::Pending {
                    target: current, ..
                },
                Some(next),
            ) if current == next => {}
            (_, Some(next)) => {
                let warm = match self.tooltip {
                    TooltipState::Shown(_) => true,
                    TooltipState::Hidden { warm_until } => {
                        warm_until.is_some_and(|until| now < until)
                    }
                    TooltipState::Pending { warm, .. } => warm,
                };
                self.tooltip = TooltipState::Pending {
                    target: next,
                    since: now,
                    warm,
                };
            }
            (_, None) => self.hide_tooltip(now),
        }
    }

    /// When the pending tooltip becomes due, for the main
    /// loop's timed wait. `None` means the window can block
    /// indefinitely: no hover, no wakeups.
    pub fn tooltip_deadline(&self) -> Option<std::time::Instant> {
        match self.tooltip {
            TooltipState::Pending { since, warm, .. } => Some(
                since
                    + if warm {
                        TOOLTIP_WARM_DELAY
                    } else {
                        TOOLTIP_DELAY
                    },
            ),
            _ => None,
        }
    }

    /// Promote a due pending tooltip. Called by the main loop
    /// after every wake, including the timed one.
    pub fn tooltip_tick(&mut self, now: std::time::Instant) {
        if let TooltipState::Pending { target, .. } = self.tooltip
            && self.tooltip_deadline().is_some_and(|due| now >= due)
        {
            self.tooltip = TooltipState::Shown(target);
        }
    }

    /// The shown tooltip's text and anchor rect, recomputed
    /// against the current layout so a resize cannot leave it
    /// floating over a control that moved or hid.
    pub fn shown_tooltip(
        &self,
        size: [f32; 2],
    ) -> Option<(std::borrow::Cow<'static, str>, risco::Rect)> {
        let TooltipState::Shown(target) = self.tooltip else {
            return None;
        };
        let layout_now = layout::compute(size);
        let (current, rect) = self.tooltip_target_at(layout_now)?;
        (current == target).then(|| (self.tooltip_text(target), rect))
    }

    pub fn mark_presented(&mut self, size: [f32; 2]) {
        // Reuse the snapshot storage so presenting with a selection
        // does not allocate a fresh vector every frame.
        let mut presented = self.presented.take().unwrap_or_default();
        self.fill_presented(&mut presented, size);
        self.presented = Some(presented);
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
                let outgoing = self.doc.version;
                self.doc = doc;
                self.grid = crate::model::SpatialGrid::default();
                // A reopened file parses to the same version every
                // time; freshen it and drop the presented key, or
                // an externally changed file can look unchanged.
                self.fresh_version(outgoing);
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

    /// Assign a revision fresher than anything presented so far:
    /// restored or reparsed documents carry old versions that can
    /// collide with the presented key and leave the frame stale.
    fn fresh_version(&mut self, replaced: u64) {
        self.version_counter = self
            .version_counter
            .max(replaced)
            .max(self.doc.version)
            .wrapping_add(1)
            .max(1);
        self.doc.version = self.version_counter;
    }

    fn push_history(&mut self, snapshot: Document) {
        let cap = match self.doc.nodes.len() {
            2001.. => 8,
            201.. => 32,
            _ => 100,
        };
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
        self.drag_snapshot.get_or_insert_with(|| self.doc.clone());
    }

    fn commit_drag_snapshot(&mut self) {
        if let Some(snapshot) = self.drag_snapshot.take()
            && snapshot.version != self.doc.version
        {
            self.push_history(snapshot);
        }
    }

    pub fn undo(&mut self) {
        self.history_jump(true);
    }

    pub fn redo(&mut self) {
        self.history_jump(false);
    }

    fn history_jump(&mut self, undo: bool) {
        // An active drag's starting document lives only in the
        // drag snapshot. Commit the gesture first so the jump
        // reverts the gesture itself, not the preceding edit.
        self.end_drag_for_structural_edit();
        let Some(previous) = if undo { &mut self.undo } else { &mut self.redo }.pop() else {
            return;
        };
        let current = std::mem::replace(&mut self.doc, previous);
        let replaced_version = current.version;
        if undo { &mut self.redo } else { &mut self.undo }.push(current);
        self.after_history_jump(replaced_version);
    }

    fn after_history_jump(&mut self, replaced_version: u64) {
        // Ordinary edits advance doc.version past
        // version_counter; the fresh revision must clear both,
        // or undo plus a new edit in one redraw can land back on
        // the presented version and leave grid and frame stale.
        self.fresh_version(replaced_version);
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

    fn has_locked_ancestor(&self, index: usize) -> bool {
        let mut parent = self.doc.nodes[index].parent;
        while let Some(id) = parent {
            let Some(at) = self.doc.index(id) else {
                return false;
            };
            if self.doc.nodes[at].locked {
                return true;
            }
            parent = self.doc.nodes[at].parent;
        }
        false
    }

    fn outermost_group(&self, index: usize) -> Option<NodeId> {
        let mut group = None;
        let mut parent = self.doc.nodes[index].parent;
        while let Some(id) = parent {
            let Some(at) = self.doc.index(id) else { break };
            if matches!(self.doc.nodes[at].kind, Kind::Group) {
                group = Some(id);
            }
            parent = self.doc.nodes[at].parent;
        }
        group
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
        // Frontmost eligible hit: candidates inside a locked
        // subtree are skipped (the lock freezes the whole
        // subtree) and the search continues behind them, so an
        // editable shape under a locked group stays reachable.
        let mut hit = None;
        for &index in candidates.iter().rev() {
            let node = &self.doc.nodes[index];
            if node.contains(world, tol) && !self.has_locked_ancestor(index) {
                hit = Some(index);
                break;
            }
        }
        self.scratch = candidates;
        let index = hit?;
        // A click on a group member selects the outermost group so
        // the group stays reachable after deselection. Clicking
        // again while the group is selected enters to the member.
        match self.outermost_group(index) {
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
        // A locked node can still be selected through the Layers
        // panel; its handles must not start a transform the lock
        // forbids, same for a descendant of a locked container.
        let index = self.doc.index(node.id)?;
        if node.locked || self.has_locked_ancestor(index) {
            return None;
        }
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

    fn effective_locked(&self, id: NodeId) -> bool {
        self.doc
            .index(id)
            .is_some_and(|index| self.doc.nodes[index].locked || self.has_locked_ancestor(index))
    }

    fn next_palette(&mut self) -> Color {
        let color = PALETTE[self.next_color % PALETTE.len()];
        self.next_color = self.next_color.wrapping_add(1);
        color
    }

    fn set_rotation(&mut self, id: NodeId, rotation: f32) {
        if let Some(node) = self.doc.get_mut(id)
            && node.xform.rotation != rotation
        {
            node.xform.rotation = rotation;
            self.doc.touch();
        }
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
    fn walk_covered(&self, roots: &[NodeId], mut visit: impl FnMut(usize, &Node, bool)) {
        let selected = sorted_ids(roots);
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
                visit(index, node, false);
            } else if selected.binary_search(&node.id).is_ok() {
                visit(index, node, true);
                covered_depth = Some(depth);
            }
            stack.push(node.id);
        }
    }

    fn move_starts(&self, roots: &[NodeId]) -> Vec<(usize, Vec2)> {
        let mut starts = Vec::new();
        self.walk_covered(roots, |index, node, _| {
            starts.push((index, node.xform.origin))
        });
        starts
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
        match std::mem::replace(&mut self.drag, Drag::None) {
            Drag::Move { starts, .. } if revert => {
                // Restoring goes through absolute origins stored at drag
                // start. Sizes and rotations never changed under Move.
                let mut touched = false;
                for (index, origin) in starts {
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
                let anchors = start_anchors;
                restore_subtree(&mut self.doc.nodes, &subtree);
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
                restore_subtree(&mut self.doc.nodes, &subtree);
                self.set_rotation(id, start_rotation);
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
                if let Some(node) = self.doc.get_mut(id) {
                    node.xform = start;
                    if let Kind::Path { anchors, .. } = &mut node.kind {
                        *anchors = start_anchors;
                    }
                    self.doc.touch();
                }
            }
            _ => {}
        }
        self.snap_guides.clear();
        if revert {
            self.drag_snapshot = None;
        } else {
            self.commit_drag_snapshot();
        }
    }

    pub fn resized(start: Xform, handle: Handle8, pointer: Vec2, start_pointer: Vec2) -> Xform {
        let delta_local = (pointer - start_pointer).rotate(-start.rotation);
        let sign = handle.sign();
        // Clamp before anchoring: at the size limit the unclamped
        // width would move the opposite edge.
        let size = clamp_size(Vec2::new(
            start.size.x - sign.x * delta_local.x,
            start.size.y - sign.y * delta_local.y,
        ));
        let anchor = |size: Vec2| Vec2::new(sign.x * size.x, sign.y * size.y) * 0.5;
        let anchor_world = start.center() + anchor(start.size).rotate(start.rotation);
        let anchor_new = anchor(size);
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
        // Effective state, not the frame's own flags: parenting
        // into a locked or hidden subtree would make the new
        // node immediately uneditable or invisible.
        let locked = self.locked_subtrees();
        let visible = self.doc.effective_visible();
        query.iter().rev().copied().find_map(|index| {
            let candidate = &self.doc.nodes[index];
            (matches!(candidate.kind, Kind::Frame)
                && !locked[index]
                && visible[index]
                && candidate.contains(world, 0.))
            .then_some(candidate.id)
        })
    }

    fn tool_spec(tool: Tool) -> (Kind, Vec2) {
        match tool {
            Tool::Frame => (Kind::Frame, Vec2::new(480., 320.)),
            Tool::Ellipse => (Kind::Ellipse, Vec2::new(140., 140.)),
            Tool::Line => (Kind::Line, Vec2::new(200., 4.)),
            Tool::Polygon => (
                Kind::Polygon {
                    sides: Sides::new(6),
                },
                Vec2::new(160., 110.),
            ),
            Tool::Star => (
                Kind::Star {
                    points: Sides::new(5),
                    inner_ratio: 0.45,
                },
                Vec2::new(160., 110.),
            ),
            Tool::Image => (Kind::Image, Vec2::new(220., 160.)),
            Tool::Text => (
                Kind::Text {
                    content: String::new(),
                    size: 3.,
                    align: Align::Left,
                },
                Vec2::new(220., 36.),
            ),
            _ => (Kind::Rect, Vec2::new(160., 110.)),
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
        let (kind, default_size) = Self::tool_spec(tool);
        if size.x < 2. || size.y < 2. {
            size = default_size;
            origin = start;
        }
        size = clamp_size(size);
        origin = clamp_origin(origin);
        let Some(id) = self.doc.mint() else { return };
        self.push_undo_before();
        let mut node = Node::new(id, kind.label(), kind, Xform::new(origin, size));
        node.xform.rotation = line_rotation;
        let color = self.next_palette();
        match &node.kind {
            Kind::Frame | Kind::Image => node.fill = Some(WHITE),
            Kind::Line => node.stroke = Some(Stroke { color, width: 4. }),
            Kind::Text { .. } => node.fill = Some([238, 245, 255, 255]),
            _ => node.fill = Some(color),
        }
        let is_text = matches!(node.kind, Kind::Text { .. });
        let parent = (tool != Tool::Frame)
            .then(|| self.frame_at(start))
            .flatten();
        let _ = self.doc.add(parent, node);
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
                // Promote to the outermost group, like canvas
                // picking: selecting members individually would
                // lose the grouping on copy and leave an empty
                // group on delete.
                let id = self.outermost_group(index).unwrap_or(node.id);
                if !found.contains(&id) {
                    found.push(id);
                }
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
        let selected = sorted_ids(&self.selection);
        let locked = self.locked_subtrees();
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
                if !locked[index] {
                    roots.push(index);
                }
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

    /// Selected roots a mutation may touch: a node selected
    /// through the Layers panel can be locked itself or sit
    /// under a locked container, and inspecting it must not let
    /// keyboard or inspector edits bypass the lock.
    fn covered_roots(&self) -> Vec<NodeId> {
        let locked = self.locked_subtrees();
        let mut roots = Vec::new();
        self.walk_covered(&self.selection, |index, node, is_root| {
            if is_root && !locked[index] {
                roots.push(node.id);
            }
        });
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
        let ids = self.covered_roots();
        if ids.is_empty() {
            return;
        }
        self.push_undo_before();
        self.doc.remove_many(&ids);
        self.doc.refit_groups();
        self.selection.retain(|id| self.doc.get(*id).is_some());
    }

    fn selectable_ids(&self, include_groups: bool) -> Vec<NodeId> {
        let visible = self.doc.effective_visible();
        let locked = self.locked_subtrees();
        self.doc
            .nodes
            .iter()
            .zip(&visible)
            .zip(&locked)
            .filter(|((node, shown), subtree_locked)| {
                **shown
                    && !**subtree_locked
                    && (include_groups || !matches!(node.kind, Kind::Group))
            })
            .map(|((node, _), _)| node.id)
            .collect()
    }

    fn cycle_selection(&mut self, reverse: bool) {
        let ids = self.selectable_ids(false);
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

    /// Preflight ID capacity: a partial duplicate or paste
    /// inserted before mint() fails would leave the document
    /// changed but not marked dirty. NodeId::new rejects 0, so
    /// the last mintable id is u32::MAX - 1.
    fn can_mint(&self, count: usize) -> bool {
        u64::from(self.doc.next_id) + count as u64 <= u64::from(u32::MAX)
    }

    /// Append clones of `blob` with fresh ids, remapped parents
    /// (a parent outside the blob becomes None; duplicate
    /// restores its root's) and origins shifted by `offset`.
    /// Returns the clone root. Capacity must be preflighted.
    fn remap_clones(
        next_id: &mut u32,
        blob: &[Node],
        offset: Vec2,
        out: &mut Vec<Node>,
    ) -> Option<NodeId> {
        let mut map: std::collections::BTreeMap<NodeId, NodeId> = std::collections::BTreeMap::new();
        let mut root = None;
        for old in blob {
            let new = NodeId::new(*next_id).expect("capacity preflighted");
            *next_id += 1;
            root.get_or_insert(new);
            map.insert(old.id, new);
        }
        for old in blob {
            let mut node = old.clone();
            node.id = map[&old.id];
            node.parent = old.parent.and_then(|parent| map.get(&parent).copied());
            node.xform.origin = clamp_origin(node.xform.origin + offset);
            out.push(node);
        }
        root
    }

    pub fn duplicate_selection(&mut self) {
        self.end_drag_for_structural_edit();
        let roots = self.covered_roots();
        if roots.is_empty() {
            return;
        }
        // Resolve root subtrees once, in document order.
        let spans = self.doc.subtree_spans(&sorted_ids(&roots));
        let clones_needed: usize = spans.iter().map(|(start, end)| end - start).sum();
        if clones_needed == 0 || !self.can_mint(clones_needed) {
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
                out.extend(slice.iter().cloned());
                let clone_at = out.len();
                if let Some(root) =
                    Self::remap_clones(&mut self.doc.next_id, &slice, Vec2::new(16., 16.), &mut out)
                {
                    // The clone root keeps the original's parent.
                    out[clone_at].parent = slice[0].parent;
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
        let roots = self.covered_roots();
        let spans = self.doc.subtree_spans(&sorted_ids(&roots));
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
        if !self.can_mint(clones_needed) {
            return;
        }
        self.push_undo_before();
        self.paste_count = self.paste_count.wrapping_add(1).max(1);
        let offset = Vec2::new(16. * self.paste_count as f32, 16. * self.paste_count as f32);
        let mut roots: Vec<NodeId> = Vec::new();
        for blob in &self.clipboard {
            if let Some(root) =
                Self::remap_clones(&mut self.doc.next_id, blob, offset, &mut self.doc.nodes)
            {
                roots.push(root);
            }
        }
        self.doc.touch();
        self.selection = roots;
    }

    pub fn group_selection(&mut self) {
        self.end_drag_for_structural_edit();
        let roots = self.covered_roots();
        if roots.len() < 2 {
            return;
        }
        // Parent validation off the root spans: a linear get per
        // root is quadratic when grouping a stress selection.
        let spans = self.doc.subtree_spans(&sorted_ids(&roots));
        if spans.len() != roots.len()
            || spans
                .iter()
                .any(|span| self.doc.nodes[span.0].parent != self.doc.nodes[spans[0].0].parent)
        {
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
            Xform::new(clamp_origin(lo), clamp_size(hi - lo)),
        );
        if self.doc.group_nodes(&roots, group).is_some() {
            self.select_only(id);
        }
    }

    pub fn ungroup_selection(&mut self) {
        self.end_drag_for_structural_edit();
        // Nested selected groups dissolve together, so this
        // filters the selection itself, not covered roots.
        let locked = self.locked_subtrees();
        let sorted = sorted_ids(
            &self
                .selection
                .iter()
                .copied()
                .filter(|id| self.doc.index(*id).is_some_and(|index| !locked[index]))
                .collect::<Vec<_>>(),
        );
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

    fn shift_span(&mut self, span: (usize, usize), delta: Vec2) {
        for node in &mut self.doc.nodes[span.0..span.1] {
            node.xform.origin = clamp_origin(node.xform.origin + delta);
        }
    }

    pub fn align(&mut self, mode: AlignMode) {
        let roots = self.covered_roots();
        if roots.len() < 2 {
            return;
        }
        let Some((lo, hi)) = self.doc.union_aabb(&roots) else {
            return;
        };
        let spans = self.doc.subtree_spans(&sorted_ids(&roots));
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
            self.doc.refit_group_ancestors(span.0);
        }
        self.doc.touch();
    }

    pub fn distribute(&mut self, horizontal: bool) {
        let roots = self.covered_roots();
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
        let mut spans = self.doc.subtree_spans(&sorted_ids(&roots));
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
            self.doc.refit_group_ancestors(span.0);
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
        self.selection = self.selectable_ids(true);
    }

    /// Rebase a path onto the bounds enclosing its anchors and handles,
    /// preserving every point in document coordinates. The spatial
    /// grid and the painter both read candidates through xform bounds,
    /// so edited geometry outside the old box would otherwise be
    /// unselectable in its new cell and culled while visible.
    fn refit_path_bounds(node: &mut Node) {
        let Kind::Path { anchors, .. } = &node.kind else {
            return;
        };
        let Some((lo, hi)) = anchors_bounds(anchors) else {
            return;
        };
        let old = node.xform;
        let new_size = clamp_size(hi - lo);
        if lo == Vec2::new(0., 0.) && new_size == old.size {
            return;
        }
        let center = old.center() + (lo + new_size * 0.5 - old.size * 0.5).rotate(old.rotation);
        if let Kind::Path { anchors, .. } = &mut node.kind {
            map_anchors(anchors, |point| point - lo);
        }
        node.xform = Xform {
            origin: center - new_size * 0.5,
            size: new_size,
            rotation: old.rotation,
        };
    }

    /// Topmost pen hit in one pass. A handle anywhere wins over an
    /// anchor anywhere, so the first anchor is only a fallback kept
    /// while the scan continues for a handle; the first handle in
    /// topmost order returns at once. `Some(out)` marks a handle.
    fn pen_hit_at(&self, screen: Vec2) -> Option<(NodeId, usize, Option<bool>, Anchor, Xform)> {
        let visible = self.doc.effective_visible();
        let locked = self.locked_subtrees();
        let mut fallback = None;
        for ((node, shown), subtree_locked) in
            self.doc.nodes.iter().zip(&visible).zip(&locked).rev()
        {
            if !shown || *subtree_locked {
                continue;
            }
            let Kind::Path { anchors, .. } = &node.kind else {
                continue;
            };
            for (index, anchor) in anchors.iter().enumerate() {
                for (out, handle) in [(true, anchor.out_handle), (false, anchor.in_handle)] {
                    if let Some(handle) = handle
                        && (screen - self.to_screen(node.xform.to_world(handle))).len() <= 10.
                    {
                        return Some((node.id, index, Some(out), *anchor, node.xform));
                    }
                }
                if fallback.is_none()
                    && (screen - self.to_screen(node.xform.to_world(anchor.pos))).len() <= 10.
                {
                    fallback = Some((node.id, index, None, *anchor, node.xform));
                }
            }
        }
        fallback
    }

    /// Rebuild a path node from its drag-start snapshot, then
    /// apply `edit` to one anchor and refit the bounds. The
    /// previous motion refit and rebased every anchor, so start
    /// coordinates only mean anything in the original frame.
    fn rebuild_pen_node(
        doc: &mut Document,
        id: NodeId,
        start: Xform,
        start_anchors: &[Anchor],
        index: usize,
        edit: impl FnOnce(&mut Anchor),
    ) {
        if let Some(node) = doc.get_mut(id) {
            node.xform = start;
            if let Kind::Path { anchors, .. } = &mut node.kind
                && anchors.len() == start_anchors.len()
            {
                anchors.copy_from_slice(start_anchors);
                if let Some(slot) = anchors.get_mut(index) {
                    edit(slot);
                }
            }
            Self::refit_path_bounds(node);
            doc.touch();
        }
    }

    fn path_anchors(&self, id: NodeId) -> Vec<Anchor> {
        match self.doc.get(id).map(|node| &node.kind) {
            Some(Kind::Path { anchors, .. }) => anchors.clone(),
            _ => Vec::new(),
        }
    }

    fn pen_press(&mut self, world: Vec2) {
        if self.pen.is_some() {
            let pen = self.pen.as_ref().expect("checked above");
            let first = pen.anchors.first().map(|anchor| anchor.pos);
            let last = pen.anchors.last().map(|anchor| anchor.pos);
            let near = |point: Vec2| (self.pointer - self.to_screen(point)).len() <= 10.;
            if first.is_some_and(near) && pen.anchors.len() >= 3 {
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
        if let Some((id, index, out, anchor, xform)) = self.pen_hit_at(self.pointer) {
            self.select_only(id);
            self.begin_drag_snapshot();
            let start_anchors = self.path_anchors(id);
            self.drag = match out {
                Some(out) => Drag::PenHandle {
                    id,
                    index,
                    out,
                    start_anchor: anchor,
                    start: xform,
                    start_anchors,
                },
                None => Drag::PenAnchor {
                    id,
                    index,
                    start_world: world,
                    start_anchor: anchor,
                    start: xform,
                    start_anchors,
                },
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
        let Some((lo, hi)) = anchors_bounds(&pen.anchors) else {
            return;
        };
        let Some(id) = self.doc.mint() else { return };
        self.push_undo_before();
        let mut local = pen.anchors.clone();
        map_anchors(&mut local, |point| point - lo);
        let mut node = Node::new(
            id,
            "Path",
            Kind::Path {
                anchors: local,
                closed,
            },
            Xform::new(clamp_origin(lo), clamp_size(hi - lo)),
        );
        if closed {
            node.fill = Some(self.next_palette());
        }
        node.stroke = Some(Stroke {
            color: INK,
            width: 2.,
        });
        let parent = self.frame_at(pen.anchors[0].pos);
        let _ = self.doc.add(parent, node);
        self.select_only(id);
    }

    fn update_text_size(&mut self, id: NodeId) {
        let Some(node) = self.doc.get(id) else { return };
        let Kind::Text { content, size, .. } = &node.kind else {
            return;
        };
        let Ok(measured) = self.font.measure(content, *size) else {
            return;
        };
        if let Some(node) = self.doc.get_mut(id) {
            node.xform.size = clamp_size(Vec2::new(measured.width, measured.height));
        }
        if let Some(index) = self.doc.index(id) {
            self.doc.refit_group_ancestors(index);
        }
    }

    fn start_text_edit(&mut self, id: NodeId, cursor: usize) {
        if self.text_edit.as_ref().is_some_and(|edit| edit.id != id) {
            self.commit_text_edit();
        }
        let before = self.doc.clone();
        let len = self.doc.get(id).and_then(text_content).map_or(0, str::len);
        let clamped = cursor.min(len);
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
            (Some(now), Some(before)) => {
                text_content(now).is_some()
                    && (text_content(now) != text_content(before) || now.xform != before.xform)
            }
            _ => false,
        };
        if changed {
            self.push_history(edit.before);
        }
        if self.doc.get(id).is_some() {
            self.select_only(id);
        }
    }

    fn word_at(&self, id: NodeId, cursor: usize) -> Option<(usize, usize)> {
        self.doc
            .get(id)
            .and_then(text_content)
            .map(|content| word_range_at(content, cursor))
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
                let align_offset = align.offset(node.xform.size.x, line_w);
                return offset + self.nearest_caret(line, align_offset, scale, local.x);
            }
            offset += line.len() + 1;
        }
        content.len()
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

    fn text_range(&self) -> Option<(usize, usize)> {
        // Borrow only the range: cloning TextEdit would clone its
        // whole pre-edit document snapshot on every keystroke.
        self.text_edit
            .as_ref()
            .map(|edit| edit.edit.range(usize::MAX))
    }

    fn insert_text(&mut self, replacement: &str) {
        let Some((lo, hi)) = self.text_range() else {
            return;
        };
        let inserted = replacement.len();
        self.edit_text_mut(|content, state| {
            content.replace_range(lo..hi, replacement);
            state.collapse(lo + inserted);
        });
    }

    fn delete_text_range(&mut self) -> bool {
        let Some((lo, hi)) = self.text_range() else {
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
            state.collapse(lo);
        });
        true
    }

    fn prev_char_boundary(content: &str, at: usize) -> usize {
        let at = at.min(content.len());
        at - content[..at].chars().next_back().map_or(0, char::len_utf8)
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
        let ctrl = self.shortcut_ctrl();
        if ctrl && matches!(key, Key::Z | Key::Y) {
            // Like the toolbar: record the pending edit, then
            // navigate document history.
            self.commit_text_edit();
            if key == Key::Y || shift {
                self.redo();
            } else {
                self.undo();
            }
            return;
        }
        if ctrl && matches!(key, Key::S | Key::O | Key::E) {
            self.commit_text_edit();
            self.file_action(key);
            return;
        }
        if ctrl && key == Key::A {
            if let Some(edit) = &mut self.text_edit {
                let len = self
                    .doc
                    .get(edit.id)
                    .and_then(text_content)
                    .map_or(0, str::len);
                edit.edit.select_all(len);
            }
            return;
        }
        match key {
            Key::ESCAPE => self.commit_text_edit(),
            Key::ENTER => {
                // insert_text consumes the selection, like typing.
                self.insert_text("\n");
                self.enter_scalar_pending = true;
            }
            Key::BACKSPACE | Key::DELETE => {
                if !self.delete_text_range() {
                    self.edit_text_mut(|content, state| {
                        let (lo, hi) = delete_range(content, state.caret, ctrl, key == Key::DELETE);
                        content.replace_range(lo..hi, "");
                        state.caret = lo;
                    });
                }
            }
            Key::LEFT | Key::RIGHT | Key::UP | Key::DOWN | Key::HOME | Key::END => {
                // Cursor motion alone must not touch the document or
                // resize the text box to its measured size.
                let Some((edit_id, state)) =
                    self.text_edit.as_ref().map(|edit| (edit.id, edit.edit))
                else {
                    return;
                };
                let Some(content) = self.doc.get(edit_id).and_then(text_content) else {
                    return;
                };
                let target = match key {
                    Key::LEFT | Key::RIGHT => {
                        let (lo, hi) = state.range(content.len());
                        if !shift && !ctrl && lo != hi {
                            if let Some(edit) = &mut self.text_edit {
                                edit.edit.collapse(if key == Key::LEFT { lo } else { hi });
                            }
                            return;
                        }
                        horizontal_target(content, state.caret, ctrl, key)
                    }
                    Key::UP | Key::DOWN => {
                        let (line_start, _) = line_bounds(content, state.caret);
                        let column = content[line_start..state.caret].chars().count();
                        line_cursor(content, state.caret, column, key == Key::DOWN)
                    }
                    _ => {
                        let (start, end) = if ctrl {
                            (0, content.len())
                        } else {
                            line_bounds(content, state.caret)
                        };
                        if key == Key::HOME { start } else { end }
                    }
                };
                if let Some(edit) = &mut self.text_edit {
                    edit.edit.move_to(target, shift);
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

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub(crate) fn field_applicable(&self, field: FieldId) -> bool {
        // A locked node stays inspectable but its fields do not
        // edit: selection through Layers must not become a way
        // around the lock.
        let editable = self
            .single()
            .is_some_and(|node| !self.effective_locked(node.id));
        match field {
            FieldId::DocName => true,
            FieldId::FontSize | FieldId::TextContent => {
                editable
                    && self
                        .single()
                        .is_some_and(|node| matches!(node.kind, Kind::Text { .. }))
            }
            _ => editable,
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
                if let Some(content) = self.single().and_then(text_content) {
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

    fn field_history_jump(&mut self, undo: bool) {
        let (from, to) = if undo {
            (&mut self.field_undo, &mut self.field_redo)
        } else {
            (&mut self.field_redo, &mut self.field_undo)
        };
        let Some((buffer, state)) = from.pop() else {
            return;
        };
        to.push((self.edit_buffer.clone(), self.field_edit));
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
                return line_start
                    + self.nearest_caret(line, rect.origin.x + 6., 1., self.pointer.x);
            }
            last_start = line_start;
            last_line = line;
            line_start += line.len() + 1;
        }
        last_start + self.nearest_caret(last_line, rect.origin.x + 6., 1., self.pointer.x)
    }

    fn glyph_width(&self, ch: char) -> u32 {
        crate::GLYPHS
            .binary_search_by_key(&ch, |glyph| glyph.ch)
            .map_or(5, |index| crate::GLYPHS[index].width)
    }

    /// Byte caret nearest `target_x` in one line whose run
    /// starts at `x0`, mirroring the fitted glyph advance the
    /// renderers use. Shared by field and canvas text clicks.
    fn nearest_caret(&self, line: &str, x0: f32, scale: f32, target_x: f32) -> usize {
        let mut x = 0f32;
        let mut best = 0usize;
        let mut best_dist = f32::MAX;
        for (at, ch) in line.char_indices() {
            let dist = (x0 + x - target_x).abs();
            if dist < best_dist {
                best_dist = dist;
                best = at;
            }
            x += (self.glyph_width(ch) + 1) as f32 * scale;
        }
        if (x0 + x - target_x).abs() < best_dist {
            best = line.len();
        }
        best
    }

    /// Whether this press is the second of a double press at the
    /// pointer, consuming the pair so a third press starts fresh.
    fn take_double_press(&mut self) -> bool {
        let now = std::time::Instant::now();
        let is_double = self.last_press.is_some_and(|(previous, when)| {
            (previous - self.pointer).len() <= 6.
                && now.duration_since(when) <= std::time::Duration::from_millis(400)
        });
        self.last_press = (!is_double).then_some((self.pointer, now));
        is_double
    }

    fn field_press(&mut self, field: FieldId, layout_now: layout::Layout) {
        let at = self.field_caret_at(field, layout_now);
        let is_double = self.take_double_press();
        let (lo, hi) = if is_double {
            word_range_at(&self.edit_buffer, at)
        } else {
            (at, at)
        };
        self.field_edit.select_range(lo, hi);
        self.field_drag = true;
    }

    fn commit_field(&mut self) -> bool {
        let Focus::Field(field) = self.focus else {
            return true;
        };
        if field != FieldId::DocName
            && self
                .single()
                .is_some_and(|node| self.effective_locked(node.id))
        {
            self.end_field_edit();
            return true;
        }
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
                let changed = self
                    .doc
                    .get(id)
                    .and_then(text_content)
                    .is_some_and(|content| content != text);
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
                let Some(value) = text.parse::<f32>().ok().filter(|value| value.is_finite()) else {
                    self.field_error = true;
                    return false;
                };
                let Some(id) = self.single().map(|node| node.id) else {
                    self.end_field_edit();
                    return true;
                };
                if self
                    .current_field_text(field)
                    .trim()
                    .parse::<f32>()
                    .is_ok_and(|current| (current - value).abs() < 0.001)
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
                if let Some(index) = self.doc.index(id) {
                    self.doc.refit_group_ancestors(index);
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
                    rotate_descendant(node, node.xform, center, delta);
                }
            }
            FieldId::W | FieldId::H => {
                let ratio = Vec2::new(new.size.x / old.size.x, new.size.y / old.size.y);
                if let Kind::Path { anchors, .. } = &mut self.doc.nodes[index].kind {
                    map_anchors(anchors, |point| {
                        Vec2::new(point.x * ratio.x, point.y * ratio.y)
                    });
                }
                let (start, end) = self.doc.subtree_range(index);
                for node in &mut self.doc.nodes[start + 1..end] {
                    scale_descendant(node, node.xform, old, new, ratio, None);
                }
            }
            _ => {}
        }
    }

    fn field_key(&mut self, key: Key) {
        let ctrl = self.shortcut_ctrl();
        let shift = self.shift_held();
        if ctrl {
            match key {
                Key::S | Key::O | Key::E => {
                    if self.commit_field() {
                        self.file_action(key);
                    }
                    return;
                }
                Key::A => {
                    self.field_edit.select_all(self.edit_buffer.len());
                    return;
                }
                Key::Z => {
                    self.field_history_jump(!shift);
                    return;
                }
                Key::Y => {
                    self.field_history_jump(false);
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
                let step = if shift { len - 1 } else { 1 };
                let next = FieldId::ORDER[(current.index() + step) % len];
                if self.commit_field() {
                    self.start_field(next);
                }
            }
            Key::BACKSPACE | Key::DELETE => {
                if !self.field_delete_selection() {
                    let caret = self.field_edit.caret.min(self.edit_buffer.len());
                    let (lo, hi) = delete_range(&self.edit_buffer, caret, ctrl, key == Key::DELETE);
                    if lo != hi {
                        self.field_replace_range(lo, hi, "");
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
                let target = horizontal_target(&self.edit_buffer, caret, ctrl, key);
                self.field_edit.move_to(target, shift);
            }
            Key::HOME | Key::END => {
                let target = if key == Key::END {
                    self.edit_buffer.len()
                } else {
                    0
                };
                self.field_edit.move_to(target, shift);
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
        let sorted = sorted_ids(&self.selection);
        if let Some(row) = self
            .doc
            .nodes
            .iter()
            .rev()
            .position(|node| sorted.binary_search(&node.id).is_ok())
        {
            self.layer_scroll = self
                .layer_scroll
                .clamp((row + 1).saturating_sub(visible), row);
        }
        self.layer_scroll = self.layer_scroll.min(total.saturating_sub(visible));
    }

    fn apply_slider(&mut self, kind: SliderKind, id: NodeId, layout_now: layout::Layout) {
        if self.effective_locked(id) {
            return;
        }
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

    fn zoom_center(&mut self, factor: f32, size: [f32; 2]) {
        let canvas = layout::compute(size).canvas_size();
        self.camera.zoom_at(
            self.canvas_origin + canvas * 0.5,
            self.canvas_origin,
            canvas,
            factor,
        );
    }

    /// Ctrl+S/O/E file action shared by canvas, text and field keys.
    /// Callers keep their own commit step before invoking this.
    fn file_action(&mut self, key: Key) {
        match key {
            Key::S => self.save_document(),
            Key::O => self.open_document(),
            _ => self.export_svg(),
        }
    }

    fn top_button_action(&mut self, button: TopButton, size: [f32; 2]) {
        match button {
            TopButton::Undo => self.undo(),
            TopButton::Redo => self.redo(),
            TopButton::Snap => self.snap_enabled = !self.snap_enabled,
            TopButton::Save => self.save_document(),
            TopButton::Open => self.open_document(),
            TopButton::Export => self.export_svg(),
            TopButton::ZoomIn => self.zoom_center(1.25, size),
            TopButton::ZoomOut => self.zoom_center(0.8, size),
            TopButton::ZoomPct => self.zoom_center(1. / self.camera.zoom, size),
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
        for button in TopButton::ORDER {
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
            self.doc.nodes[doc_index].visible = !self.doc.nodes[doc_index].visible;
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

    fn edit_node(&mut self, id: NodeId, apply: impl FnOnce(&mut Node)) {
        if self.effective_locked(id) {
            return;
        }
        self.push_undo_before();
        if let Some(node) = self.doc.get_mut(id) {
            apply(node);
        }
        self.doc.touch();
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
                self.edit_node(id, |node| {
                    if let Kind::Text { align: slot, .. } = &mut node.kind {
                        *slot = align;
                    }
                });
            }
            InspectorButton::FillNone | InspectorButton::StrokeNone => {
                let Some(id) = self.single().map(|node| node.id) else {
                    return;
                };
                self.edit_node(id, |node| {
                    if button == InspectorButton::FillNone {
                        node.fill = None;
                    } else {
                        node.stroke = None;
                    }
                });
            }
        }
    }

    fn handle_inspector_press(&mut self, layout_now: layout::Layout) -> bool {
        let Some(panel) = layout_now.inspector else {
            return false;
        };
        // Sections below the panel bottom are not drawn; their hit
        // rects must not act either.
        let pointer = self.pointer;
        let hit = move |rect: Option<risco::Rect>| {
            rect.is_some_and(|rect| layout::rect_contains(rect, pointer))
        };
        if pointer.y > panel.origin.y + panel.size.height {
            return false;
        }
        for field in FieldId::ORDER {
            // DocName lives in the top bar; its inspector rect alias
            // would shadow the node name field.
            if field == FieldId::DocName {
                continue;
            }
            if hit(layout_now.inspector_field_rect(field)) {
                self.start_field(field);
                self.field_press(field, layout_now);
                return true;
            }
        }
        for kind in [SliderKind::Opacity, SliderKind::Radius] {
            if hit(layout_now.inspector_slider_rect(kind)) {
                if let Some(node) = self.single().filter(|node| !self.effective_locked(node.id)) {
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
        if let Some(id) = self.single().map(|node| node.id) {
            for fill in [true, false] {
                for (index, color) in SWATCHES.iter().enumerate() {
                    if hit(layout_now.swatch_rect(fill, index)) {
                        self.edit_node(id, |node| {
                            if fill {
                                node.fill = Some(*color);
                            } else {
                                let width = node.stroke.map_or(2., |stroke| stroke.width);
                                node.stroke = Some(Stroke {
                                    color: *color,
                                    width,
                                });
                            }
                        });
                        return true;
                    }
                }
            }
        }
        for button in INSPECTOR_BUTTONS {
            if hit(layout_now.inspector_button_rect(button)) {
                self.inspector_button_action(button);
                return true;
            }
        }
        layout_now.in_inspector(pointer)
    }

    pub fn input(&mut self, event: InputEvent, size: [f32; 2]) {
        self.sync_layout(size);
        let layout_now = layout::compute(size);
        match event {
            InputEvent::PointerEnter { position } | InputEvent::PointerMotion { position } => {
                self.pointer = Vec2::new(position[0], position[1]);
                self.update_tooltip(layout_now, std::time::Instant::now());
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
                if self.text_drag
                    && let Some(edit_id) = self.text_edit.as_ref().map(|edit| edit.id)
                {
                    let cursor = self.text_cursor_at(edit_id, world);
                    if let Some(edit) = &mut self.text_edit {
                        edit.edit.caret = cursor;
                    }
                    return;
                }
                if matches!(self.drag, Drag::Move { .. }) {
                    self.move_motion(world);
                    return;
                }
                let mut drag = std::mem::replace(&mut self.drag, Drag::None);
                match &mut drag {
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
                        if let Some(node) = self.doc.get_mut(*id)
                            && node.xform != next
                        {
                            if let Kind::Path { anchors, .. } = &mut node.kind {
                                let ratio = Vec2::new(
                                    next.size.x / node.xform.size.x,
                                    next.size.y / node.xform.size.y,
                                );
                                map_anchors(anchors, |point| {
                                    Vec2::new(point.x * ratio.x, point.y * ratio.y)
                                });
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
                            for saved in subtree.iter() {
                                if let Some(node) = self.doc.nodes.get_mut(saved.index) {
                                    scale_descendant(
                                        node,
                                        saved.xform,
                                        *start,
                                        next,
                                        ratio,
                                        saved.anchors.as_deref(),
                                    );
                                }
                            }
                        }
                    }
                    Drag::Rotate {
                        id,
                        start_pointer_angle,
                        start_rotation,
                        start,
                        subtree,
                    } => {
                        if let Some(center) = self.doc.get(*id).map(|node| node.xform.center()) {
                            let angle = (world.y - center.y).atan2(world.x - center.x);
                            let mut rotation = *start_rotation + (angle - *start_pointer_angle);
                            if shift {
                                let step = std::f32::consts::PI / 12.;
                                rotation = (rotation / step).round() * step;
                            }
                            self.set_rotation(*id, rotation);
                            let delta = rotation - start.rotation;
                            // Rebuild even at delta zero so returning
                            // to the start angle restores descendants.
                            for saved in subtree.iter() {
                                if let Some(node) = self.doc.nodes.get_mut(saved.index) {
                                    rotate_descendant(node, saved.xform, start.center(), delta);
                                }
                            }
                        }
                    }
                    Drag::Create { cur_world, .. } | Drag::Marquee { cur_world, .. } => {
                        *cur_world = world
                    }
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
                        let delta_local = (world - *start_world).rotate(-start.rotation);
                        Self::rebuild_pen_node(
                            &mut self.doc,
                            *id,
                            *start,
                            start_anchors,
                            *index,
                            |slot| {
                                slot.pos = start_anchor.pos + delta_local;
                                slot.in_handle =
                                    start_anchor.in_handle.map(|point| point + delta_local);
                                slot.out_handle =
                                    start_anchor.out_handle.map(|point| point + delta_local);
                            },
                        );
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
                        Self::rebuild_pen_node(
                            &mut self.doc,
                            *id,
                            *start,
                            start_anchors,
                            *index,
                            |slot| {
                                let mirror = Some(slot.pos * 2. - local);
                                if *out {
                                    slot.out_handle = Some(local);
                                    slot.in_handle = mirror;
                                } else {
                                    slot.in_handle = Some(local);
                                    slot.out_handle = mirror;
                                }
                            },
                        );
                    }
                    Drag::None => {}
                }
                let geometry_id = match &drag {
                    Drag::Resize { id, .. }
                    | Drag::Rotate { id, .. }
                    | Drag::PenAnchor { id, .. }
                    | Drag::PenHandle { id, .. } => Some(*id),
                    _ => None,
                };
                if let Some(index) = geometry_id.and_then(|id| self.doc.index(id)) {
                    self.doc.refit_group_ancestors(index);
                }
                self.drag = drag;
            }
            InputEvent::PointerLeave => {
                self.hide_tooltip(std::time::Instant::now());
                self.cancel_drag(false);
            }
            InputEvent::PointerButton {
                button,
                pressed: true,
            } => {
                self.hide_tooltip(std::time::Instant::now());
                if button == PointerButton::LEFT {
                    if let Focus::Field(active) = self.focus {
                        let inside = self
                            .field_rect(active, layout_now)
                            .is_some_and(|rect| layout::rect_contains(rect, self.pointer));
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
                    || (button == PointerButton::LEFT
                        && (self.keys.space || self.tool == Tool::Hand))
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
                        let is_double = self.take_double_press();
                        let word = is_double.then(|| self.word_at(id, cursor));
                        let shift = self.shift_held();
                        if let Some(edit) = &mut self.text_edit {
                            if let Some(Some((lo, hi))) = word {
                                edit.edit.select_range(lo, hi);
                            } else if shift {
                                // Extend from where the caret was,
                                // not from the click itself.
                                edit.edit.extend_to(cursor);
                            } else {
                                edit.edit.select_range(cursor, cursor);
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
                        let is_double = self.take_double_press();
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
                                    let word = self.word_at(id, cursor);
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
                                let starts = self.move_starts(&self.covered_roots());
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
                self.hide_tooltip(std::time::Instant::now());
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
                    self.layer_scroll =
                        (self.layer_scroll as i64 + step).clamp(0, max as i64) as usize;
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
                    let delta = match axis {
                        PointerAxis::HORIZONTAL => Vec2::new(value, 0.),
                        PointerAxis::VERTICAL => Vec2::new(0., value),
                        _ => Vec2::new(0., 0.),
                    };
                    self.camera.origin = self.camera.origin + delta * (1. / self.camera.zoom);
                    self.camera.clamp_zoom();
                }
            }
            InputEvent::KeyboardLeave | InputEvent::Reset => {
                self.hide_tooltip(std::time::Instant::now());
                self.cancel_drag(true);
                self.slider = None;
                if matches!(self.focus, Focus::Field(_)) {
                    self.end_field_edit();
                }
                if self.text_edit.is_some() {
                    self.commit_text_edit();
                }
                self.keys = Keys::default();
            }
            InputEvent::KeyboardEnter => {}
            InputEvent::HeldKey { key } => self.set_modifier(key, true),
            InputEvent::Key { key, pressed } => {
                self.set_modifier(key, pressed);
                if pressed && key != Key::ENTER {
                    self.enter_scalar_pending = false;
                }
                if pressed {
                    self.hide_tooltip(std::time::Instant::now());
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
                } else if self.text_edit.is_some() {
                    // A committed newline is real text (IME
                    // multiline commits have no Enter key), except
                    // the one scalar that may follow an Enter key
                    // which already inserted its break. A CR also
                    // swallows a following LF.
                    if ch == '\n' || ch == '\r' {
                        if self.enter_scalar_pending {
                            self.enter_scalar_pending = false;
                        } else {
                            self.insert_text("\n");
                            self.enter_scalar_pending = ch == '\r';
                        }
                    } else {
                        self.enter_scalar_pending = false;
                        let mut text = [0u8; 4];
                        let replacement = if ch == '\t' {
                            " "
                        } else {
                            ch.encode_utf8(&mut text)
                        };
                        self.insert_text(replacement);
                    }
                }
            }
        }
    }

    fn move_motion(&mut self, world: Vec2) {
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
        apply_move_starts(&mut self.doc, starts, delta);
    }

    fn set_modifier(&mut self, key: Key, down: bool) {
        match key {
            Key::LEFT_SHIFT => self.keys.shift_l = down,
            Key::RIGHT_SHIFT => self.keys.shift_r = down,
            Key::LEFT_CONTROL => self.keys.ctrl_l = down,
            Key::RIGHT_CONTROL => self.keys.ctrl_r = down,
            Key::LEFT_ALT => self.keys.alt_l = down,
            Key::RIGHT_ALT => self.keys.alt_r = down,
            Key::SPACE => self.keys.space = down,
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
        if self.shortcut_ctrl() {
            match key {
                Key::Q => self.quit = true,
                Key::S | Key::O | Key::E => self.file_action(key),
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
                Key::EQUAL => self.zoom_center(1.2, size),
                Key::MINUS => self.zoom_center(1. / 1.2, size),
                Key::DIGIT_0 => self.zoom_center(1. / self.camera.zoom, size),
                Key::DIGIT_1 if self.shift_held() => self.fit_all(size),
                Key::RIGHT_BRACE | Key::LEFT_BRACE => {
                    self.end_drag_for_structural_edit();
                    if !self.selection.is_empty() {
                        self.push_undo_before();
                    }
                    self.step_selection(key == Key::RIGHT_BRACE);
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
                let roots = self.covered_roots();
                if roots.is_empty() {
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
                let starts = self.move_starts(&roots);
                apply_move_starts(&mut self.doc, &starts, delta);
            }
            Key::EQUAL => self.zoom_center(1.2, size),
            Key::MINUS => self.zoom_center(1. / 1.2, size),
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

fn line_cursor(content: &str, at: usize, column: usize, forward: bool) -> usize {
    let (start, end) = line_bounds(content, at);
    let (target_start, target_end) = if forward {
        if end >= content.len() {
            return at;
        }
        line_bounds(content, end + 1)
    } else {
        if start == 0 {
            return at;
        }
        line_bounds(content, start - 1)
    };
    let mut cursor = target_start;
    for _ in 0..column {
        if cursor >= target_end {
            break;
        }
        cursor = Editor::next_char_boundary(content, cursor).min(target_end);
    }
    cursor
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
    let mut bounds = None;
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
        bounds = union(bounds, (live_lo + shift, live_hi + shift));
    }
    let Some((lo, hi)) = bounds else {
        return delta;
    };
    let mut adjusted = delta;
    let edges = |lo: f32, hi: f32, delta: f32| [lo + delta, (lo + hi) * 0.5 + delta, hi + delta];
    let edges_x = edges(lo.x, hi.x, delta.x);
    let edges_y = edges(lo.y, hi.y, delta.y);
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
        scratch.lines_x.extend(edges(nlo.x, nhi.x, 0.));
        scratch.lines_y.extend(edges(nlo.y, nhi.y, 0.));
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
        if best.is_none() {
            for edge in edges {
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

    fn down(editor: &mut Editor, position: [f32; 2]) {
        at(editor, position);
        editor.input(button(PointerButton::LEFT, true), SIZE);
    }

    fn up(editor: &mut Editor) {
        editor.input(button(PointerButton::LEFT, false), SIZE);
    }

    fn click(editor: &mut Editor, position: [f32; 2]) {
        down(editor, position);
        up(editor);
    }

    fn drag(editor: &mut Editor, from: [f32; 2], to: [f32; 2]) {
        down(editor, from);
        editor.input(motion(to), SIZE);
        up(editor);
    }

    fn screen(editor: &Editor, world: Vec2) -> [f32; 2] {
        let point = editor.to_screen(world);
        [point.x, point.y]
    }

    fn named<'a>(editor: &'a Editor, name: &str) -> &'a Node {
        editor
            .doc
            .nodes
            .iter()
            .find(|node| node.name == name)
            .unwrap()
    }

    fn select_named(editor: &mut Editor, name: &str) -> NodeId {
        let id = named(editor, name).id;
        editor.selection = vec![id];
        id
    }

    fn demo() -> Editor {
        Editor::new(demo_document())
    }

    fn demo_fit() -> Editor {
        let mut editor = demo();
        editor.fit_all(SIZE);
        editor
    }

    fn demo_fit2() -> Editor {
        let mut editor = demo();
        editor.fit_all(SIZE2);
        editor
    }

    fn hero_fit2() -> (Editor, NodeId) {
        let mut editor = demo_fit2();
        let hero_id = select_named(&mut editor, "Hero");
        (editor, hero_id)
    }

    fn empty_editor() -> Editor {
        Editor::new(Document::empty("t"))
    }

    fn empty_cam() -> Editor {
        let mut editor = empty_editor();
        editor.camera = Camera2 {
            origin: Vec2::new(0., 0.),
            zoom: 1.,
        };
        editor
    }

    fn blob(editor: &Editor) -> Node {
        named(editor, "Blob path").clone()
    }

    fn anchors_of(node: &Node) -> &[Anchor] {
        match &node.kind {
            Kind::Path { anchors, .. } => anchors,
            _ => unreachable!(),
        }
    }

    fn text_content(editor: &Editor, id: NodeId) -> String {
        match &editor.doc.get(id).unwrap().kind {
            Kind::Text { content, .. } => content.clone(),
            _ => unreachable!(),
        }
    }

    fn type_text(editor: &mut Editor, size: [f32; 2], text: &str) {
        for ch in text.chars() {
            editor.input(InputEvent::Text(ch), size);
        }
    }

    fn add(
        doc: &mut Document,
        parent: Option<NodeId>,
        name: &str,
        kind: Kind,
        origin: [f32; 2],
        size: [f32; 2],
    ) -> NodeId {
        let id = doc.mint().unwrap();
        let xform = Xform::new(Vec2::new(origin[0], origin[1]), Vec2::new(size[0], size[1]));
        let node = Node::new(id, name, kind, xform);
        doc.add(parent, node).unwrap()
    }

    fn box_editor() -> (Editor, NodeId) {
        let mut editor = empty_cam();
        let id = add(
            &mut editor.doc,
            None,
            "box",
            Kind::Rect,
            [10., 10.],
            [40., 40.],
        );
        editor.doc.get_mut(id).unwrap().fill = Some([255, 255, 255, 255]);
        editor.selection = vec![id];
        editor.sync_layout(SIZE);
        (editor, id)
    }

    #[test]
    fn click_selects_topmost_and_empty_click_clears_via_marquee() {
        let mut editor = demo_fit();
        let point = screen(&editor, Vec2::new(200., 250.));
        click(&mut editor, point);
        let hero_id = named(&editor, "Hero").id;
        assert_eq!(editor.selection, vec![hero_id]);
        let empty = screen(&editor, Vec2::new(100., 900.));
        down(&mut editor, empty);
        assert_eq!(editor.selection.len(), 1);
        up(&mut editor);
        assert!(editor.selection.is_empty());
    }

    #[test]
    fn drag_moves_frame_children_once() {
        let mut editor = demo();
        editor.snap_enabled = false;
        editor.fit_all(SIZE);
        let home_id = named(&editor, "Home").id;
        let title_origin = named(&editor, "Title").xform.origin;
        editor.selection = vec![home_id];
        let start = screen(&editor, Vec2::new(30., 30.));
        let moved = screen(&editor, Vec2::new(80., 60.));
        drag(&mut editor, start, moved);
        let title = named(&editor, "Title");
        assert!((title.xform.origin.x - (title_origin.x + 50.)).abs() < 0.01);
        assert!((title.xform.origin.y - (title_origin.y + 30.)).abs() < 0.01);
    }

    #[test]
    fn resize_corner_clamps_to_minimum_and_keeps_anchor() {
        let mut editor = demo_fit();
        select_named(&mut editor, "Hero");
        let node = named(&editor, "Hero").clone();
        let se = editor.to_screen(node.xform.corners()[2]);
        down(&mut editor, [se.x, se.y]);
        assert!(matches!(editor.drag, Drag::Resize { .. }));
        let past = editor.to_screen(Vec2::new(-5000., -5000.));
        editor.input(motion([past.x, past.y]), SIZE);
        up(&mut editor);
        let after = named(&editor, "Hero");
        assert_eq!(after.xform.size.x, MIN_SIZE);
        assert_eq!(after.xform.origin, node.xform.origin);
    }

    #[test]
    fn rotate_with_shift_snaps_to_fifteen_degrees() {
        let mut editor = demo_fit();
        select_named(&mut editor, "Hero");
        let handle = editor.rotate_handle_screen(named(&editor, "Hero"));
        down(&mut editor, [handle.x, handle.y]);
        assert!(matches!(editor.drag, Drag::Rotate { .. }));
        editor.input(key(Key::LEFT_SHIFT, true), SIZE);
        let center = named(&editor, "Hero").xform.center();
        let target = screen(&editor, Vec2::new(center.x + 100., center.y + 20.));
        editor.input(motion(target), SIZE);
        up(&mut editor);
        editor.input(key(Key::LEFT_SHIFT, false), SIZE);
        let rotation = named(&editor, "Hero").xform.rotation;
        let step = std::f32::consts::PI / 12.;
        let quotient = rotation / step;
        assert!((quotient - quotient.round()).abs() < 1e-3, "{rotation}");
    }

    #[test]
    fn create_drag_and_plain_click_insert_shapes() {
        let mut editor = empty_cam();
        press(&mut editor, Key::R);
        assert_eq!(editor.tool, Tool::Rect);
        drag(&mut editor, [100., 80.], [260., 190.]);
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
        let mut editor = demo();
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
        let mut editor = demo_fit();
        editor.mark_presented(SIZE);
        assert!(!editor.visual_dirty(SIZE));
        at(&mut editor, [123., 456.]);
        editor.input(motion([200., 400.]), SIZE);
        assert!(!editor.visual_dirty(SIZE));
        let home_id = named(&editor, "Home").id;
        editor.selection = vec![home_id];
        assert!(editor.visual_dirty(SIZE));
        press(&mut editor, Key::DELETE);
        assert!(editor.doc.get(home_id).is_none());
        assert!(editor.doc.nodes.iter().all(|n| n.name != "Hero"));
        assert!(editor.selection.is_empty());
    }

    #[test]
    fn escape_cancels_a_move_drag_back_to_its_start() {
        let mut editor = demo_fit();
        select_named(&mut editor, "Hero");
        let origin = named(&editor, "Hero").xform.origin;
        let start = screen(&editor, origin + Vec2::new(20., 20.));
        down(&mut editor, start);
        let moved = screen(&editor, origin + Vec2::new(120., 90.));
        editor.input(motion(moved), SIZE);
        assert_ne!(named(&editor, "Hero").xform.origin, origin);
        press(&mut editor, Key::ESCAPE);
        assert_eq!(named(&editor, "Hero").xform.origin, origin);
        assert!(matches!(editor.drag, Drag::None));
        // Cancelling records no undo entry.
        assert!(editor.undo.is_empty());
    }

    #[test]
    fn middle_button_pan_ends_on_middle_release() {
        let mut editor = demo_fit();
        at(&mut editor, [450., 325.]);
        let canvas_origin = editor.canvas_origin();
        let grabbed = editor.camera.to_world(Vec2::new(450., 325.), canvas_origin);
        editor.input(button(PointerButton::MIDDLE, true), SIZE);
        editor.input(motion([500., 350.]), SIZE);
        // The grabbed document point stays under the pointer.
        let under = editor.camera.to_world(Vec2::new(500., 350.), canvas_origin);
        assert!((under.x - grabbed.x).abs() < 0.01 && (under.y - grabbed.y).abs() < 0.01);
        let moved_origin = editor.camera.origin;
        editor.input(button(PointerButton::MIDDLE, false), SIZE);
        editor.input(motion([650., 450.]), SIZE);
        assert_eq!(editor.camera.origin, moved_origin);
        assert!(matches!(editor.drag, Drag::None));
    }

    #[test]
    fn line_drag_builds_the_node_from_its_endpoints() {
        let mut editor = empty_editor();
        press(&mut editor, Key::L);
        drag(&mut editor, [100., 100.], [500., 100.]);
        let line = &editor.doc.nodes[0];
        assert!(matches!(line.kind, Kind::Line));
        // Screen x is offset by the toolbar width.
        assert_eq!(line.xform.center(), Vec2::new(244., 60.));
        assert_eq!(line.xform.size.x, 400.);
        assert_eq!(line.xform.rotation, 0.);
        press(&mut editor, Key::L);
        drag(&mut editor, [100., 100.], [300., 300.]);
        let diagonal = &editor.doc.nodes[1];
        assert_eq!(diagonal.xform.center(), Vec2::new(144., 160.));
        assert!((diagonal.xform.rotation - std::f32::consts::FRAC_PI_4).abs() < 1e-5);
        assert!((diagonal.xform.size.x - 282.84).abs() < 0.01);
    }

    #[test]
    fn resizing_a_path_scales_its_anchors() {
        let mut editor = demo_fit();
        let blob = blob(&editor);
        let anchors = anchors_of(&blob);
        let first_before = anchors[0].pos;
        let old_size = blob.xform.size;
        editor.selection = vec![blob.id];
        let corner = blob.xform.corners()[2];
        let at_corner = editor.to_screen(corner);
        let target = editor.to_screen(corner + Vec2::new(100., 50.));
        drag(
            &mut editor,
            [at_corner.x, at_corner.y],
            [target.x, target.y],
        );
        let after = editor.doc.get(blob.id).unwrap();
        let anchors = anchors_of(after);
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
        let mut editor = demo();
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
        let mut editor = empty_cam();
        editor.sync_layout([200., 200.]);
        press(&mut editor, Key::P);
        assert_eq!(editor.tool, Tool::Pen);
        let click_world = |editor: &mut Editor, world: Vec2| {
            let point = editor.to_screen(world);
            click(editor, [point.x, point.y]);
        };
        click_world(&mut editor, Vec2::new(100., 100.));
        // Dragging from the second anchor pulls a mirrored handle pair.
        let second = editor.to_screen(Vec2::new(200., 100.));
        let pulled = editor.to_screen(Vec2::new(240., 140.));
        drag(&mut editor, [second.x, second.y], [pulled.x, pulled.y]);
        click_world(&mut editor, Vec2::new(240., 220.));
        // Pressing near the first anchor closes with three anchors.
        click_world(&mut editor, Vec2::new(100., 100.));
        let path = editor
            .doc
            .nodes
            .iter()
            .find(|node| matches!(node.kind, Kind::Path { .. }))
            .expect("finished path node");
        let anchors = anchors_of(path);
        assert_eq!(anchors.len(), 3);
        assert!(matches!(path.kind, Kind::Path { closed: true, .. }));
        let pulled_anchor = &anchors[1];
        let out = pulled_anchor.out_handle.expect("dragged handle");
        let inn = pulled_anchor.in_handle.expect("mirrored handle");
        assert!((out.x - (inn.x)).abs() > 1. || (out.y - inn.y).abs() > 1.);
        assert!(editor.pen.is_none());
    }

    #[test]
    fn pen_anchor_drag_moves_only_that_anchor() {
        let mut editor = demo_fit();
        press(&mut editor, Key::P);
        let blob = blob(&editor);
        let anchors = anchors_of(&blob);
        let first = anchors[0].pos;
        let second_before = anchors[1].pos;
        let at_first = editor.to_screen(blob.xform.to_world(first));
        down(&mut editor, [at_first.x, at_first.y]);
        assert!(matches!(editor.drag, Drag::PenAnchor { .. }));
        let moved = editor.to_screen(blob.xform.to_world(first + Vec2::new(30., 10.)));
        editor.input(motion([moved.x, moved.y]), SIZE);
        up(&mut editor);
        let after = editor.doc.get(blob.id).unwrap().clone();
        let anchors = anchors_of(&after);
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
        let mut editor = empty_editor();
        press(&mut editor, Key::T);
        click(&mut editor, [200., 200.]);
        assert!(editor.text_edit.is_some());
        type_text(&mut editor, SIZE, "hi");
        let id = editor.text_edit.as_ref().unwrap().id;
        assert_eq!(text_content(&editor, id), "hi");
        press(&mut editor, Key::BACKSPACE);
        assert_eq!(text_content(&editor, id), "h");
        editor.input(InputEvent::Text('!'), SIZE);
        assert_eq!(text_content(&editor, id), "h!");
        // Shift+left selects "!", typing replaces it.
        editor.input(key(Key::LEFT_SHIFT, true), SIZE);
        press(&mut editor, Key::LEFT);
        editor.input(key(Key::LEFT_SHIFT, false), SIZE);
        editor.input(InputEvent::Text('?'), SIZE);
        assert_eq!(text_content(&editor, id), "h?");
        press(&mut editor, Key::ENTER);
        editor.input(InputEvent::Text('x'), SIZE);
        assert_eq!(text_content(&editor, id), "h?\nx");
        press(&mut editor, Key::ESCAPE);
        assert!(editor.text_edit.is_none());
        assert_eq!(editor.selection, vec![id]);
        // Undo returns to the pre-edit empty content document state.
        editor.undo();
        assert_eq!(text_content(&editor, id), "");
    }

    #[test]
    fn group_ungroup_align_and_distribute_keep_order() {
        let mut doc = Document::empty("t");
        let a = add(&mut doc, None, "a", Kind::Rect, [0., 0.], [50., 40.]);
        let b = add(&mut doc, None, "b", Kind::Rect, [100., 10.], [50., 40.]);
        let c = add(&mut doc, None, "c", Kind::Rect, [300., 20.], [50., 40.]);
        for id in [a, b, c] {
            doc.get_mut(id).unwrap().fill = Some([255, 255, 255, 255]);
        }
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
        let a = add(&mut doc, None, "a", Kind::Rect, [0., 0.], [10., 10.]);
        let b = add(&mut doc, None, "b", Kind::Rect, [20., 0.], [10., 10.]);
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
    fn frame_at_skips_frames_in_locked_subtrees() {
        let mut doc = Document::empty("t");
        let free = add(&mut doc, None, "free", Kind::Frame, [0., 0.], [400., 400.]);
        let group = add(&mut doc, None, "group", Kind::Group, [0., 0.], [300., 300.]);
        let _inner = add(
            &mut doc,
            Some(group),
            "inner",
            Kind::Frame,
            [50., 50.],
            [200., 200.],
        );
        let mut editor = Editor::new(doc);
        editor.doc.get_mut(group).unwrap().locked = true;
        editor.doc.touch();
        // The locked group's frame is frontmost, but automatic
        // parenting falls through to the eligible frame behind.
        assert_eq!(editor.frame_at(Vec2::new(100., 100.)), Some(free));
    }

    #[test]
    fn moving_a_group_member_refits_group_bounds() {
        let mut doc = Document::empty("t");
        let a = add(&mut doc, None, "a", Kind::Rect, [100., 100.], [50., 50.]);
        let b = add(&mut doc, None, "b", Kind::Rect, [200., 100.], [50., 50.]);
        let mut editor = Editor::new(doc);
        editor.selection = vec![a, b];
        editor.group_selection();
        let group_id = editor.selection[0];
        // Member selected on its own, moved 200 units right: the
        // group box must follow instead of staying at 250.
        editor.selection = vec![b];
        for _ in 0..200 {
            press(&mut editor, Key::RIGHT);
        }
        let group = editor.doc.get(group_id).unwrap();
        let child = editor.doc.get(b).unwrap();
        assert_eq!(
            group.xform.origin.x + group.xform.size.x,
            child.xform.origin.x + child.xform.size.x
        );
        assert_eq!(group.xform.origin.x, 100.);
    }

    #[test]
    fn marquee_selects_group_root_for_copy_and_delete() {
        let mut doc = Document::empty("t");
        let a = add(&mut doc, None, "a", Kind::Rect, [100., 100.], [40., 40.]);
        let b = add(&mut doc, None, "b", Kind::Rect, [160., 100.], [40., 40.]);
        let mut editor = Editor::new(doc);
        editor.selection = vec![a, b];
        editor.group_selection();
        let group_id = editor.selection[0];
        editor.fit_all(SIZE);
        editor.finish_marquee(Vec2::new(90., 90.), Vec2::new(210., 150.), false);
        assert_eq!(editor.selection, [group_id]);
        editor.copy_selection();
        editor.paste();
        assert_eq!(
            editor
                .doc
                .nodes
                .iter()
                .filter(|node| matches!(node.kind, Kind::Group))
                .count(),
            2,
            "paste must keep the grouping"
        );
    }

    #[test]
    fn locked_group_child_hit_cannot_drag_the_group() {
        let mut doc = Document::empty("t");
        let under = add(&mut doc, None, "under", Kind::Rect, [90., 90.], [140., 80.]);
        let a = add(&mut doc, None, "a", Kind::Rect, [100., 100.], [40., 40.]);
        let b = add(&mut doc, None, "b", Kind::Rect, [160., 100.], [40., 40.]);
        let mut editor = Editor::new(doc);
        editor.selection = vec![a, b];
        editor.group_selection();
        let group_id = editor.selection[0];
        let group_origin = editor.doc.get(group_id).unwrap().xform.origin;
        editor.doc.get_mut(group_id).unwrap().locked = true;
        editor.doc.touch();
        editor.fit_all(SIZE);
        // World (120, 120) is inside the unlocked first child of
        // the locked group and inside the editable shape behind
        // it: the hit falls through the locked subtree to that
        // shape, and dragging moves it, never the locked group.
        assert_eq!(editor.hit_node(Vec2::new(120., 120.)), Some(under));
        let start = screen(&editor, Vec2::new(120., 120.));
        let moved = screen(&editor, Vec2::new(150., 120.));
        at(&mut editor, start);
        editor.input(button(PointerButton::LEFT, true), SIZE);
        editor.input(motion(moved), SIZE);
        editor.input(button(PointerButton::LEFT, false), SIZE);
        assert_eq!(editor.doc.get(group_id).unwrap().xform.origin, group_origin);
    }

    #[test]
    fn transform_handles_reject_locked_nodes_and_descendants() {
        let mut doc = Document::empty("t");
        let group = add(&mut doc, None, "group", Kind::Group, [0., 0.], [300., 300.]);
        let child = add(
            &mut doc,
            Some(group),
            "child",
            Kind::Rect,
            [100., 100.],
            [100., 100.],
        );
        let mut editor = Editor::new(doc);
        editor.fit_all(SIZE);
        editor.selection = vec![child];
        let se = editor.to_screen(Vec2::new(200., 200.));
        let rotate = editor.rotate_handle_screen(editor.single().unwrap());
        assert!(editor.handle_at(se).is_some());
        assert!(editor.handle_at(rotate).is_some());
        // Locked ancestor: neither resize nor rotate handle hits.
        editor.doc.get_mut(group).unwrap().locked = true;
        editor.doc.touch();
        assert!(editor.handle_at(se).is_none());
        assert!(editor.handle_at(rotate).is_none());
        // The node's own lock rejects them too.
        editor.doc.get_mut(group).unwrap().locked = false;
        editor.doc.get_mut(child).unwrap().locked = true;
        editor.doc.touch();
        assert!(editor.handle_at(se).is_none());
        assert!(editor.handle_at(rotate).is_none());
    }

    #[test]
    fn keyboard_edits_skip_layer_selected_locked_nodes() {
        let mut doc = Document::empty("t");
        let locked = add(
            &mut doc,
            None,
            "locked",
            Kind::Rect,
            [100., 100.],
            [40., 40.],
        );
        let free = add(&mut doc, None, "free", Kind::Rect, [200., 100.], [40., 40.]);
        let mut editor = Editor::new(doc);
        editor.doc.get_mut(locked).unwrap().locked = true;
        editor.doc.touch();
        editor.fit_all(SIZE);
        // Selected through the Layers panel: arrows and Delete
        // must not move or remove the locked node.
        editor.selection = vec![locked];
        // Inspector edits are locked out too: fields do not
        // start, a stale field commit writes nothing, and
        // direct node edits are refused.
        assert!(!editor.field_applicable(FieldId::W));
        editor.focus = Focus::Field(FieldId::W);
        editor.edit_buffer = "130".to_string();
        assert!(editor.commit_field());
        assert_eq!(editor.doc.get(locked).unwrap().xform.size.x, 40.);
        editor.edit_node(locked, |node| node.opacity = 7);
        assert_eq!(editor.doc.get(locked).unwrap().opacity, 255);
        press(&mut editor, Key::RIGHT);
        assert_eq!(editor.doc.get(locked).unwrap().xform.origin.x, 100.);
        press(&mut editor, Key::DELETE);
        assert!(editor.doc.get(locked).is_some());
        // Mixed selection: only the unlocked node moves and is
        // deleted; the locked one stays selected.
        editor.selection = vec![locked, free];
        press(&mut editor, Key::RIGHT);
        assert_eq!(editor.doc.get(locked).unwrap().xform.origin.x, 100.);
        assert_eq!(editor.doc.get(free).unwrap().xform.origin.x, 201.);
        press(&mut editor, Key::DELETE);
        assert!(editor.doc.get(free).is_none());
        assert_eq!(editor.selection, [locked]);
    }

    #[test]
    fn ungroup_preserves_inherited_visibility() {
        let mut doc = Document::empty("t");
        let outer = add(&mut doc, None, "outer", Kind::Group, [0., 0.], [200., 200.]);
        let inner = add(
            &mut doc,
            Some(outer),
            "inner",
            Kind::Group,
            [0., 0.],
            [100., 100.],
        );
        let leaf = add(
            &mut doc,
            Some(inner),
            "leaf",
            Kind::Rect,
            [0., 0.],
            [50., 50.],
        );
        let mut editor = Editor::new(doc);
        editor.doc.get_mut(outer).unwrap().visible = false;
        editor.doc.touch();
        editor.selection = vec![outer, inner];
        editor.ungroup_selection();
        assert_eq!(editor.selection, [leaf]);
        assert!(
            !editor.doc.get(leaf).unwrap().visible,
            "dissolving hidden ancestors must keep the child hidden"
        );
    }

    #[test]
    fn pen_picking_skips_paths_under_locked_ancestors() {
        let mut doc = Document::empty("t");
        let group = add(&mut doc, None, "group", Kind::Group, [0., 0.], [300., 300.]);
        let path_kind = Kind::Path {
            anchors: vec![
                Anchor::plain(Vec2::new(100., 100.)),
                Anchor::plain(Vec2::new(200., 100.)),
            ],
            closed: false,
        };
        add(
            &mut doc,
            Some(group),
            "path",
            path_kind,
            [0., 0.],
            [300., 300.],
        );
        let mut editor = Editor::new(doc);
        editor.fit_all(SIZE);
        let at = editor.to_screen(Vec2::new(100., 100.));
        assert!(editor.pen_hit_at(at).is_some());
        editor.doc.get_mut(group).unwrap().locked = true;
        editor.doc.touch();
        assert!(editor.pen_hit_at(at).is_none());
    }

    #[test]
    fn select_all_and_marquee_skip_locked_subtrees() {
        let mut doc = Document::empty("t");
        let a = add(&mut doc, None, "a", Kind::Rect, [100., 100.], [40., 40.]);
        let b = add(&mut doc, None, "b", Kind::Rect, [160., 100.], [40., 40.]);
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
        let mut editor = demo_fit();
        let hero_id = select_named(&mut editor, "Hero");
        editor.duplicate_selection();
        assert_eq!(editor.selection.len(), 1);
        let copy_id = editor.selection[0];
        assert_ne!(copy_id, hero_id);
        assert_eq!(
            editor.doc.get(copy_id).unwrap().xform.origin,
            named(&editor, "Hero").xform.origin + Vec2::new(16., 16.)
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
        let mut editor = demo();
        select_named(&mut editor, "Hero");
        let origin = named(&editor, "Hero").xform.origin;
        press(&mut editor, Key::RIGHT);
        assert_ne!(named(&editor, "Hero").xform.origin, origin);
        ctrl_press(&mut editor, Key::Z);
        assert_eq!(named(&editor, "Hero").xform.origin, origin);
        ctrl_press(&mut editor, Key::Y);
        assert_ne!(named(&editor, "Hero").xform.origin, origin);
        ctrl_press(&mut editor, Key::Z);
        assert_eq!(named(&editor, "Hero").xform.origin, origin);
    }

    #[test]
    fn move_drag_snaps_to_the_grid_with_a_guide() {
        let (mut editor, id) = box_editor();
        let start = editor.to_screen(Vec2::new(20., 20.));
        down(&mut editor, [start.x, start.y]);
        // A first motion snaps the left edge to 64; the next must
        // reconstruct drag-start bounds, not compound that snap.
        let first = editor.to_screen(Vec2::new(77., 20.));
        editor.input(motion([first.x, first.y]), SIZE);
        assert!((editor.doc.get(id).unwrap().xform.origin.x - 64.).abs() < 0.01);
        // Aim the left edge at 47, just beside the 48 grid line.
        let target = editor.to_screen(Vec2::new(57., 20.));
        editor.input(motion([target.x, target.y]), SIZE);
        let origin = editor.doc.get(id).unwrap().xform.origin;
        assert!((origin.x - 48.).abs() < 0.01, "origin {origin:?}");
        assert!(editor.snap_guides.contains(&(true, 48.)));
        up(&mut editor);
    }

    const SIZE2: [f32; 2] = [1440., 900.];

    fn tap_rect(editor: &mut Editor, size: [f32; 2], rect: risco::Rect) {
        let center = layout::rect_center(rect);
        let center = [center.x, center.y];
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
        let (mut editor, hero_id) = hero_fit2();
        let layout_now = crate::layout::compute(SIZE2);
        let field = layout_now.inspector_field_rect(FieldId::X).unwrap();
        tap_rect(&mut editor, SIZE2, field);
        assert_eq!(editor.focus, Focus::Field(FieldId::X));
        assert_eq!(editor.edit_buffer, "64");
        type_text(&mut editor, SIZE2, "abc");
        tap_key(&mut editor, SIZE2, Key::ENTER);
        assert_eq!(editor.focus, Focus::Field(FieldId::X));
        assert!(editor.field_error);
        for _ in 0..5 {
            tap_key(&mut editor, SIZE2, Key::BACKSPACE);
        }
        type_text(&mut editor, SIZE2, "120");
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

    #[test]
    fn field_typing_inserts_at_the_caret_instead_of_replacing() {
        let (mut editor, _) = hero_fit2();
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
        let (mut editor, _) = hero_fit2();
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
        editor.input(key(Key::LEFT_SHIFT, true), SIZE2);
        tap_key(&mut editor, SIZE2, Key::HOME);
        editor.input(key(Key::LEFT_SHIFT, false), SIZE2);
        tap_key(&mut editor, SIZE2, Key::BACKSPACE);
        assert_eq!(editor.edit_buffer, "7");
        tap_key(&mut editor, SIZE2, Key::ESCAPE);
    }

    #[test]
    fn field_word_jump_and_ctrl_z_edit_the_buffer() {
        let mut editor = demo_fit2();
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
        let (mut editor, _) = hero_fit2();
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
        type_text(&mut editor, SIZE, "hello world");
        tap_key(&mut editor, SIZE, Key::HOME);
        editor.input(key(Key::LEFT_CONTROL, true), SIZE);
        tap_key(&mut editor, SIZE, Key::RIGHT);
        editor.input(key(Key::LEFT_CONTROL, false), SIZE);
        editor.input(InputEvent::Text('X'), SIZE);
        assert_eq!(text_content(&editor, id), "hello Xworld");
        // Double-clicking a word selects it for replacement.
        let origin = editor.doc.get(id).unwrap().xform.origin;
        let at_world = screen(&editor, origin + Vec2::new(3., 3.));
        click(&mut editor, at_world);
        click(&mut editor, at_world);
        editor.input(InputEvent::Text('Y'), SIZE);
        assert_eq!(text_content(&editor, id), "Y Xworld");
        press(&mut editor, Key::ESCAPE);
    }

    #[test]
    fn hover_cursor_matches_the_region_under_the_pointer() {
        let (mut editor, _) = hero_fit2();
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

    fn center(rect: risco::Rect) -> [f32; 2] {
        [
            rect.origin.x + rect.size.width * 0.5,
            rect.origin.y + rect.size.height * 0.5,
        ]
    }

    #[test]
    fn tooltip_waits_for_the_delay_then_shows_and_hides() {
        let (mut editor, _) = hero_fit2();
        let layout_now = crate::layout::compute(SIZE2);
        let rect = layout_now.tool_button_rect(Tool::Pen).unwrap();
        let start = std::time::Instant::now();
        editor.pointer = Vec2::new(center(rect)[0], center(rect)[1]);
        editor.update_tooltip(layout_now, start);
        assert!(editor.shown_tooltip(SIZE2).is_none(), "pending, not shown");
        editor.tooltip_tick(start + std::time::Duration::from_millis(499));
        assert!(editor.shown_tooltip(SIZE2).is_none(), "delay not met");
        editor.tooltip_tick(start + TOOLTIP_DELAY);
        let (text, anchor) = editor.shown_tooltip(SIZE2).expect("shown after delay");
        assert_eq!(text, "Pen (P)");
        assert_eq!(anchor, rect);
        // Jitter inside the same control keeps it shown.
        editor.pointer = editor.pointer + Vec2::new(3., 3.);
        editor.update_tooltip(layout_now, start + TOOLTIP_DELAY);
        assert!(editor.shown_tooltip(SIZE2).is_some());
        // Moving to the adjacent tool swaps content after only
        // the warm delay.
        let next = layout_now.tool_button_rect(Tool::Text).unwrap();
        editor.pointer = Vec2::new(center(next)[0], center(next)[1]);
        let moved = start + TOOLTIP_DELAY;
        editor.update_tooltip(layout_now, moved);
        assert!(
            editor.shown_tooltip(SIZE2).is_none(),
            "swapping hides first"
        );
        editor.tooltip_tick(moved + TOOLTIP_WARM_DELAY);
        assert_eq!(editor.shown_tooltip(SIZE2).unwrap().0, "Text (T)");
        // Click hides; scroll hides; leaving hides.
        editor.input(button(PointerButton::LEFT, true), SIZE2);
        assert!(editor.shown_tooltip(SIZE2).is_none(), "click hides");
        editor.input(button(PointerButton::LEFT, false), SIZE2);
        editor.pointer = Vec2::new(center(rect)[0], center(rect)[1]);
        editor.update_tooltip(layout_now, std::time::Instant::now());
        editor.tooltip_tick(std::time::Instant::now() + TOOLTIP_DELAY);
        assert!(editor.shown_tooltip(SIZE2).is_some());
        editor.input(axis(PointerAxis::VERTICAL, 30.), SIZE2);
        assert!(editor.shown_tooltip(SIZE2).is_none(), "scroll hides");
        editor.update_tooltip(layout_now, std::time::Instant::now());
        editor.tooltip_tick(std::time::Instant::now() + TOOLTIP_DELAY);
        assert!(editor.shown_tooltip(SIZE2).is_some());
        editor.input(InputEvent::PointerLeave, SIZE2);
        assert!(editor.shown_tooltip(SIZE2).is_none(), "leave hides");
        assert!(editor.tooltip_deadline().is_none(), "idle has no wakeup");
    }

    #[test]
    fn tooltip_never_shows_while_editing_or_dragging() {
        let (mut editor, _) = hero_fit2();
        let layout_now = crate::layout::compute(SIZE2);
        let field = layout_now.inspector_field_rect(FieldId::X).unwrap();
        editor.input(enter(center(field)), SIZE2);
        editor.tooltip_tick(std::time::Instant::now() + TOOLTIP_DELAY);
        assert_eq!(editor.shown_tooltip(SIZE2).unwrap().0, "X position");
        // Clicking into the field starts editing: tooltip gone
        // and hover inside the field does not bring it back.
        editor.input(button(PointerButton::LEFT, true), SIZE2);
        editor.input(button(PointerButton::LEFT, false), SIZE2);
        assert_eq!(editor.focus, Focus::Field(FieldId::X));
        editor.input(motion(center(field)), SIZE2);
        editor.tooltip_tick(std::time::Instant::now() + TOOLTIP_DELAY);
        assert!(editor.shown_tooltip(SIZE2).is_none());
        assert!(editor.tooltip_deadline().is_none());
    }

    #[test]
    fn every_chrome_control_has_a_tooltip() {
        let (mut editor, _) = hero_fit2();
        let layout_now = crate::layout::compute(SIZE2);
        let check = |editor: &mut Editor, rect: risco::Rect, what: &str| {
            editor.pointer = Vec2::new(center(rect)[0], center(rect)[1]);
            let (target, _) = editor
                .tooltip_target_at(layout_now)
                .unwrap_or_else(|| panic!("no tooltip target for {what}"));
            assert!(!editor.tooltip_text(target).is_empty(), "{what}");
        };
        for tool in Tool::ORDER {
            check(
                &mut editor,
                layout_now.tool_button_rect(tool).unwrap(),
                "tool",
            );
        }
        for button in TopButton::ORDER {
            check(
                &mut editor,
                layout_now.top_button_rect(button),
                "top button",
            );
        }
        check(&mut editor, layout_now.doc_name_rect(), "doc name");
        for field in FieldId::ORDER {
            if let Some(rect) = editor.field_rect(field, layout_now) {
                check(&mut editor, rect, "field");
            }
        }
        for kind in [SliderKind::Opacity, SliderKind::Radius] {
            check(
                &mut editor,
                layout_now.inspector_slider_rect(kind).unwrap(),
                "slider",
            );
        }
        for button in INSPECTOR_BUTTONS {
            check(
                &mut editor,
                layout_now.inspector_button_rect(button).unwrap(),
                "inspector button",
            );
        }
        for fill in [true, false] {
            check(
                &mut editor,
                layout_now.preview_rect(fill).unwrap(),
                "preview",
            );
            for index in 0..SWATCHES.len() {
                check(
                    &mut editor,
                    layout_now.swatch_rect(fill, index).unwrap(),
                    "swatch",
                );
            }
        }
        let eye = layout_now.layer_eye_rect(0).unwrap();
        check(&mut editor, eye, "layer eye");
        let row = layout_now.layer_row_rect(0).unwrap();
        let name_point = [row.origin.x + row.size.width - 20., center(row)[1]];
        editor.pointer = Vec2::new(name_point[0], name_point[1]);
        let (target, _) = editor.tooltip_target_at(layout_now).expect("layer row");
        assert!(matches!(target, TooltipTarget::LayerRow(_)));
        assert!(editor.tooltip_text(target).contains('('));
        // Shortcut copy spot checks.
        assert_eq!(
            editor.tooltip_text(TooltipTarget::Top(TopButton::Save)),
            "Save (Ctrl+S)"
        );
        assert_eq!(
            editor.tooltip_text(TooltipTarget::Inspector(InspectorButton::Duplicate)),
            "Duplicate (Ctrl+D)"
        );
    }

    #[test]
    fn typing_in_a_field_never_fires_tool_shortcuts() {
        let (mut editor, _) = hero_fit2();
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
    fn ctrl_z_undoes_while_editing_canvas_text() {
        let mut editor = Editor::new(Document::empty("t"));
        press(&mut editor, Key::T);
        click(&mut editor, [200., 200.]);
        type_text(&mut editor, SIZE, "hi");
        let id = editor.text_edit.as_ref().unwrap().id;
        ctrl_tap(&mut editor, SIZE, Key::Z);
        // Like the toolbar Undo: the pending edit is recorded,
        // then history reverts it.
        assert!(editor.text_edit.is_none());
        assert_eq!(text_content(&editor, id), "");
        ctrl_tap(&mut editor, SIZE, Key::Y);
        assert_eq!(text_content(&editor, id), "hi");
    }

    #[test]
    fn layers_panel_selects_toggles_eye_and_scrolls() {
        let mut editor = demo_fit2();
        let layout_now = crate::layout::compute(SIZE2);
        let total = editor.doc.nodes.len();
        let hero_id = named(&editor, "Hero").id;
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
        let (mut editor, hero_id) = hero_fit2();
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
        let mut editor = demo_fit2();
        let hero_id = named(&editor, "Hero").id;
        let sun_id = named(&editor, "Sun").id;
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
    fn undo_restores_a_fresh_version_so_the_frame_stays_dirty() {
        let mut editor = demo_fit();
        select_named(&mut editor, "Hero");
        press(&mut editor, Key::RIGHT);
        editor.mark_presented(SIZE);
        assert!(!editor.visual_dirty(SIZE));
        ctrl_press(&mut editor, Key::Z);
        press(&mut editor, Key::RIGHT);
        assert!(editor.visual_dirty(SIZE));
    }

    #[test]
    fn pen_anchor_drag_refits_bounds_and_stays_hit_testable() {
        let mut editor = demo_fit();
        press(&mut editor, Key::P);
        let blob = blob(&editor);
        let anchors = anchors_of(&blob);
        let first_world = blob.xform.to_world(anchors[0].pos);
        let at_first = editor.to_screen(first_world);
        down(&mut editor, [at_first.x, at_first.y]);
        let target_world = first_world + Vec2::new(-160., -90.);
        let moved = editor.to_screen(target_world);
        editor.input(motion([moved.x, moved.y]), SIZE);
        up(&mut editor);
        let after = editor.doc.get(blob.id).unwrap().clone();
        let anchors = anchors_of(&after);
        let landed = after.xform.to_world(anchors[0].pos);
        assert!((landed.x - target_world.x).abs() < 0.01);
        assert!((landed.y - target_world.y).abs() < 0.01);
        assert_eq!(editor.hit_node(target_world), Some(blob.id));
    }

    #[test]
    fn cursor_navigation_never_resizes_the_text_box() {
        let mut editor = demo();
        let title_id = named(&editor, "Title").id;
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
        let mut editor = demo();
        let title_id = named(&editor, "Title").id;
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
        assert_eq!(line_cursor("abcd\nx\nyz", 3, 3, true), 6);
        assert_eq!(line_cursor("abcd\nxy\nyz", 3, 3, true), 7);
        // Word runs: boundaries skip separators, a double-click
        // range is the run under the caret, word or separator.
        for (at, prev, next, range) in [
            (0, 0, 6, (0, 5)),
            (5, 0, 6, (5, 6)),
            (6, 0, 11, (6, 11)),
            (8, 6, 11, (6, 11)),
            (11, 6, 11, (6, 11)),
        ] {
            assert_eq!(prev_word_boundary("hello world", at), prev, "at {at}");
            assert_eq!(next_word_boundary("hello world", at), next, "at {at}");
            assert_eq!(word_range_at("hello world", at), range, "at {at}");
        }
    }

    #[test]
    fn committed_newlines_do_not_double_insert() {
        let mut editor = empty_editor();
        press(&mut editor, Key::T);
        click(&mut editor, [200., 200.]);
        // IME multiline commit: no Enter key, breaks are text.
        for ch in ['a', '\n', 'b', '\r', '\n', 'c'] {
            editor.input(InputEvent::Text(ch), SIZE);
        }
        let id = editor.text_edit.as_ref().unwrap().id;
        assert_eq!(text_content(&editor, id), "a\nb\nc");
        // Enter key plus its committed scalar inserts one break.
        press(&mut editor, Key::ENTER);
        editor.input(InputEvent::Text('\n'), SIZE);
        assert_eq!(text_content(&editor, id), "a\nb\nc\n");
    }

    #[test]
    fn altgr_types_text_instead_of_ctrl_shortcuts() {
        let mut editor = empty_editor();
        press(&mut editor, Key::T);
        click(&mut editor, [200., 200.]);
        type_text(&mut editor, SIZE, "hi");
        // Windows AltGr: Left Ctrl + Right Alt + A types ą; it
        // must not select all and replace the content.
        for (key, pressed) in [
            (Key::LEFT_CONTROL, true),
            (Key::RIGHT_ALT, true),
            (Key::A, true),
            (Key::A, false),
            (Key::RIGHT_ALT, false),
            (Key::LEFT_CONTROL, false),
        ] {
            editor.input(InputEvent::Key { key, pressed }, SIZE);
        }
        editor.input(InputEvent::Text('ą'), SIZE);
        let id = editor.text_edit.as_ref().unwrap().id;
        assert_eq!(text_content(&editor, id), "hią");
    }

    #[test]
    fn clipboard_preserves_document_order_not_selection_order() {
        let mut editor = demo();
        let hero_id = named(&editor, "Hero").id;
        let sun_id = named(&editor, "Sun").id;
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
        let mut editor = empty_editor();
        let layout_now = crate::layout::compute(SIZE);
        let rect = layout_now.tool_button_rect(Tool::Ellipse).unwrap();
        let center = [rect.origin.x + 20., rect.origin.y + 20.];
        click(&mut editor, center);
        assert_eq!(editor.tool, Tool::Ellipse);
        assert!(editor.doc.nodes.is_empty());
    }

    #[test]
    fn square_create_keeps_the_start_corner_fixed() {
        let mut editor = empty_editor();
        editor.sync_layout(SIZE);
        press(&mut editor, Key::R);
        editor.input(key(Key::LEFT_SHIFT, true), SIZE);
        let start = editor.to_screen(Vec2::new(100., 100.));
        let cur = editor.to_screen(Vec2::new(50., 20.));
        drag(&mut editor, [start.x, start.y], [cur.x, cur.y]);
        editor.input(key(Key::LEFT_SHIFT, false), SIZE);
        let node = &editor.doc.nodes[0];
        assert_eq!(node.xform.size, Vec2::new(80., 80.));
        assert_eq!(node.xform.origin, Vec2::new(20., 20.));
    }

    #[test]
    fn escape_restores_path_anchors_after_resize() {
        let mut editor = demo_fit();
        let blob = blob(&editor);
        editor.selection = vec![blob.id];
        let corner = editor.to_screen(blob.xform.corners()[2]);
        down(&mut editor, [corner.x, corner.y]);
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
        let id = add(&mut doc, None, "rule", Kind::Line, [100., 260.], [400., 4.]);
        doc.get_mut(id).unwrap().stroke = Some(Stroke {
            color: [255, 255, 255, 255],
            width: 4.,
        });
        let mut editor = Editor::new(doc);
        editor.camera = Camera2 {
            origin: Vec2::new(0., 0.),
            zoom: 0.5,
        };
        assert_eq!(editor.hit_node(Vec2::new(200., 255.)), Some(id));
    }

    #[test]
    fn pen_anchor_drag_beyond_bounds_tracks_the_pointer_and_cancels_clean() {
        let mut editor = demo_fit();
        press(&mut editor, Key::P);
        let blob = blob(&editor);
        let anchors = anchors_of(&blob);
        let first_world = blob.xform.to_world(anchors[0].pos);
        let at_first = editor.to_screen(first_world);
        down(&mut editor, [at_first.x, at_first.y]);
        assert!(matches!(editor.drag, Drag::PenAnchor { .. }));
        // Two motions past the original bounds: refit rebases anchors
        // after the first, the second must not drift.
        for step in [Vec2::new(-80., 0.), Vec2::new(-160., 0.)] {
            let target = editor.to_screen(first_world + step);
            editor.input(motion([target.x, target.y]), SIZE);
            let node = editor.doc.get(blob.id).unwrap();
            let anchors = anchors_of(node);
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
        let mut editor = empty_editor();
        press(&mut editor, Key::T);
        click(&mut editor, [200., 200.]);
        type_text(&mut editor, SIZE, "hello");
        ctrl_press(&mut editor, Key::A);
        press(&mut editor, Key::ENTER);
        let id = editor.text_edit.as_ref().unwrap().id;
        assert_eq!(text_content(&editor, id), "\n");
    }

    #[test]
    fn step_selection_moves_sibling_runs_together() {
        let mut doc = Document::empty("t");
        let ids = ["a", "b", "c", "d"]
            .map(|name| add(&mut doc, None, name, Kind::Rect, [0., 0.], [10., 10.]));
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
        let mut editor = demo();
        let loose = named(&editor, "Loose").id;
        editor.selection = vec![loose];
        editor.step_selection(false);
        let board_at = editor.doc.index(named(&editor, "Board").id).unwrap();
        assert_eq!(editor.doc.index(loose).unwrap() + 1, board_at);
        assert_eq!(editor.doc.nodes[board_at + 1].name, "Hexagon");
        assert_eq!(editor.doc.nodes[board_at + 3].name, "Photo");
        editor.step_selection(true);
        let board_at = editor.doc.index(named(&editor, "Board").id).unwrap();
        assert_eq!(editor.doc.nodes[board_at + 4].name, "Loose");
    }

    #[test]
    fn hand_pan_follows_the_pointer_and_right_button_never_pans() {
        let mut editor = empty_editor();
        press(&mut editor, Key::H);
        at(&mut editor, [100., 100.]);
        editor.input(button(PointerButton::RIGHT, true), SIZE);
        assert!(matches!(editor.drag, Drag::None));
        editor.input(button(PointerButton::LEFT, true), SIZE);
        editor.input(motion([150., 130.]), SIZE);
        assert_eq!(editor.camera.origin, Vec2::new(-50., -30.));
        up(&mut editor);
        assert!(matches!(editor.drag, Drag::None));
    }

    #[test]
    fn presented_snapshot_reuses_its_selection_storage() {
        let mut editor = demo();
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
        let mut editor = demo();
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
        let (mut editor, hero_id) = hero_fit2();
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
        let mut editor = demo_fit();
        let title_id = named(&editor, "Title").id;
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
        let mut editor = demo();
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
        let frame_id = add(&mut doc, None, "frame", Kind::Frame, [0., 0.], [200., 200.]);
        let curve = Kind::Path {
            anchors: vec![
                Anchor::plain(Vec2::new(10., 0.)),
                Anchor::plain(Vec2::new(90., 10.)),
            ],
            closed: false,
        };
        let path_id = add(
            &mut doc,
            Some(frame_id),
            "curve",
            curve,
            [50., 95.],
            [100., 10.],
        );
        doc.get_mut(path_id).unwrap().xform.rotation = std::f32::consts::FRAC_PI_2;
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
        let anchors = anchors_of(node);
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
        let frame_id = add(&mut doc, None, "frame", Kind::Frame, [0., 0.], [200., 200.]);
        doc.get_mut(frame_id).unwrap().visible = false;
        add(
            &mut doc,
            Some(frame_id),
            "child",
            Kind::Rect,
            [10., 10.],
            [50., 50.],
        );
        let loose_id = add(&mut doc, None, "loose", Kind::Rect, [300., 10.], [50., 50.]);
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
        let outer = add(&mut doc, None, "outer", Kind::Group, [0., 0.], [200., 200.]);
        let inner = add(
            &mut doc,
            Some(outer),
            "inner",
            Kind::Group,
            [0., 0.],
            [100., 100.],
        );
        let leaves: Vec<NodeId> = (0..2)
            .map(|at| {
                add(
                    &mut doc,
                    Some(inner),
                    "leaf",
                    Kind::Rect,
                    [at as f32 * 60., 0.],
                    [50., 50.],
                )
            })
            .collect();
        let mut editor = Editor::new(doc);
        editor.selection = vec![outer, inner];
        editor.ungroup_selection();
        assert_eq!(editor.selection, leaves);
        assert!(editor.doc.get(outer).is_none() && editor.doc.get(inner).is_none());
    }

    #[test]
    fn duplicate_and_paste_preflight_id_capacity() {
        let mut editor = demo();
        let hero = named(&editor, "Hero").id;
        let badge = named(&editor, "Sun").id;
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
        let frame_id = add(&mut doc, None, "frame", Kind::Frame, [0., 0.], [200., 200.]);
        let child_id = add(
            &mut doc,
            Some(frame_id),
            "child",
            Kind::Rect,
            [50., 0.],
            [100., 200.],
        );
        doc.get_mut(child_id).unwrap().xform.rotation = std::f32::consts::FRAC_PI_4;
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
        let mut editor = demo();
        editor.layer_scroll = 5;
        let layout_now = layout::compute([1600., 1400.]);
        editor.ensure_layer_visible(layout_now);
        assert_eq!(editor.layer_scroll, 0);
    }

    #[test]
    fn empty_click_in_an_ellipse_corner_clears_instead_of_selecting() {
        let mut doc = Document::empty("t");
        let id = add(
            &mut doc,
            None,
            "ellipse",
            Kind::Ellipse,
            [100., 100.],
            [100., 100.],
        );
        let mut editor = Editor::new(doc);
        editor.fit_all(SIZE);
        editor.selection = vec![id];
        let corner = screen(&editor, Vec2::new(102., 102.));
        click(&mut editor, corner);
        assert!(editor.selection.is_empty(), "{:?}", editor.selection);
        // A real marquee drag over the same corner still selects.
        let far = screen(&editor, Vec2::new(160., 160.));
        drag(&mut editor, corner, far);
        assert_eq!(editor.selection, [id]);
    }

    #[test]
    fn container_resize_maps_anchors_into_the_new_rotation_frame() {
        let mut doc = Document::empty("t");
        let frame_id = add(&mut doc, None, "frame", Kind::Frame, [0., 0.], [200., 200.]);
        let curve = Kind::Path {
            anchors: vec![
                Anchor::plain(Vec2::new(0., 50.)),
                Anchor::plain(Vec2::new(100., 50.)),
            ],
            closed: false,
        };
        let path_id = add(
            &mut doc,
            Some(frame_id),
            "curve",
            curve,
            [50., 50.],
            [100., 100.],
        );
        doc.get_mut(path_id).unwrap().xform.rotation = std::f32::consts::FRAC_PI_4;
        let mut editor = Editor::new(doc);
        editor.selection = vec![frame_id];
        editor.start_field(FieldId::W);
        editor.edit_buffer = "600".to_string();
        assert!(editor.commit_field());
        let node = editor.doc.get(path_id).unwrap();
        let anchors = anchors_of(node);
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
        let mut editor = demo_fit();
        editor.snap_enabled = false;
        select_named(&mut editor, "Hero");
        editor.duplicate_selection();
        let nodes_after_duplicate = editor.doc.nodes.len();
        let clone_id = editor.selection[0];
        let origin = editor.doc.get(clone_id).unwrap().xform.origin;
        let start = screen(&editor, origin + Vec2::new(20., 20.));
        down(&mut editor, start);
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
        let mut editor = demo_fit();
        select_named(&mut editor, "Hero");
        editor.start_field(FieldId::X);
        editor.input(key(Key::TAB, true), SIZE);
        editor.input(InputEvent::Text('\t'), SIZE);
        assert_eq!(editor.focus, Focus::Field(FieldId::Y));
        assert_ne!(editor.edit_buffer, "\t");
        assert!(!editor.edit_buffer.is_empty());
    }
}
