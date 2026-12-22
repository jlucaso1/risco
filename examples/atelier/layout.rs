use crate::editor::Tool;
use crate::model::Vec2;
use risco::Rect;

pub const TOOLBAR_W: f32 = 56.;
pub const TOOL_BUTTON: f32 = 40.;
pub const TOOL_GAP: f32 = 6.;
pub const TOOL_TOP: f32 = 8.;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    pub size: [f32; 2],
    pub toolbar: Rect,
    pub canvas: Rect,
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
        self.toolbar.size.width > 0.
            && point.x >= self.toolbar.origin.x
            && point.y >= self.toolbar.origin.y
            && point.x < self.toolbar.origin.x + self.toolbar.size.width
            && point.y < self.toolbar.origin.y + self.toolbar.size.height
    }

    pub fn tool_button_rect(&self, tool: Tool) -> Option<Rect> {
        if self.toolbar.size.width <= 0. {
            return None;
        }
        let index = Tool::ORDER
            .iter()
            .position(|candidate| *candidate == tool)?;
        let x = self.toolbar.origin.x + (self.toolbar.size.width - TOOL_BUTTON) * 0.5;
        let y = TOOL_TOP + index as f32 * (TOOL_BUTTON + TOOL_GAP);
        if y + TOOL_BUTTON > self.size[1] {
            return None;
        }
        Some(Rect::new(x, y, TOOL_BUTTON, TOOL_BUTTON))
    }

    pub fn tool_at(&self, point: Vec2) -> Option<Tool> {
        Tool::ORDER.iter().copied().find(|tool| {
            self.tool_button_rect(*tool).is_some_and(|rect| {
                point.x >= rect.origin.x
                    && point.y >= rect.origin.y
                    && point.x < rect.origin.x + rect.size.width
                    && point.y < rect.origin.y + rect.size.height
            })
        })
    }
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
    let toolbar_w = if width >= 320. {
        TOOLBAR_W.min(width * 0.25)
    } else {
        0.
    };
    Layout {
        size: [width, height],
        toolbar: Rect::new(0., 0., toolbar_w, height),
        canvas: Rect::new(toolbar_w, 0., (width - toolbar_w).max(0.), height),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_splits_toolbar_from_canvas() {
        let layout = compute([900., 650.]);
        assert_eq!(layout.canvas_origin(), Vec2::new(TOOLBAR_W, 0.));
        assert_eq!(layout.canvas_size(), Vec2::new(900. - TOOLBAR_W, 650.));
        assert!(layout.in_toolbar(Vec2::new(20., 100.)));
        assert!(!layout.in_canvas(Vec2::new(20., 100.)));
        assert!(layout.in_canvas(Vec2::new(100., 100.)));
        let rect = layout.tool_button_rect(Tool::Rect).unwrap();
        let center = Vec2::new(
            rect.origin.x + rect.size.width * 0.5,
            rect.origin.y + rect.size.height * 0.5,
        );
        assert_eq!(layout.tool_at(center), Some(Tool::Rect));
    }

    #[test]
    fn tiny_windows_drop_the_toolbar() {
        let layout = compute([200., 120.]);
        assert_eq!(layout.toolbar.size.width, 0.);
        assert_eq!(layout.canvas_size(), Vec2::new(200., 120.));
        assert_eq!(layout.tool_at(Vec2::new(10., 10.)), None);
    }
}
