//! Document persistence and SVG export for the atelier example.
//!
//! The native format is a line-oriented text encoding with no
//! dependencies. Parsing validates structure before the document
//! reaches the editor: unique ids, parents that exist earlier and
//! are containers, finite geometry and bounded counts, so a corrupt
//! or hostile file cannot build an invalid tree.

use crate::model::{Align, Anchor, Document, Kind, Node, NodeId, Sides, Stroke, Vec2, Xform};
use risco::Color;
use std::fmt::Write as _;

const MAX_NODES: usize = 1_000_000;
const MAX_ANCHORS: usize = 100_000;

#[derive(Debug)]
pub struct ParseError {
    pub line: usize,
    pub message: &'static str,
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

fn escape(text: &str, out: &mut String) {
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ => out.push(ch),
        }
    }
}

fn unescape(text: &str) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next()? {
            '\\' => out.push('\\'),
            'n' => out.push('\n'),
            'r' => out.push('\r'),
            't' => out.push('\t'),
            _ => return None,
        }
    }
    Some(out)
}

fn color_text(color: Color) -> String {
    format!("{},{},{},{}", color[0], color[1], color[2], color[3])
}

fn parse_color(text: &str) -> Option<Color> {
    let mut parts = text.split(',');
    let mut color = [0u8; 4];
    for slot in &mut color {
        *slot = parts.next()?.parse().ok()?;
    }
    parts.next().is_none().then_some(color)
}

fn finite(text: &str) -> Option<f32> {
    let value: f32 = text.parse().ok()?;
    value.is_finite().then_some(value)
}

/// Serialize only when the result reopens: live geometry the
/// parser would reject (oversized anchors after an inspector
/// resize, stroke widths, node/anchor counts) is an error here,
/// before the caller replaces the previous saved file.
pub fn serialize_checked(doc: &Document) -> Result<String, &'static str> {
    if doc.nodes.len() > MAX_NODES {
        return Err("too many nodes to save");
    }
    for node in &doc.nodes {
        let x = node.xform;
        let bounded = x.origin.x.is_finite()
            && x.origin.y.is_finite()
            && x.origin.x.abs() <= 1e8
            && x.origin.y.abs() <= 1e8
            && (0. ..=1e8).contains(&x.size.x)
            && (0. ..=1e8).contains(&x.size.y)
            && x.rotation.is_finite()
            && node.corner_radius.is_finite()
            && node
                .stroke
                .is_none_or(|stroke| (0. ..=1e6).contains(&stroke.width));
        if !bounded {
            return Err("geometry out of saveable bounds");
        }
        if let Kind::Path { anchors, .. } = &node.kind {
            if anchors.len() > MAX_ANCHORS {
                return Err("too many anchors to save");
            }
            let anchors_bounded = anchors.iter().all(|anchor| {
                [Some(anchor.pos), anchor.in_handle, anchor.out_handle]
                    .into_iter()
                    .flatten()
                    .all(|point| point.x.abs() <= 1e8 && point.y.abs() <= 1e8)
            });
            if !anchors_bounded {
                return Err("anchor out of saveable bounds");
            }
        }
    }
    Ok(serialize(doc))
}

pub fn serialize(doc: &Document) -> String {
    let mut out = String::with_capacity(256 + doc.nodes.len() * 128);
    out.push_str("atelier 1\nname ");
    escape(&doc.name, &mut out);
    let _ = write!(out, "\nnext {}\n", doc.next_id);
    for node in &doc.nodes {
        let parent = node.parent.map_or(0, |id| id.get());
        let _ = write!(out, "node {} {} ", node.id.get(), parent);
        match &node.kind {
            Kind::Rect => out.push_str("rect"),
            Kind::Ellipse => out.push_str("ellipse"),
            Kind::Line => out.push_str("line"),
            Kind::Image => out.push_str("image"),
            Kind::Frame => out.push_str("frame"),
            Kind::Group => out.push_str("group"),
            Kind::Polygon { sides } => {
                let _ = write!(out, "polygon {}", sides.get());
            }
            Kind::Star {
                points,
                inner_ratio,
            } => {
                let _ = write!(out, "star {} {inner_ratio:?}", points.get());
            }
            Kind::Path { anchors, closed } => {
                let _ = write!(out, "path {} {}", u8::from(*closed), anchors.len());
            }
            Kind::Text {
                content,
                size,
                align,
            } => {
                let align = match align {
                    Align::Left => 'l',
                    Align::Center => 'c',
                    Align::Right => 'r',
                };
                let mut escaped = String::new();
                escape(content, &mut escaped);
                let _ = write!(out, "text {size:?} {align} {} {escaped}", escaped.len());
            }
        }
        let x = node.xform;
        // Exact values, never clamped: editor mutations keep live
        // geometry inside the parser's accepted range, so a save
        // that reports success reopens with identical geometry.
        let _ = write!(
            out,
            " {:?} {:?} {:?} {:?} {:?} ",
            x.origin.x, x.origin.y, x.size.x, x.size.y, x.rotation
        );
        match node.fill {
            Some(color) => out.push_str(&color_text(color)),
            None => out.push('-'),
        }
        out.push(' ');
        match node.stroke {
            Some(stroke) => {
                let _ = write!(out, "{}:{:?}", color_text(stroke.color), stroke.width);
            }
            None => out.push('-'),
        }
        let _ = write!(
            out,
            " {} {:?} {} {} ",
            node.opacity,
            node.corner_radius,
            u8::from(node.visible),
            u8::from(node.locked)
        );
        escape(&node.name, &mut out);
        out.push('\n');
        if let Kind::Path { anchors, .. } = &node.kind {
            for anchor in anchors {
                let handle = |point: Option<Vec2>| match point {
                    Some(point) => format!("{:?},{:?}", point.x, point.y),
                    None => "-".to_string(),
                };
                let _ = writeln!(
                    out,
                    "anchor {:?} {:?} {} {}",
                    anchor.pos.x,
                    anchor.pos.y,
                    handle(anchor.in_handle),
                    handle(anchor.out_handle)
                );
            }
        }
    }
    out
}

struct Lines<'a> {
    iter: std::iter::Enumerate<std::str::Lines<'a>>,
}

impl<'a> Lines<'a> {
    fn next(&mut self) -> Option<(usize, &'a str)> {
        self.iter.next().map(|(at, line)| (at + 1, line))
    }
}

pub fn parse(text: &str) -> Result<Document, ParseError> {
    let err = |line: usize, message: &'static str| ParseError { line, message };
    let mut lines = Lines {
        iter: text.lines().enumerate(),
    };
    let (line_no, header) = lines.next().ok_or(err(1, "empty file"))?;
    if header != "atelier 1" {
        return Err(err(line_no, "expected atelier 1 header"));
    }
    let mut name = String::from("Untitled");
    let mut next_id: Option<u32> = None;
    let mut nodes: Vec<Node> = Vec::new();
    let mut seen: std::collections::BTreeMap<NodeId, bool> = std::collections::BTreeMap::new();
    let mut ancestors: Vec<NodeId> = Vec::new();
    while let Some((line_no, line)) = lines.next() {
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("name ") {
            name = unescape(rest).ok_or(err(line_no, "bad document name"))?;
            continue;
        }
        if let Some(rest) = line.strip_prefix("next ") {
            next_id = Some(
                rest.trim()
                    .parse()
                    .map_err(|_| err(line_no, "bad next id"))?,
            );
            continue;
        }
        let Some(rest) = line.strip_prefix("node ") else {
            return Err(err(line_no, "unknown record"));
        };
        if nodes.len() >= MAX_NODES {
            return Err(err(line_no, "too many nodes"));
        }
        // Fixed fields come first; the name is the rest of the line.
        // Text content sits inside the kind field, so text nodes split
        // differently: find the geometry tail from the right.
        let node = parse_node(rest, line_no, &mut lines)?;
        if seen.contains_key(&node.id) {
            return Err(err(line_no, "duplicate node id"));
        }
        if let Some(parent) = node.parent {
            match seen.get(&parent) {
                None => return Err(err(line_no, "parent must appear before child")),
                Some(false) => return Err(err(line_no, "parent is not a container")),
                Some(true) => {}
            }
            // Subtrees are contiguous: the parent must still be an
            // open ancestor, not a container that already ended.
            while ancestors.last().copied() != Some(parent) {
                if ancestors.pop().is_none() {
                    return Err(err(line_no, "parent subtree already ended"));
                }
            }
        } else {
            ancestors.clear();
        }
        seen.insert(node.id, node.kind.is_container());
        if node.kind.is_container() {
            ancestors.push(node.id);
        }
        nodes.push(node);
    }
    let max_id = nodes.iter().map(|node| node.id.get()).max().unwrap_or(0);
    let next_id = match next_id {
        Some(next) => next,
        None => max_id
            .checked_add(1)
            .ok_or(err(1, "node id space exhausted"))?,
    };
    if next_id <= max_id {
        return Err(err(1, "next id collides with a node id"));
    }
    let mut doc = Document::empty(name);
    doc.nodes = nodes;
    doc.next_id = next_id;
    doc.touch();
    Ok(doc)
}

fn parse_node(rest: &str, line_no: usize, lines: &mut Lines<'_>) -> Result<Node, ParseError> {
    let err = |message: &'static str| ParseError {
        line: line_no,
        message,
    };
    let mut fields = rest.splitn(4, ' ');
    let id_raw: u32 = fields
        .next()
        .and_then(|text| text.parse().ok())
        .ok_or(err("bad node id"))?;
    let id = NodeId::new(id_raw).ok_or(err("node id must be nonzero"))?;
    let parent_raw: u32 = fields
        .next()
        .and_then(|text| text.parse().ok())
        .ok_or(err("bad parent id"))?;
    let parent = if parent_raw == 0 {
        None
    } else {
        Some(NodeId::new(parent_raw).ok_or(err("bad parent id"))?)
    };
    let kind_tag = fields.next().ok_or(err("missing kind"))?;
    let tail = fields.next().ok_or(err("missing node fields"))?;

    // The tail ends with: x y w h rotation fill stroke opacity radius
    // visible locked name... For text, content precedes the geometry.
    // Split off the last nine whitespace fields plus the name by
    // scanning from the right past the name is impossible (names hold
    // spaces), so geometry is located by kind arity instead.
    let (kind, geo) = match kind_tag {
        "rect" => (Kind::Rect, tail),
        "ellipse" => (Kind::Ellipse, tail),
        "line" => (Kind::Line, tail),
        "image" => (Kind::Image, tail),
        "frame" => (Kind::Frame, tail),
        "group" => (Kind::Group, tail),
        "polygon" => {
            let (sides, geo) = split_once(tail).ok_or(err("missing polygon sides"))?;
            let sides: u8 = sides.parse().map_err(|_| err("bad polygon sides"))?;
            (
                Kind::Polygon {
                    sides: Sides::new(sides),
                },
                geo,
            )
        }
        "star" => {
            let (points, geo) = split_once(tail).ok_or(err("missing star points"))?;
            let (inner, geo) = split_once(geo).ok_or(err("missing star ratio"))?;
            let points: u8 = points.parse().map_err(|_| err("bad star points"))?;
            let inner_ratio = finite(inner).ok_or(err("bad star ratio"))?;
            (
                Kind::Star {
                    points: Sides::new(points),
                    inner_ratio: inner_ratio.clamp(0.05, 0.95),
                },
                geo,
            )
        }
        "path" => {
            let (closed, geo) = split_once(tail).ok_or(err("missing path closed flag"))?;
            let (count, geo) = split_once(geo).ok_or(err("missing anchor count"))?;
            let count: usize = count.parse().map_err(|_| err("bad anchor count"))?;
            if count > MAX_ANCHORS {
                return Err(err("too many anchors"));
            }
            let mut anchors = Vec::with_capacity(count);
            for _ in 0..count {
                let (anchor_line, text) = lines.next().ok_or(err("missing anchor record"))?;
                let anchor_err = |message: &'static str| ParseError {
                    line: anchor_line,
                    message,
                };
                let rest = text
                    .strip_prefix("anchor ")
                    .ok_or(anchor_err("expected anchor record"))?;
                let mut parts = rest.split(' ');
                let x = parts
                    .next()
                    .and_then(finite)
                    .ok_or(anchor_err("bad anchor x"))?;
                let y = parts
                    .next()
                    .and_then(finite)
                    .ok_or(anchor_err("bad anchor y"))?;
                let parse_handle = |text: Option<&str>| -> Result<Option<Vec2>, ParseError> {
                    match text {
                        Some("-") => Ok(None),
                        Some(pair) => {
                            let (hx, hy) = pair.split_once(',').ok_or(anchor_err("bad handle"))?;
                            Ok(Some(Vec2::new(
                                finite(hx).ok_or(anchor_err("bad handle"))?,
                                finite(hy).ok_or(anchor_err("bad handle"))?,
                            )))
                        }
                        None => Err(anchor_err("missing handle")),
                    }
                };
                let anchor = Anchor {
                    pos: Vec2::new(x, y),
                    in_handle: parse_handle(parts.next())?,
                    out_handle: parse_handle(parts.next())?,
                };
                let bounded = [Some(anchor.pos), anchor.in_handle, anchor.out_handle]
                    .into_iter()
                    .flatten()
                    .all(|point| point.x.abs() <= 1e8 && point.y.abs() <= 1e8);
                if !bounded {
                    return Err(anchor_err("anchor out of bounds"));
                }
                anchors.push(anchor);
            }
            (
                Kind::Path {
                    anchors,
                    closed: closed == "1",
                },
                geo,
            )
        }
        "text" => return parse_text_node(id, parent, tail, line_no),
        _ => return Err(err("unknown kind")),
    };

    let (xform, fill, stroke, opacity, radius, visible, locked, name) =
        parse_geometry(geo, line_no)?;
    let mut node = Node::new(id, name, kind, xform);
    node.parent = parent;
    node.fill = fill;
    node.stroke = stroke;
    node.opacity = opacity;
    node.corner_radius = radius;
    node.visible = visible;
    node.locked = locked;
    Ok(node)
}

fn split_once(text: &str) -> Option<(&str, &str)> {
    text.split_once(' ')
}

/// Geometry tail: x y w h rotation fill stroke opacity radius visible
/// locked, then the escaped name as the rest of the line.
#[allow(clippy::type_complexity)]
fn parse_geometry(
    geo: &str,
    line_no: usize,
) -> Result<
    (
        Xform,
        Option<Color>,
        Option<Stroke>,
        u8,
        f32,
        bool,
        bool,
        String,
    ),
    ParseError,
> {
    let err = |message: &'static str| ParseError {
        line: line_no,
        message,
    };
    let mut parts = geo.splitn(12, ' ');
    let mut next = |message: &'static str| parts.next().ok_or(err(message));
    let x = finite(next("missing x")?).ok_or(err("bad x"))?;
    let y = finite(next("missing y")?).ok_or(err("bad y"))?;
    let w = finite(next("missing width")?).ok_or(err("bad width"))?;
    let h = finite(next("missing height")?).ok_or(err("bad height"))?;
    let rotation = finite(next("missing rotation")?).ok_or(err("bad rotation"))?;
    let fill = match next("missing fill")? {
        "-" => None,
        text => Some(parse_color(text).ok_or(err("bad fill color"))?),
    };
    let stroke = match next("missing stroke")? {
        "-" => None,
        text => {
            let (color, width) = text.split_once(':').ok_or(err("bad stroke"))?;
            Some(Stroke {
                color: parse_color(color).ok_or(err("bad stroke color"))?,
                width: finite(width)
                    .filter(|width| (0. ..=1e6).contains(width))
                    .ok_or(err("bad stroke width"))?,
            })
        }
    };
    let opacity: u8 = next("missing opacity")?
        .parse()
        .map_err(|_| err("bad opacity"))?;
    let radius = finite(next("missing radius")?).ok_or(err("bad radius"))?;
    let visible = next("missing visible")? == "1";
    let locked = next("missing locked")? == "1";
    let name = unescape(parts.next().unwrap_or("")).ok_or(err("bad node name"))?;
    // Generous finite bounds: the spatial grid indexes oversized
    // nodes through its overflow list instead of enumerating cells,
    // so accepted geometry cannot exhaust memory there. The editor
    // clamps live origins and sizes well inside this range.
    if x.abs() > 1e8 || y.abs() > 1e8 || !(0. ..=1e8).contains(&w) || !(0. ..=1e8).contains(&h) {
        return Err(err("geometry out of bounds"));
    }
    let mut xform = Xform::new(Vec2::new(x, y), Vec2::new(w, h));
    xform.rotation = rotation;
    Ok((
        xform,
        fill,
        stroke,
        opacity,
        radius.max(0.),
        visible,
        locked,
        name,
    ))
}

fn parse_text_node(
    id: NodeId,
    parent: Option<NodeId>,
    tail: &str,
    line_no: usize,
) -> Result<Node, ParseError> {
    let err = |message: &'static str| ParseError {
        line: line_no,
        message,
    };
    // tail: <size> <align> <content-length> <content> <geometry...>
    let (size, rest) = split_once(tail).ok_or(err("missing text size"))?;
    let size = finite(size).ok_or(err("bad text size"))?.clamp(0.5, 32.);
    let (align, rest) = split_once(rest).ok_or(err("missing text align"))?;
    let align = match align {
        "l" => Align::Left,
        "c" => Align::Center,
        "r" => Align::Right,
        _ => return Err(err("bad text align")),
    };
    let (len, rest) = split_once(rest).ok_or(err("missing content length"))?;
    let len: usize = len.parse().map_err(|_| err("bad content length"))?;
    if len > rest.len() || !rest.is_char_boundary(len) {
        return Err(err("content length out of range"));
    }
    let content = unescape(&rest[..len]).ok_or(err("bad text content"))?;
    let geo = rest[len..]
        .strip_prefix(' ')
        .ok_or(err("missing geometry"))?;
    let (xform, fill, stroke, opacity, radius, visible, locked, name) =
        parse_geometry(geo, line_no)?;
    let mut node = Node::new(
        id,
        name,
        Kind::Text {
            content,
            size,
            align,
        },
        xform,
    );
    node.parent = parent;
    node.fill = fill;
    node.stroke = stroke;
    node.opacity = opacity;
    node.corner_radius = radius;
    node.visible = visible;
    node.locked = locked;
    Ok(node)
}

fn xml_escape(text: &str, out: &mut String) {
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
}

fn hex(color: Color) -> String {
    format!("#{:02x}{:02x}{:02x}", color[0], color[1], color[2])
}

fn paint_attrs(node: &Node, out: &mut String) {
    paint_attrs_fill(node, node.fill, out);
}

fn paint_attrs_fill(node: &Node, fill: Option<Color>, out: &mut String) {
    match fill {
        Some(color) => {
            let _ = write!(out, " fill=\"{}\"", hex(color));
            if color[3] < 255 {
                let _ = write!(out, " fill-opacity=\"{:.3}\"", f32::from(color[3]) / 255.);
            }
        }
        None => out.push_str(" fill=\"none\""),
    }
    if let Some(stroke) = node.stroke {
        let _ = write!(
            out,
            " stroke=\"{}\" stroke-width=\"{:?}\" stroke-linejoin=\"round\"",
            hex(stroke.color),
            stroke.width
        );
        if stroke.color[3] < 255 {
            let _ = write!(
                out,
                " stroke-opacity=\"{:.3}\"",
                f32::from(stroke.color[3]) / 255.
            );
        }
    }
    if node.opacity < 255 {
        let _ = write!(out, " opacity=\"{:.3}\"", f32::from(node.opacity) / 255.);
    }
}

/// Export the document as standalone SVG in document order. Images
/// have no embeddable source in the example, so they export as a
/// labeled placeholder rectangle.
pub fn export_svg(doc: &Document) -> String {
    // Effective visibility: descendants of a hidden container are
    // neither emitted nor counted in the viewport, matching canvas.
    let mut bounds_stack: Vec<(NodeId, bool)> = Vec::new();
    let (lo, hi) = doc
        .nodes
        .iter()
        .filter(|node| {
            while bounds_stack
                .last()
                .is_some_and(|(id, _)| Some(*id) != node.parent)
            {
                bounds_stack.pop();
            }
            let ancestor_hidden = bounds_stack.last().is_some_and(|(_, hidden)| *hidden);
            bounds_stack.push((node.id, ancestor_hidden || !node.visible));
            !ancestor_hidden && node.visible && !matches!(node.kind, Kind::Group)
        })
        .map(|node| node.bounds())
        .fold(None, |acc: Option<(Vec2, Vec2)>, (nlo, nhi)| match acc {
            None => Some((nlo, nhi)),
            Some((lo, hi)) => Some((
                Vec2::new(lo.x.min(nlo.x), lo.y.min(nlo.y)),
                Vec2::new(hi.x.max(nhi.x), hi.y.max(nhi.y)),
            )),
        })
        .unwrap_or((Vec2::new(0., 0.), Vec2::new(100., 100.)));
    let width = (hi.x - lo.x).max(1.);
    let height = (hi.y - lo.y).max(1.);
    let mut out = String::with_capacity(512 + doc.nodes.len() * 160);
    let _ = writeln!(
        out,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"{:?} {:?} {:?} {:?}\" width=\"{:?}\" height=\"{:?}\">",
        lo.x, lo.y, width, height, width, height
    );
    out.push_str("<title>");
    xml_escape(&doc.name, &mut out);
    out.push_str("</title>\n");
    let mut ancestors: Vec<(NodeId, bool)> = Vec::new();
    for node in &doc.nodes {
        while ancestors
            .last()
            .is_some_and(|(id, _)| Some(*id) != node.parent)
        {
            ancestors.pop();
        }
        let ancestor_hidden = ancestors.last().is_some_and(|(_, hidden)| *hidden);
        ancestors.push((node.id, ancestor_hidden || !node.visible));
        if ancestor_hidden || !node.visible || matches!(node.kind, Kind::Group) {
            continue;
        }
        let x = node.xform;
        let center = x.center();
        out.push_str("<g");
        // Line, polygon, star and path points are emitted in world
        // coordinates already; rotating the group would apply the
        // node rotation twice.
        let world_geometry = matches!(
            node.kind,
            Kind::Line | Kind::Polygon { .. } | Kind::Star { .. } | Kind::Path { .. }
        );
        if x.rotation != 0. && !world_geometry {
            let _ = write!(
                out,
                " transform=\"rotate({:?} {:?} {:?})\"",
                x.rotation.to_degrees(),
                center.x,
                center.y
            );
        }
        out.push('>');
        match &node.kind {
            Kind::Rect | Kind::Frame => {
                let _ = write!(
                    out,
                    "<rect x=\"{:?}\" y=\"{:?}\" width=\"{:?}\" height=\"{:?}\" rx=\"{:?}\"",
                    x.origin.x, x.origin.y, x.size.x, x.size.y, node.corner_radius
                );
                paint_attrs(node, &mut out);
                out.push_str("/>");
            }
            Kind::Ellipse => {
                let _ = write!(
                    out,
                    "<ellipse cx=\"{:?}\" cy=\"{:?}\" rx=\"{:?}\" ry=\"{:?}\"",
                    center.x,
                    center.y,
                    x.size.x * 0.5,
                    x.size.y * 0.5
                );
                paint_attrs(node, &mut out);
                out.push_str("/>");
            }
            Kind::Line => {
                let a = x.to_world(Vec2::new(0., x.size.y * 0.5));
                let b = x.to_world(Vec2::new(x.size.x, x.size.y * 0.5));
                let _ = write!(
                    out,
                    "<line x1=\"{:?}\" y1=\"{:?}\" x2=\"{:?}\" y2=\"{:?}\" stroke-linecap=\"round\"",
                    a.x, a.y, b.x, b.y
                );
                paint_attrs(node, &mut out);
                if node.stroke.is_none() {
                    let color = node.fill.unwrap_or([255, 255, 255, 255]);
                    let _ = write!(out, " stroke=\"{}\" stroke-width=\"2\"", hex(color));
                    if color[3] < 255 {
                        let _ =
                            write!(out, " stroke-opacity=\"{:.3}\"", f32::from(color[3]) / 255.);
                    }
                }
                out.push_str("/>");
            }
            Kind::Polygon { .. } | Kind::Star { .. } => {
                out.push_str("<polygon points=\"");
                for point in node.outline_points(0) {
                    let world = x.to_world(point);
                    let _ = write!(out, "{:?},{:?} ", world.x, world.y);
                }
                out.push('"');
                paint_attrs(node, &mut out);
                out.push_str("/>");
            }
            Kind::Path { anchors, closed } => {
                if anchors.len() >= 2 {
                    out.push_str("<path d=\"");
                    let first = x.to_world(anchors[0].pos);
                    let _ = write!(out, "M {:?} {:?}", first.x, first.y);
                    let segments = if *closed {
                        anchors.len()
                    } else {
                        anchors.len() - 1
                    };
                    for i in 0..segments {
                        let a = &anchors[i];
                        let b = &anchors[(i + 1) % anchors.len()];
                        let c1 = x.to_world(a.out_handle.unwrap_or(a.pos));
                        let c2 = x.to_world(b.in_handle.unwrap_or(b.pos));
                        let end = x.to_world(b.pos);
                        let _ = write!(
                            out,
                            " C {:?} {:?}, {:?} {:?}, {:?} {:?}",
                            c1.x, c1.y, c2.x, c2.y, end.x, end.y
                        );
                    }
                    if *closed {
                        out.push_str(" Z");
                    }
                    out.push('"');
                    paint_attrs_fill(node, if *closed { node.fill } else { None }, &mut out);
                    out.push_str("/>");
                }
            }
            Kind::Text {
                content,
                size,
                align,
            } => {
                // Each line anchors from its own width, clamped
                // at the box edge when it overflows, exactly as
                // the canvas offsets it.
                let anchor_for = |line: &str| -> (&'static str, f32) {
                    let line_w = line.chars().count() as f32 * 6. * size;
                    match align {
                        Align::Left => ("start", x.origin.x),
                        Align::Center => (
                            "middle",
                            x.origin.x + ((x.size.x - line_w) * 0.5).max(0.) + line_w * 0.5,
                        ),
                        Align::Right => (
                            "end",
                            x.origin.x + (x.size.x - line_w).max(0.) + line_w,
                        ),
                    }
                };
                let first = content.split('\n').next().unwrap_or_default();
                let (anchor, tx) = anchor_for(first);
                let _ = write!(
                    out,
                    "<text xml:space=\"preserve\" x=\"{:?}\" y=\"{:?}\" font-family=\"monospace\" font-size=\"{:?}\" text-anchor=\"{anchor}\"",
                    tx,
                    x.origin.y + 7. * size,
                    7. * size
                );
                // The canvas text renderer draws fill only.
                match node.fill {
                    Some(color) => {
                        let _ = write!(out, " fill=\"{}\"", hex(color));
                        if color[3] < 255 {
                            let _ =
                                write!(out, " fill-opacity=\"{:.3}\"", f32::from(color[3]) / 255.);
                        }
                    }
                    None => out.push_str(" fill=\"none\""),
                }
                if node.opacity < 255 {
                    let _ = write!(out, " opacity=\"{:.3}\"", f32::from(node.opacity) / 255.);
                }
                out.push('>');
                for (index, line) in content.split('\n').enumerate() {
                    if index == 0 {
                        xml_escape(line, &mut out);
                    } else {
                        let (_, tx) = anchor_for(line);
                        let _ = write!(out, "<tspan x=\"{:?}\" dy=\"{:?}\">", tx, 9. * size);
                        xml_escape(line, &mut out);
                        out.push_str("</tspan>");
                    }
                }
                out.push_str("</text>");
            }
            Kind::Image => {
                let _ = write!(
                    out,
                    "<rect x=\"{:?}\" y=\"{:?}\" width=\"{:?}\" height=\"{:?}\" fill=\"#888\"",
                    x.origin.x, x.origin.y, x.size.x, x.size.y
                );
                if node.opacity < 255 {
                    let _ = write!(out, " opacity=\"{:.3}\"", f32::from(node.opacity) / 255.);
                }
                out.push_str("/><text x=\"");
                let _ = write!(
                    out,
                    "{:?}\" y=\"{:?}\" font-size=\"12\">",
                    center.x, center.y
                );
                xml_escape(&node.name, &mut out);
                out.push_str("</text>");
            }
            Kind::Group => {}
        }
        out.push_str("</g>\n");
    }
    out.push_str("</svg>\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::demo_document;

    #[test]
    fn demo_document_round_trips_exactly() {
        let doc = demo_document();
        let text = serialize(&doc);
        let back = parse(&text).unwrap();
        assert_eq!(back.name, doc.name);
        assert_eq!(back.next_id, doc.next_id);
        assert_eq!(back.nodes, doc.nodes);
    }

    #[test]
    fn text_with_spaces_and_newlines_round_trips() {
        let mut doc = Document::empty("a b");
        let id = doc.mint().unwrap();
        let mut node = Node::new(
            id,
            "my label",
            Kind::Text {
                content: "hello world\nsecond line \\ tab\t".to_string(),
                size: 2.5,
                align: Align::Center,
            },
            Xform::new(Vec2::new(1.5, -2.25), Vec2::new(300., 80.)),
        );
        node.xform.rotation = 0.3;
        node.fill = Some([1, 2, 3, 4]);
        doc.add_top(node);
        let back = parse(&serialize(&doc)).unwrap();
        assert_eq!(back.nodes, doc.nodes);
    }

    #[test]
    fn corrupt_files_are_rejected() {
        for bad in [
            "",
            "atelier 2\n",
            "atelier 1\nnode 1 0 rect 0 0 10 10 0 - - 255 0 1 0 a\nnode 1 0 rect 0 0 10 10 0 - - 255 0 1 0 b\n",
            "atelier 1\nnode 1 9 rect 0 0 10 10 0 - - 255 0 1 0 a\n",
            "atelier 1\nnode 1 0 rect nan 0 10 10 0 - - 255 0 1 0 a\n",
            "atelier 1\nnode 1 0 bogus 0 0 10 10 0 - - 255 0 1 0 a\n",
            "atelier 1\nnext 1\nnode 1 0 rect 0 0 10 10 0 - - 255 0 1 0 a\n",
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn svg_export_covers_every_visible_kind() {
        let doc = demo_document();
        let svg = export_svg(&doc);
        assert!(svg.starts_with("<svg "));
        assert!(svg.contains("<rect"));
        assert!(svg.contains("<ellipse"));
        assert!(svg.contains("<line"));
        assert!(svg.contains("<polygon"));
        assert!(svg.contains("<path"));
        assert!(svg.contains("<text"));
        assert!(svg.contains("Atelier demo"));
        assert!(svg.ends_with("</svg>\n"));
    }

    #[test]
    fn duplicated_geometry_past_the_old_limit_round_trips_exactly() {
        let mut doc = Document::empty("t");
        let id = doc.mint().unwrap();
        doc.add_top(Node::new(
            id,
            "edge",
            Kind::Rect,
            Xform::new(Vec2::new(1_000_016., -1_000_016.), Vec2::new(200_000., 50.)),
        ));
        let back = parse(&serialize(&doc)).unwrap();
        assert_eq!(back.nodes, doc.nodes);
    }

    #[test]
    fn hidden_container_children_stay_out_of_svg_and_its_viewport() {
        let mut doc = Document::empty("t");
        let group_id = doc.mint().unwrap();
        let mut group = Node::new(
            group_id,
            "secret",
            Kind::Group,
            Xform::new(Vec2::new(5000., 5000.), Vec2::new(100., 100.)),
        );
        group.visible = false;
        doc.add_top(group);
        let child_id = doc.mint().unwrap();
        let mut child = Node::new(
            child_id,
            "hidden child",
            Kind::Rect,
            Xform::new(Vec2::new(5000., 5000.), Vec2::new(100., 100.)),
        );
        child.fill = Some([255, 0, 0, 255]);
        doc.add_child(group_id, child).unwrap();
        let visible_id = doc.mint().unwrap();
        let mut visible = Node::new(
            visible_id,
            "shown",
            Kind::Rect,
            Xform::new(Vec2::new(0., 0.), Vec2::new(10., 10.)),
        );
        visible.fill = Some([0, 255, 0, 255]);
        doc.add_top(visible);
        let svg = export_svg(&doc);
        assert!(!svg.contains("5000"), "{svg}");
        assert!(svg.contains("#00ff00"), "{svg}");
    }

    #[test]
    fn non_contiguous_parent_is_rejected() {
        let text = "atelier 1\n\
            node 1 0 group 0 0 10 10 0 - - 255 0 1 0 a\n\
            node 2 0 group 0 0 10 10 0 - - 255 0 1 0 b\n\
            node 3 1 rect 0 0 5 5 0 - - 255 0 1 0 c\n";
        assert!(parse(text).is_err());
    }

    #[test]
    fn serialize_checked_rejects_unreopenable_geometry() {
        let mut doc = demo_document();
        assert!(serialize_checked(&doc).is_ok());
        let path = doc
            .nodes
            .iter_mut()
            .find(|node| matches!(node.kind, Kind::Path { .. }))
            .expect("demo has a path");
        if let Kind::Path { anchors, .. } = &mut path.kind {
            anchors[0].pos = Vec2::new(2e8, 0.);
        }
        assert!(serialize_checked(&doc).is_err());
    }

    #[test]
    fn svg_strokes_use_round_joins_inside_the_viewbox_pad() {
        let svg = export_svg(&demo_document());
        assert!(svg.contains("stroke-linejoin=\"round\""), "{svg}");
    }

    #[test]
    fn svg_text_alignment_is_computed_per_line() {
        let mut doc = Document::empty("t");
        let id = doc.mint().unwrap();
        doc.add_top(Node::new(
            id,
            "label",
            Kind::Text {
                content: "AAAAAAAAAA\nA".to_string(),
                size: 1.,
                align: Align::Center,
            },
            Xform::new(Vec2::new(100., 100.), Vec2::new(20., 100.)),
        ));
        let svg = export_svg(&doc);
        // The widest line overflows the box and anchors at its
        // clamped center. The short line centers in the box on
        // its own, at x=110, not on the widest line's anchor.
        assert!(svg.contains("x=\"130.0\""), "{svg}");
        assert!(svg.contains("<tspan x=\"110.0\""), "{svg}");
    }
}
