use crate::editor::{AlignMode, FieldId, Tool};
use crate::model::Vec2;
use risco::Rect;

pub const TOPBAR_H: f32 = 40.;
pub const TOOLBAR_W: f32 = 56.;
pub const PANEL_W: f32 = 232.;
pub const INSPECTOR_W: f32 = 264.;
pub const TOOL_BUTTON: f32 = 40.;
pub const TOOL_GAP: f32 = 6.;
pub const TOOL_TOP: f32 = 8.;
pub const ROW_H: f32 = 26.;
pub const FIELD_H: f32 = 24.;
pub const PAD: f32 = 12.;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    pub size: [f32; 2],
    pub topbar: Rect,
    pub toolbar: Rect,
    pub layers: Option<Rect>,
    pub inspector: Option<Rect>,
    pub canvas: Rect,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TopButton {
    Undo,
    Redo,
    Snap,
    Save,
    Open,
    Export,
    ZoomOut,
    ZoomPct,
    ZoomIn,
    Fit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SliderKind {
    Opacity,
    Radius,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InspectorButton {
    BringForward,
    SendBackward,
    Duplicate,
    Group,
    Ungroup,
    Delete,
    Align(AlignMode),
    DistributeH,
    DistributeV,
    TextLeft,
    TextCenter,
    TextRight,
    FillNone,
    StrokeNone,
}

impl Layout {
    pub fn canvas_origin(&self) -> Vec2 {
        Vec2::new(self.canvas.origin.x, self.canvas.origin.y)
    }

    pub fn canvas_size(&self) -> Vec2 {
        Vec2::new(self.canvas.size.width, self.canvas.size.height)
    }

    pub fn in_canvas(&self, point: Vec2) -> bool {
        point.x >= self.canvas.origin.x
            && point.y >= self.canvas.origin.y
            && point.x < self.canvas.origin.x + self.canvas.size.width
            && point.y < self.canvas.origin.y + self.canvas.size.height
    }

    pub fn in_toolbar(&self, point: Vec2) -> bool {
        rect_contains(self.toolbar, point) && self.toolbar.size.width > 0.
    }

    pub fn in_layers(&self, point: Vec2) -> bool {
        self.layers.is_some_and(|rect| rect_contains(rect, point))
    }

    pub fn in_inspector(&self, point: Vec2) -> bool {
        self.inspector
            .is_some_and(|rect| rect_contains(rect, point))
    }

    pub fn in_topbar(&self, point: Vec2) -> bool {
        rect_contains(self.topbar, point) && self.topbar.size.height > 0.
    }

    pub fn in_chrome(&self, point: Vec2) -> bool {
        self.in_toolbar(point)
            || self.in_layers(point)
            || self.in_inspector(point)
            || self.in_topbar(point)
    }

    pub fn tool_button_rect(&self, tool: Tool) -> Option<Rect> {
        if self.toolbar.size.width <= 0. {
            return None;
        }
        let index = Tool::ORDER
            .iter()
            .position(|candidate| *candidate == tool)?;
        let x = self.toolbar.origin.x + (self.toolbar.size.width - TOOL_BUTTON) * 0.5;
        let y = self.toolbar.origin.y + TOOL_TOP + index as f32 * (TOOL_BUTTON + TOOL_GAP);
        if y + TOOL_BUTTON > self.size[1] {
            return None;
        }
        Some(Rect::new(x, y, TOOL_BUTTON, TOOL_BUTTON))
    }

    pub fn tool_at(&self, point: Vec2) -> Option<Tool> {
        Tool::ORDER.iter().copied().find(|tool| {
            self.tool_button_rect(*tool)
                .is_some_and(|rect| rect_contains(rect, point))
        })
    }

    pub fn doc_name_rect(&self) -> Rect {
        let x = self.topbar.origin.x + PAD;
        let y = self.topbar.origin.y + (self.topbar.size.height - 26.) * 0.5;
        let zoom_left = self.topbar.origin.x + self.topbar.size.width - PAD - 190.;
        let width = if x + 180. > zoom_left { 0. } else { 180. };
        Rect::new(x, y.max(self.topbar.origin.y), width, 26.)
    }

    pub fn top_button_rect(&self, button: TopButton) -> Rect {
        let y = self.topbar.origin.y + (self.topbar.size.height - 26.) * 0.5;
        let right = self.topbar.origin.x + self.topbar.size.width;
        let (x, w) = match button {
            TopButton::Undo => (self.topbar.origin.x + PAD + 192., 52.),
            TopButton::Redo => (self.topbar.origin.x + PAD + 248., 52.),
            TopButton::Snap => (self.topbar.origin.x + PAD + 304., 52.),
            TopButton::Save => (self.topbar.origin.x + PAD + 360., 52.),
            TopButton::Open => (self.topbar.origin.x + PAD + 416., 52.),
            TopButton::Export => (self.topbar.origin.x + PAD + 472., 64.),
            TopButton::Fit => (right - PAD - 52., 52.),
            TopButton::ZoomIn => (right - PAD - 108., 26.),
            TopButton::ZoomPct => (right - PAD - 164., 56.),
            TopButton::ZoomOut => (right - PAD - 190., 26.),
        };
        // Narrow windows: left controls that would collide with the
        // zoom cluster hide instead of overlapping it. A zero-width
        // rect draws nothing and never contains the pointer.
        let zoom_left = right - PAD - 190.;
        let hidden = matches!(
            button,
            TopButton::Undo
                | TopButton::Redo
                | TopButton::Snap
                | TopButton::Save
                | TopButton::Open
                | TopButton::Export
        ) && x + w > zoom_left;
        Rect::new(
            x,
            y.max(self.topbar.origin.y),
            if hidden { 0. } else { w },
            26.,
        )
    }

    pub fn layers_rows_rect(&self) -> Option<Rect> {
        self.layers.map(|panel| {
            Rect::new(
                panel.origin.x,
                panel.origin.y + 36.,
                panel.size.width,
                (panel.size.height - 36.).max(0.),
            )
        })
    }

    pub fn layer_row_rect(&self, visible_index: usize) -> Option<Rect> {
        let rows = self.layers_rows_rect()?;
        let y = rows.origin.y + visible_index as f32 * ROW_H;
        if y + ROW_H > rows.origin.y + rows.size.height {
            return None;
        }
        Some(Rect::new(rows.origin.x, y, rows.size.width, ROW_H))
    }

    pub fn layer_eye_rect(&self, visible_index: usize) -> Option<Rect> {
        let row = self.layer_row_rect(visible_index)?;
        Some(Rect::new(row.origin.x + 6., row.origin.y + 3., 20., 20.))
    }

    pub fn layer_visible_rows(&self) -> usize {
        self.layers_rows_rect()
            .map_or(0, |rows| (rows.size.height / ROW_H) as usize)
    }

    /// Panel height a section needs before `draw_inspector` paints
    /// it. Hit rects use the same gates, so a control hidden by a
    /// short window cannot act from blank panel space.
    fn section_visible(&self, needed: f32) -> bool {
        self.inspector
            .is_some_and(|panel| panel.size.height >= needed)
    }

    /// Fixed inspector geometry. Sections always occupy the same rows
    /// whether or not the selection can use them, so hit rects stay
    /// stable while the selection changes.
    pub fn inspector_field_rect(&self, field: FieldId) -> Option<Rect> {
        let needed = match field {
            FieldId::Opacity => 228.,
            FieldId::StrokeWidth => 410.,
            FieldId::Radius => 456.,
            FieldId::FontSize | FieldId::TextContent => 532.,
            _ => 0.,
        };
        if !self.section_visible(needed) {
            return None;
        }
        let panel = self.inspector?;
        let x = panel.origin.x + PAD;
        let w = panel.size.width - PAD * 2.;
        let half = (w - 8.) * 0.5;
        let y = panel.origin.y;
        let (field_y, field_x, field_w) = match field {
            FieldId::NodeName | FieldId::DocName => (y + 28., x, w),
            FieldId::X => (y + 76., x + 14., half - 14.),
            FieldId::Y => (y + 76., x + half + 22., half - 14.),
            FieldId::Rotation => (y + 104., x + 64., w - 64.),
            FieldId::W => (y + 152., x + 14., half - 14.),
            FieldId::H => (y + 152., x + half + 22., half - 14.),
            FieldId::Opacity => (y + 200., x + w - 62., 62.),
            FieldId::Radius => (y + 428., x + w - 62., 62.),
            FieldId::StrokeWidth => (y + 338., x + 108., 62.),
            FieldId::FontSize => (y + 476., x + 80., 54.),
            FieldId::TextContent => (y + 504., x, w),
        };
        let field_h = if field == FieldId::TextContent {
            FIELD_H * 3.
        } else {
            FIELD_H
        };
        if field_y + field_h > panel.origin.y + panel.size.height {
            return None;
        }
        Some(Rect::new(field_x, field_y, field_w, field_h))
    }

    pub fn inspector_slider_rect(&self, kind: SliderKind) -> Option<Rect> {
        let needed = match kind {
            SliderKind::Opacity => 228.,
            SliderKind::Radius => 456.,
        };
        if !self.section_visible(needed) {
            return None;
        }
        let panel = self.inspector?;
        let x = panel.origin.x + PAD;
        let w = panel.size.width - PAD * 2.;
        let y = match kind {
            SliderKind::Opacity => panel.origin.y + 200.,
            SliderKind::Radius => panel.origin.y + 428.,
        };
        Some(Rect::new(x, y + 9., w - 70., 6.))
    }

    pub fn swatch_rect(&self, fill: bool, index: usize) -> Option<Rect> {
        if !self.section_visible(if fill { 320. } else { 410. }) {
            return None;
        }
        let panel = self.inspector?;
        let x = panel.origin.x + PAD;
        let w = panel.size.width - PAD * 2.;
        let base_y = if fill {
            panel.origin.y + 276.
        } else {
            panel.origin.y + 366.
        };
        let cell_w = w / 6.;
        let col = index % 6;
        let row = index / 6;
        Some(Rect::new(
            x + col as f32 * cell_w + 1.,
            base_y + row as f32 * 20.,
            cell_w - 2.,
            18.,
        ))
    }

    pub fn inspector_button_rect(&self, button: InspectorButton) -> Option<Rect> {
        let needed = match button {
            InspectorButton::FillNone => 320.,
            InspectorButton::StrokeNone => 410.,
            InspectorButton::TextLeft
            | InspectorButton::TextCenter
            | InspectorButton::TextRight => 532.,
            InspectorButton::BringForward
            | InspectorButton::SendBackward
            | InspectorButton::Duplicate
            | InspectorButton::Group
            | InspectorButton::Ungroup
            | InspectorButton::Delete => 656.,
            InspectorButton::Align(_)
            | InspectorButton::DistributeH
            | InspectorButton::DistributeV => 734.,
        };
        if !self.section_visible(needed) {
            return None;
        }
        let panel = self.inspector?;
        let x = panel.origin.x + PAD;
        let w = panel.size.width - PAD * 2.;
        let third = (w - 12.) / 3.;
        let half = (w - 6.) * 0.5;
        let six = (w - 25.) / 6.;
        let (bx, by, bw) = match button {
            InspectorButton::FillNone => (x + 36., panel.origin.y + 248., 64.),
            InspectorButton::StrokeNone => (x + 178., panel.origin.y + 338., 64.),
            InspectorButton::TextLeft => (x + 142., panel.origin.y + 476., 30.),
            InspectorButton::TextCenter => (x + 176., panel.origin.y + 476., 30.),
            InspectorButton::TextRight => (x + 210., panel.origin.y + 476., 30.),
            InspectorButton::BringForward => (x, panel.origin.y + 598., third),
            InspectorButton::SendBackward => (x + third + 6., panel.origin.y + 598., third),
            InspectorButton::Duplicate => (x + (third + 6.) * 2., panel.origin.y + 598., third),
            InspectorButton::Group => (x, panel.origin.y + 628., third),
            InspectorButton::Ungroup => (x + third + 6., panel.origin.y + 628., third),
            InspectorButton::Delete => (x + (third + 6.) * 2., panel.origin.y + 628., third),
            InspectorButton::Align(AlignMode::Left) => (x, panel.origin.y + 676., six),
            InspectorButton::Align(AlignMode::CenterX) => {
                (x + (six + 5.), panel.origin.y + 676., six)
            }
            InspectorButton::Align(AlignMode::Right) => {
                (x + (six + 5.) * 2., panel.origin.y + 676., six)
            }
            InspectorButton::Align(AlignMode::Top) => {
                (x + (six + 5.) * 3., panel.origin.y + 676., six)
            }
            InspectorButton::Align(AlignMode::CenterY) => {
                (x + (six + 5.) * 4., panel.origin.y + 676., six)
            }
            InspectorButton::Align(AlignMode::Bottom) => {
                (x + (six + 5.) * 5., panel.origin.y + 676., six)
            }
            InspectorButton::DistributeH => (x, panel.origin.y + 706., half),
            InspectorButton::DistributeV => (x + half + 6., panel.origin.y + 706., half),
        };
        if by + FIELD_H > panel.origin.y + panel.size.height {
            return None;
        }
        Some(Rect::new(bx, by, bw, FIELD_H))
    }

    pub fn fill_preview_rect(&self) -> Option<Rect> {
        if !self.section_visible(320.) {
            return None;
        }
        let panel = self.inspector?;
        Some(Rect::new(
            panel.origin.x + PAD,
            panel.origin.y + 248.,
            28.,
            24.,
        ))
    }

    pub fn stroke_preview_rect(&self) -> Option<Rect> {
        if !self.section_visible(410.) {
            return None;
        }
        let panel = self.inspector?;
        Some(Rect::new(
            panel.origin.x + PAD,
            panel.origin.y + 338.,
            28.,
            24.,
        ))
    }
}

pub fn rect_contains(rect: Rect, point: Vec2) -> bool {
    point.x >= rect.origin.x
        && point.y >= rect.origin.y
        && point.x < rect.origin.x + rect.size.width
        && point.y < rect.origin.y + rect.size.height
}

pub fn compute(size: [f32; 2]) -> Layout {
    let clean = |value: f32| {
        if value.is_finite() && value > 0. {
            value
        } else {
            0.
        }
    };
    let (width, height) = (clean(size[0]), clean(size[1]));
    let topbar_h = if height >= 220. { TOPBAR_H } else { 0. };
    let toolbar_w = if width >= 620. {
        TOOLBAR_W.min(width * 0.2)
    } else if width >= 320. {
        TOOLBAR_W
    } else {
        0.
    };
    let inspector_w = if width >= 980. { INSPECTOR_W } else { 0. };
    let layers_w = if width >= 1250. { PANEL_W } else { 0. };
    let body_h = (height - topbar_h).max(0.);
    let canvas_w = (width - toolbar_w - layers_w - inspector_w).max(0.);
    Layout {
        size: [width, height],
        topbar: Rect::new(0., 0., width, topbar_h),
        toolbar: Rect::new(0., topbar_h, toolbar_w, body_h),
        layers: (layers_w > 0.).then_some(Rect::new(toolbar_w, topbar_h, layers_w, body_h)),
        inspector: (inspector_w > 0.).then_some(Rect::new(
            width - inspector_w,
            topbar_h,
            inspector_w,
            body_h,
        )),
        canvas: Rect::new(toolbar_w + layers_w, topbar_h, canvas_w, body_h),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_splits_all_panels_on_a_wide_window() {
        let layout = compute([1440., 900.]);
        assert_eq!(layout.topbar.size.height, TOPBAR_H);
        assert_eq!(
            layout.canvas_origin(),
            Vec2::new(TOOLBAR_W + PANEL_W, TOPBAR_H)
        );
        assert_eq!(
            layout.canvas_size(),
            Vec2::new(1440. - TOOLBAR_W - PANEL_W - INSPECTOR_W, 900. - TOPBAR_H)
        );
        assert!(layout.in_layers(Vec2::new(100., 100.)));
        assert!(layout.in_inspector(Vec2::new(1400., 100.)));
        assert!(layout.in_topbar(Vec2::new(700., 10.)));
        assert!(layout.in_canvas(Vec2::new(400., 100.)));
        let rect = layout.tool_button_rect(Tool::Rect).unwrap();
        let center = Vec2::new(
            rect.origin.x + rect.size.width * 0.5,
            rect.origin.y + rect.size.height * 0.5,
        );
        assert_eq!(layout.tool_at(center), Some(Tool::Rect));
        assert!(layout.inspector_field_rect(FieldId::X).is_some());
        assert!(layout.swatch_rect(true, 5).is_some());
        assert!(
            layout
                .inspector_button_rect(InspectorButton::Align(AlignMode::Left))
                .is_some()
        );
    }

    #[test]
    fn narrow_windows_hide_panels_before_the_canvas() {
        let medium = compute([1100., 700.]);
        assert!(medium.layers.is_none());
        assert!(medium.inspector.is_some());
        let small = compute([800., 600.]);
        assert!(small.layers.is_none());
        assert!(small.inspector.is_none());
        assert!(small.toolbar.size.width > 0.);
        let tiny = compute([200., 120.]);
        assert_eq!(tiny.toolbar.size.width, 0.);
        assert_eq!(tiny.canvas_size(), Vec2::new(200., 120.));
    }

    #[test]
    fn narrow_topbar_hides_left_controls_instead_of_overlapping_zoom() {
        for width in [320., 500., 700., 900.] {
            let layout = compute([width, 600.]);
            let zoom = layout.top_button_rect(TopButton::ZoomOut);
            for button in [
                TopButton::Undo,
                TopButton::Redo,
                TopButton::Snap,
                TopButton::Save,
                TopButton::Open,
                TopButton::Export,
            ] {
                let rect = layout.top_button_rect(button);
                assert!(
                    rect.size.width == 0. || rect.origin.x + rect.size.width <= zoom.origin.x,
                    "{button:?} at width {width} overlaps zoom"
                );
            }
            let doc = layout.doc_name_rect();
            assert!(
                doc.size.width == 0. || doc.origin.x + doc.size.width <= zoom.origin.x,
                "doc name at width {width} overlaps zoom"
            );
        }
    }

    #[test]
    fn arrange_controls_sit_below_the_expanded_text_field() {
        let layout = compute([1440., 900.]);
        let text = layout.inspector_field_rect(FieldId::TextContent).unwrap();
        let fwd = layout
            .inspector_button_rect(InspectorButton::BringForward)
            .unwrap();
        assert!(fwd.origin.y >= text.origin.y + text.size.height);
    }

    #[test]
    fn inspector_sections_hidden_by_height_have_no_hit_rects() {
        // 648 tall: panel body 608, Arrange (needs 656) not drawn.
        let layout = compute([1440., 648.]);
        assert!(
            layout
                .inspector_button_rect(InspectorButton::Delete)
                .is_none()
        );
        assert!(
            layout
                .inspector_button_rect(InspectorButton::Align(AlignMode::Left))
                .is_none()
        );
        // Shorter still: Fill and Stroke sections hidden too.
        let short = compute([1440., 340.]);
        assert!(short.swatch_rect(true, 0).is_none());
        assert!(short.inspector_slider_rect(SliderKind::Radius).is_none());
        assert!(short.inspector_field_rect(FieldId::StrokeWidth).is_none());
    }
}
