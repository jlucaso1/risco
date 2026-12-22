use crate::editor::{Editor, FieldId, Focus, SWATCHES};
use crate::layout::{InspectorButton, Layout, PAD, SliderKind, TopButton, rect_contains};
use crate::model::{Kind, Vec2};
use crate::render::Painter;
use risco::{Batch, BitmapFont, Color, DrawResult, Rect};

const PANEL_BG: Color = [45, 45, 50, 255];
const PANEL_EDGE: Color = [80, 80, 90, 255];
const FIELD_BG: Color = [32, 32, 38, 255];
const BUTTON_BG: Color = [56, 56, 64, 255];
const BUTTON_OFF: Color = [40, 40, 46, 255];
const TEXT: Color = [232, 232, 238, 255];
const TEXT_DIM: Color = [150, 152, 160, 255];
const SELECT: Color = [13, 153, 255, 255];
const ROW_SELECTED: Color = [30, 70, 130, 255];
const ROW_HOVER: Color = [62, 62, 72, 255];
const ERROR: Color = [225, 70, 60, 255];
const GUIDES_NONE: Color = [90, 90, 98, 255];

#[allow(clippy::too_many_arguments)]
fn draw_fitted(
    batch: &mut Batch,
    font: BitmapFont<'_>,
    text: &str,
    x: f32,
    y: f32,
    scale: f32,
    max_width: f32,
    color: Color,
) -> DrawResult<f32> {
    if max_width <= 0. || !x.is_finite() || !y.is_finite() {
        return Ok(0.);
    }
    let full = font.measure(text, scale)?.width;
    if full <= max_width {
        font.draw(batch, text, x, y, scale, color)?;
        return Ok(full);
    }
    let dot_w = font.measure(".", scale)?.width;
    // Binary search the longest fitting prefix instead of measuring
    // every suffix of a long name each frame.
    let mut lo = 0usize;
    let mut hi = text.len();
    while lo < hi {
        let mut mid = (lo + hi).div_ceil(2);
        while mid > lo && !text.is_char_boundary(mid) {
            mid -= 1;
        }
        if mid == lo {
            break;
        }
        if font.measure(&text[..mid], scale)?.width + dot_w <= max_width {
            lo = mid;
        } else {
            hi = mid - 1;
            while hi > lo && !text.is_char_boundary(hi) {
                hi -= 1;
            }
        }
    }
    let end = lo;
    let prefix_w = font.measure(&text[..end], scale)?.width;
    if end > 0 {
        font.draw(batch, &text[..end], x, y, scale, color)?;
    }
    font.draw(batch, ".", x + prefix_w, y, scale, color)?;
    Ok(prefix_w + dot_w)
}

fn border(batch: &mut Batch, rect: Rect, color: Color) -> DrawResult {
    batch.canvas().rect(
        Rect::new(rect.origin.x, rect.origin.y, rect.size.width, 1.),
        color,
    )?;
    batch.canvas().rect(
        Rect::new(
            rect.origin.x,
            rect.origin.y + rect.size.height - 1.,
            rect.size.width,
            1.,
        ),
        color,
    )?;
    batch.canvas().rect(
        Rect::new(rect.origin.x, rect.origin.y, 1., rect.size.height),
        color,
    )?;
    batch.canvas().rect(
        Rect::new(
            rect.origin.x + rect.size.width - 1.,
            rect.origin.y,
            1.,
            rect.size.height,
        ),
        color,
    )?;
    Ok(())
}

#[derive(Clone, Copy)]
struct FieldState {
    focused: bool,
    /// Byte range of the selection inside the value, when the
    /// field is focused. Empty ranges draw no highlight.
    selection: (usize, usize),
    /// Byte caret inside the value, when focused.
    caret: Option<usize>,
    error: bool,
    enabled: bool,
}

fn draw_field(
    batch: &mut Batch,
    font: BitmapFont<'_>,
    rect: Rect,
    value: &str,
    state: FieldState,
) -> DrawResult {
    let FieldState {
        focused,
        selection,
        caret,
        error,
        enabled,
    } = state;
    if rect.size.width <= 0. || rect.size.height <= 0. {
        return Ok(());
    }
    batch
        .canvas()
        .rect(rect, if enabled { FIELD_BG } else { BUTTON_OFF })?;
    let edge = if error {
        ERROR
    } else if focused {
        SELECT
    } else {
        PANEL_EDGE
    };
    border(batch, rect, edge)?;
    if focused && selection.1 > selection.0 {
        // Highlight exactly the selected bytes, per drawn line.
        let mut line_start = 0usize;
        for (row, line) in value.split('\n').enumerate() {
            let line_end = line_start + line.len();
            let seg_lo = selection.0.max(line_start);
            let seg_hi = selection.1.min(line_end);
            if seg_hi > seg_lo {
                let before_w = font
                    .measure(&value[line_start..seg_lo], 1.)
                    .map_or(0., |measured| measured.width);
                let seg_w = font
                    .measure(&value[seg_lo..seg_hi], 1.)
                    .map_or(0., |measured| measured.width);
                batch.canvas().rect(
                    Rect::new(
                        rect.origin.x + 6. + before_w,
                        rect.origin.y + 6. + row as f32 * 12.,
                        seg_w.max(1.),
                        10.,
                    ),
                    [13, 153, 255, 90],
                )?;
            }
            line_start = line_end + 1;
        }
    }
    let (shown, color) = if value.is_empty() && !focused {
        ("-", TEXT_DIM)
    } else if enabled {
        (value, TEXT)
    } else {
        (value, TEXT_DIM)
    };
    // Multiline values draw one fitted line per row inside the
    // taller content field instead of overflowing it.
    for (row, line) in shown.split('\n').enumerate() {
        let y = rect.origin.y + 8. + row as f32 * 12.;
        if y + 8. > rect.origin.y + rect.size.height {
            break;
        }
        draw_fitted(
            batch,
            font,
            line,
            rect.origin.x + 6.,
            y,
            1.,
            rect.size.width - 14.,
            color,
        )?;
    }
    if focused && let Some(caret) = caret {
        let caret = caret.min(value.len());
        let mut line_start = 0usize;
        let mut cursor_x = rect.origin.x + 7.;
        let mut cursor_y = rect.origin.y + 5.;
        for (row, line) in value.split('\n').enumerate() {
            let line_end = line_start + line.len();
            if caret <= line_end {
                let before_w = font
                    .measure(&value[line_start..caret], 1.)
                    .map_or(0., |measured| measured.width);
                cursor_x =
                    (rect.origin.x + 6. + before_w + 1.).min(rect.origin.x + rect.size.width - 4.);
                cursor_y = rect.origin.y + 5. + row as f32 * 12.;
                break;
            }
            line_start = line_end + 1;
        }
        batch.canvas().rect(
            Rect::new(cursor_x, cursor_y, 1.5, (rect.size.height - 10.).max(1.)),
            TEXT,
        )?;
    }
    Ok(())
}

fn draw_button(
    batch: &mut Batch,
    font: BitmapFont<'_>,
    rect: Rect,
    label: &str,
    enabled: bool,
    active: bool,
) -> DrawResult {
    if rect.size.width <= 0. || rect.size.height <= 0. {
        return Ok(());
    }
    batch.canvas().rect(
        rect,
        if active {
            SELECT
        } else if enabled {
            BUTTON_BG
        } else {
            BUTTON_OFF
        },
    )?;
    if enabled || active {
        border(batch, rect, PANEL_EDGE)?;
    }
    let width = font.measure(label, 1.)?.width;
    let x = rect.origin.x + ((rect.size.width - width) * 0.5).max(0.);
    font.draw(
        batch,
        label,
        x,
        rect.origin.y + rect.size.height * 0.5 - 4.,
        1.,
        if enabled || active { TEXT } else { TEXT_DIM },
    )?;
    Ok(())
}

fn section_label(
    batch: &mut Batch,
    font: BitmapFont<'_>,
    text: &str,
    x: f32,
    y: f32,
    color: Color,
) -> DrawResult {
    font.draw(batch, text, x, y, 1., color)?;
    Ok(())
}

impl Painter {
    pub(crate) fn draw_chrome(
        &mut self,
        editor: &Editor,
        layout_now: Layout,
        font: BitmapFont<'_>,
    ) -> DrawResult {
        self.draw_topbar(editor, layout_now, font)?;
        self.draw_layers(editor, layout_now, font)?;
        self.draw_inspector(editor, layout_now, font)
    }

    fn draw_topbar(
        &mut self,
        editor: &Editor,
        layout_now: Layout,
        font: BitmapFont<'_>,
    ) -> DrawResult {
        if layout_now.topbar.size.height <= 0. {
            return Ok(());
        }
        self.ui
            .canvas()
            .rect(layout_now.topbar, [38, 38, 44, 255])?;
        self.ui.canvas().rect(
            Rect::new(
                layout_now.topbar.origin.x,
                layout_now.topbar.origin.y + layout_now.topbar.size.height - 1.,
                layout_now.topbar.size.width,
                1.,
            ),
            PANEL_EDGE,
        )?;
        let doc_focused = editor.focus == Focus::Field(FieldId::DocName);
        // Reuse the painter buffer for the dirty marker instead of
        // allocating a fresh string every frame.
        self.text_buf.clear();
        if doc_focused {
            self.text_buf.push_str(&editor.edit_buffer);
        } else {
            self.text_buf.push_str(&editor.doc.name);
            if editor.is_dirty() {
                self.text_buf.push_str(" *");
            }
        }
        let doc_value = std::mem::take(&mut self.text_buf);
        let doc_rect = layout_now.doc_name_rect();
        draw_field(
            &mut self.ui,
            font,
            doc_rect,
            &doc_value,
            FieldState {
                focused: doc_focused,
                selection: if doc_focused {
                    editor.field_edit.range(editor.edit_buffer.len())
                } else {
                    (0, 0)
                },
                caret: doc_focused.then_some(editor.field_edit.caret),
                error: false,
                enabled: true,
            },
        )?;
        self.text_buf = doc_value;
        draw_button(
            &mut self.ui,
            font,
            layout_now.top_button_rect(TopButton::Undo),
            "Undo",
            editor.can_undo(),
            false,
        )?;
        draw_button(
            &mut self.ui,
            font,
            layout_now.top_button_rect(TopButton::Redo),
            "Redo",
            editor.can_redo(),
            false,
        )?;
        draw_button(
            &mut self.ui,
            font,
            layout_now.top_button_rect(TopButton::Snap),
            "Snap",
            true,
            editor.snap_enabled,
        )?;
        for (button, label) in [
            (TopButton::Save, "Save"),
            (TopButton::Open, "Open"),
            (TopButton::Export, "Export"),
        ] {
            draw_button(
                &mut self.ui,
                font,
                layout_now.top_button_rect(button),
                label,
                true,
                false,
            )?;
        }
        if !editor.status.is_empty() {
            draw_fitted(
                &mut self.ui,
                font,
                &editor.status,
                layout_now.topbar.origin.x + PAD + 544.,
                layout_now.topbar.origin.y + 16.,
                1.,
                220.,
                TEXT_DIM,
            )?;
        }
        draw_button(
            &mut self.ui,
            font,
            layout_now.top_button_rect(TopButton::ZoomOut),
            "-",
            true,
            false,
        )?;
        self.text_buf.clear();
        {
            use std::fmt::Write as _;
            let pct = (editor.camera.zoom * 100.).round() as i64;
            let _ = write!(self.text_buf, "{pct}%");
        }
        let pct_text = std::mem::take(&mut self.text_buf);
        draw_button(
            &mut self.ui,
            font,
            layout_now.top_button_rect(TopButton::ZoomPct),
            &pct_text,
            true,
            false,
        )?;
        self.text_buf = pct_text;
        draw_button(
            &mut self.ui,
            font,
            layout_now.top_button_rect(TopButton::ZoomIn),
            "+",
            true,
            false,
        )?;
        draw_button(
            &mut self.ui,
            font,
            layout_now.top_button_rect(TopButton::Fit),
            "Fit",
            true,
            false,
        )?;
        let route_x = layout_now.topbar.origin.x + layout_now.topbar.size.width - PAD - 262.;
        font.draw(
            &mut self.ui,
            editor.route,
            route_x,
            layout_now.topbar.origin.y + 16.,
            1.,
            TEXT_DIM,
        )?;
        Ok(())
    }

    fn draw_layers(
        &mut self,
        editor: &Editor,
        layout_now: Layout,
        font: BitmapFont<'_>,
    ) -> DrawResult {
        let Some(panel) = layout_now.layers else {
            return Ok(());
        };
        self.ui.canvas().rect(panel, PANEL_BG)?;
        self.ui.canvas().rect(
            Rect::new(
                panel.origin.x + panel.size.width - 1.,
                panel.origin.y,
                1.,
                panel.size.height,
            ),
            PANEL_EDGE,
        )?;
        section_label(
            &mut self.ui,
            font,
            "Layers",
            panel.origin.x + PAD,
            panel.origin.y + 13.,
            TEXT_DIM,
        )?;
        self.text_buf.clear();
        {
            use std::fmt::Write as _;
            let _ = write!(self.text_buf, "{}", editor.doc.nodes.len());
        }
        let count_w = font.measure(&self.text_buf, 1.)?.width;
        let count_text = std::mem::take(&mut self.text_buf);
        font.draw(
            &mut self.ui,
            &count_text,
            panel.origin.x + panel.size.width - PAD - count_w,
            panel.origin.y + 13.,
            1.,
            TEXT_DIM,
        )?;
        self.text_buf = count_text;
        // Depths for every row in one pass: Document::depth walks
        // parents with linear id lookups, which is quadratic on a
        // stress document. Selection membership binary-searches a
        // sorted copy in reused storage.
        self.depths.clear();
        self.ancestor_stack.clear();
        for node in &editor.doc.nodes {
            while self.ancestor_stack.last().copied() != node.parent {
                if self.ancestor_stack.pop().is_none() {
                    break;
                }
            }
            self.depths
                .push(self.ancestor_stack.len().min(u16::MAX as usize) as u16);
            self.ancestor_stack.push(node.id);
        }
        self.sorted_selection.clear();
        self.sorted_selection.extend_from_slice(&editor.selection);
        self.sorted_selection.sort_unstable();
        let total = editor.doc.nodes.len();
        let visible_rows = layout_now.layer_visible_rows();
        for visible_index in 0..visible_rows {
            let row = editor.layer_scroll + visible_index;
            if row >= total {
                break;
            }
            let doc_index = total - 1 - row;
            let Some(node) = editor.doc.nodes.get(doc_index) else {
                continue;
            };
            let Some(row_rect) = layout_now.layer_row_rect(visible_index) else {
                continue;
            };
            let selected = self.sorted_selection.binary_search(&node.id).is_ok();
            let hovered = rect_contains(row_rect, editor.pointer);
            if selected {
                self.ui.canvas().rect(row_rect, ROW_SELECTED)?;
            } else if hovered {
                self.ui.canvas().rect(row_rect, ROW_HOVER)?;
            }
            let depth = usize::from(self.depths.get(doc_index).copied().unwrap_or(0));
            let indent = depth as f32 * 14.;
            // Eye toggle.
            if let Some(eye) = layout_now.layer_eye_rect(visible_index) {
                let color = if node.visible { TEXT } else { GUIDES_NONE };
                self.ui.canvas().rect(
                    Rect::new(eye.origin.x + 3., eye.origin.y + 6., 14., 8.),
                    color,
                )?;
                self.ui.canvas().rect(
                    Rect::new(eye.origin.x + 8., eye.origin.y + 8., 4., 4.),
                    PANEL_BG,
                )?;
                if !node.visible {
                    crate::render::stroke_segment(
                        &mut self.ui,
                        Vec2::new(eye.origin.x + 2., eye.origin.y + 17.),
                        Vec2::new(eye.origin.x + 18., eye.origin.y + 3.),
                        1.5,
                        GUIDES_NONE,
                    )?;
                }
            }
            let glyph = match &node.kind {
                Kind::Rect => "R",
                Kind::Ellipse => "O",
                Kind::Line => "L",
                Kind::Polygon { .. } => "P",
                Kind::Star { .. } => "S",
                Kind::Path { .. } => "B",
                Kind::Text { .. } => "T",
                Kind::Image => "I",
                Kind::Frame => "F",
                Kind::Group => "G",
            };
            font.draw(
                &mut self.ui,
                glyph,
                row_rect.origin.x + 30. + indent,
                row_rect.origin.y + 9.,
                1.,
                if selected { TEXT } else { TEXT_DIM },
            )?;
            let name_x = row_rect.origin.x + 46. + indent;
            let name_w = row_rect.origin.x + row_rect.size.width - PAD - name_x;
            draw_fitted(
                &mut self.ui,
                font,
                &node.name,
                name_x,
                row_rect.origin.y + 9.,
                1.,
                name_w,
                if node.visible { TEXT } else { TEXT_DIM },
            )?;
        }
        // Scroll thumb.
        if total > visible_rows && visible_rows > 0 {
            let rows = layout_now.layers_rows_rect().expect("layers present");
            let track_h = rows.size.height;
            let thumb_h = (track_h * visible_rows as f32 / total as f32).clamp(8., track_h);
            let span = total.saturating_sub(visible_rows) as f32;
            let offset = if span <= 0. {
                0.
            } else {
                (track_h - thumb_h) * editor.layer_scroll as f32 / span
            };
            self.ui.canvas().rect(
                Rect::new(
                    panel.origin.x + panel.size.width - 5.,
                    rows.origin.y + offset,
                    3.,
                    thumb_h,
                ),
                TEXT_DIM,
            )?;
        }
        Ok(())
    }

    fn field_value(&mut self, editor: &Editor, field: FieldId) {
        editor.write_field_text(field, &mut self.text_buf);
    }

    fn draw_inspector_field(
        &mut self,
        editor: &Editor,
        layout_now: Layout,
        field: FieldId,
        font: BitmapFont<'_>,
    ) -> DrawResult {
        let Some(rect) = layout_now.inspector_field_rect(field) else {
            return Ok(());
        };
        let focused = editor.focus == Focus::Field(field);
        let enabled = editor.field_applicable(field);
        if focused {
            draw_field(
                &mut self.ui,
                font,
                rect,
                &editor.edit_buffer,
                FieldState {
                    focused: true,
                    selection: editor.field_edit.range(editor.edit_buffer.len()),
                    caret: Some(editor.field_edit.caret),
                    error: editor.field_error,
                    enabled,
                },
            )?;
            return Ok(());
        }
        self.field_value(editor, field);
        let value = std::mem::take(&mut self.text_buf);
        draw_field(
            &mut self.ui,
            font,
            rect,
            &value,
            FieldState {
                focused: false,
                selection: (0, 0),
                caret: None,
                error: false,
                enabled,
            },
        )?;
        self.text_buf = value;
        Ok(())
    }

    fn draw_slider(
        &mut self,
        editor: &Editor,
        layout_now: Layout,
        kind: SliderKind,
        font: BitmapFont<'_>,
    ) -> DrawResult {
        let _ = font;
        let Some(track) = layout_now.inspector_slider_rect(kind) else {
            return Ok(());
        };
        let frac = match (kind, editor.single()) {
            (SliderKind::Opacity, Some(node)) => f32::from(node.opacity) / 255.,
            (SliderKind::Radius, Some(node)) => {
                let max_radius = (node.xform.size.x.min(node.xform.size.y) * 0.5).max(0.01);
                (node.corner_radius / max_radius).clamp(0., 1.)
            }
            _ => 0.,
        };
        self.ui.canvas().rect(track, FIELD_BG)?;
        self.ui.canvas().rect(
            Rect::new(
                track.origin.x,
                track.origin.y,
                track.size.width * frac,
                track.size.height,
            ),
            SELECT,
        )?;
        let knob_x = track.origin.x + track.size.width * frac;
        self.ui
            .canvas()
            .rect(Rect::new(knob_x - 4., track.origin.y - 4., 8., 14.), TEXT)?;
        Ok(())
    }

    fn draw_swatch_grid(
        &mut self,
        editor: &Editor,
        layout_now: Layout,
        fill: bool,
        font: BitmapFont<'_>,
    ) -> DrawResult {
        let _ = font;
        let current = editor.single().and_then(|node| {
            if fill {
                node.fill
            } else {
                node.stroke.map(|stroke| stroke.color)
            }
        });
        for (index, color) in SWATCHES.iter().enumerate() {
            let Some(rect) = layout_now.swatch_rect(fill, index) else {
                continue;
            };
            self.ui.canvas().rect(rect, *color)?;
            if current == Some(*color) {
                border(&mut self.ui, rect, SELECT)?;
            } else {
                border(&mut self.ui, rect, PANEL_EDGE)?;
            }
        }
        Ok(())
    }

    fn draw_preview_box(&mut self, rect: Rect, color: Option<Color>) -> DrawResult {
        match color {
            Some(color) => {
                self.ui.canvas().rect(rect, color)?;
            }
            None => {
                self.ui.canvas().rect(rect, FIELD_BG)?;
                crate::render::stroke_segment(
                    &mut self.ui,
                    Vec2::new(rect.origin.x + 3., rect.origin.y + 3.),
                    Vec2::new(
                        rect.origin.x + rect.size.width - 3.,
                        rect.origin.y + rect.size.height - 3.,
                    ),
                    1.5,
                    ERROR,
                )?;
            }
        }
        border(&mut self.ui, rect, PANEL_EDGE)
    }

    fn draw_inspector(
        &mut self,
        editor: &Editor,
        layout_now: Layout,
        font: BitmapFont<'_>,
    ) -> DrawResult {
        let Some(panel) = layout_now.inspector else {
            return Ok(());
        };
        self.ui.canvas().rect(panel, PANEL_BG)?;
        self.ui.canvas().rect(
            Rect::new(panel.origin.x, panel.origin.y, 1., panel.size.height),
            PANEL_EDGE,
        )?;
        let x = panel.origin.x + PAD;
        let y = panel.origin.y;
        let w = panel.size.width - PAD * 2.;
        let half = (w - 8.) * 0.5;
        self.text_buf.clear();
        {
            use std::fmt::Write as _;
            match editor.selection.len() {
                0 => {
                    let _ = write!(self.text_buf, "Document");
                }
                1 => {
                    let _ = write!(self.text_buf, "Design");
                }
                count => {
                    let _ = write!(self.text_buf, "{count} objects");
                }
            }
        }
        {
            let title = std::mem::take(&mut self.text_buf);
            font.draw(&mut self.ui, &title, x, y + 8., 1., TEXT)?;
            self.text_buf = title;
        }
        self.text_buf.clear();
        // Name + position.
        self.draw_inspector_field(editor, layout_now, FieldId::NodeName, font)?;
        section_label(&mut self.ui, font, "Position", x, y + 60., TEXT_DIM)?;
        font.draw(&mut self.ui, "X", x, y + 82., 1., TEXT_DIM)?;
        font.draw(&mut self.ui, "Y", x + half + 8., y + 82., 1., TEXT_DIM)?;
        for field in [FieldId::X, FieldId::Y, FieldId::Rotation] {
            self.draw_inspector_field(editor, layout_now, field, font)?;
        }
        font.draw(&mut self.ui, "Rot", x, y + 110., 1., TEXT_DIM)?;
        // Size.
        section_label(&mut self.ui, font, "Size", x, y + 136., TEXT_DIM)?;
        font.draw(&mut self.ui, "W", x, y + 158., 1., TEXT_DIM)?;
        font.draw(&mut self.ui, "H", x + half + 8., y + 158., 1., TEXT_DIM)?;
        for field in [FieldId::W, FieldId::H] {
            self.draw_inspector_field(editor, layout_now, field, font)?;
        }
        if y + 228. > panel.origin.y + panel.size.height {
            return Ok(());
        }
        // Opacity.
        section_label(&mut self.ui, font, "Opacity", x, y + 184., TEXT_DIM)?;
        self.draw_slider(editor, layout_now, SliderKind::Opacity, font)?;
        self.draw_inspector_field(editor, layout_now, FieldId::Opacity, font)?;
        if y + 320. > panel.origin.y + panel.size.height {
            return Ok(());
        }
        // Fill.
        section_label(&mut self.ui, font, "Fill", x, y + 232., TEXT_DIM)?;
        if let Some(rect) = layout_now.fill_preview_rect() {
            let color = editor.single().and_then(|node| node.fill);
            self.draw_preview_box(rect, color)?;
        }
        if let Some(rect) = layout_now.inspector_button_rect(InspectorButton::FillNone) {
            draw_button(
                &mut self.ui,
                font,
                rect,
                "None",
                editor.single().is_some(),
                false,
            )?;
        }
        self.draw_swatch_grid(editor, layout_now, true, font)?;
        if y + 410. > panel.origin.y + panel.size.height {
            return Ok(());
        }
        // Stroke.
        section_label(&mut self.ui, font, "Stroke", x, y + 322., TEXT_DIM)?;
        if let Some(rect) = layout_now.stroke_preview_rect() {
            let color = editor
                .single()
                .and_then(|node| node.stroke.map(|stroke| stroke.color));
            self.draw_preview_box(rect, color)?;
        }
        font.draw(&mut self.ui, "W", x + 92., y + 346., 1., TEXT_DIM)?;
        self.draw_inspector_field(editor, layout_now, FieldId::StrokeWidth, font)?;
        if let Some(rect) = layout_now.inspector_button_rect(InspectorButton::StrokeNone) {
            draw_button(
                &mut self.ui,
                font,
                rect,
                "None",
                editor.single().is_some(),
                false,
            )?;
        }
        self.draw_swatch_grid(editor, layout_now, false, font)?;
        if y + 456. > panel.origin.y + panel.size.height {
            return Ok(());
        }
        // Radius.
        section_label(&mut self.ui, font, "Corner radius", x, y + 412., TEXT_DIM)?;
        self.draw_slider(editor, layout_now, SliderKind::Radius, font)?;
        self.draw_inspector_field(editor, layout_now, FieldId::Radius, font)?;
        if y + 532. > panel.origin.y + panel.size.height {
            return Ok(());
        }
        // Text.
        section_label(&mut self.ui, font, "Text", x, y + 460., TEXT_DIM)?;
        font.draw(&mut self.ui, "Size", x, y + 482., 1., TEXT_DIM)?;
        self.draw_inspector_field(editor, layout_now, FieldId::FontSize, font)?;
        let text_align = match editor.single().map(|node| &node.kind) {
            Some(Kind::Text { align, .. }) => Some(*align),
            _ => None,
        };
        for (button, label, mode) in [
            (InspectorButton::TextLeft, "L", crate::model::Align::Left),
            (
                InspectorButton::TextCenter,
                "C",
                crate::model::Align::Center,
            ),
            (InspectorButton::TextRight, "R", crate::model::Align::Right),
        ] {
            if let Some(rect) = layout_now.inspector_button_rect(button) {
                draw_button(
                    &mut self.ui,
                    font,
                    rect,
                    label,
                    text_align.is_some(),
                    text_align == Some(mode),
                )?;
            }
        }
        self.draw_inspector_field(editor, layout_now, FieldId::TextContent, font)?;
        if y + 656. > panel.origin.y + panel.size.height {
            return Ok(());
        }
        // Arrange sits below the expanded text field (504..576).
        section_label(&mut self.ui, font, "Arrange", x, y + 584., TEXT_DIM)?;
        let single = editor.single().is_some();
        for (button, label, enabled) in [
            (InspectorButton::BringForward, "Fwd", single),
            (InspectorButton::SendBackward, "Back", single),
            (
                InspectorButton::Duplicate,
                "Dup",
                !editor.selection.is_empty(),
            ),
            (InspectorButton::Group, "Group", editor.selection.len() >= 2),
            (InspectorButton::Ungroup, "Ungroup", single),
            (InspectorButton::Delete, "Del", !editor.selection.is_empty()),
        ] {
            let enabled = enabled
                && (button != InspectorButton::Ungroup
                    || editor
                        .single()
                        .is_some_and(|node| matches!(node.kind, Kind::Group)));
            if let Some(rect) = layout_now.inspector_button_rect(button) {
                draw_button(&mut self.ui, font, rect, label, enabled, false)?;
            }
        }
        if y + 734. > panel.origin.y + panel.size.height {
            return Ok(());
        }
        // Align and distribute.
        section_label(&mut self.ui, font, "Align", x, y + 660., TEXT_DIM)?;
        let multi = editor.selection.len() >= 2;
        for (mode, label) in [
            (crate::editor::AlignMode::Left, "L"),
            (crate::editor::AlignMode::CenterX, "C"),
            (crate::editor::AlignMode::Right, "R"),
            (crate::editor::AlignMode::Top, "T"),
            (crate::editor::AlignMode::CenterY, "M"),
            (crate::editor::AlignMode::Bottom, "B"),
        ] {
            if let Some(rect) = layout_now.inspector_button_rect(InspectorButton::Align(mode)) {
                draw_button(&mut self.ui, font, rect, label, multi, false)?;
            }
        }
        for (button, label, enabled) in [
            (
                InspectorButton::DistributeH,
                "Dist H",
                editor.selection.len() >= 3,
            ),
            (
                InspectorButton::DistributeV,
                "Dist V",
                editor.selection.len() >= 3,
            ),
        ] {
            if let Some(rect) = layout_now.inspector_button_rect(button) {
                draw_button(&mut self.ui, font, rect, label, enabled, false)?;
            }
        }
        Ok(())
    }
}
