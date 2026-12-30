#![cfg_attr(windows, windows_subsystem = "windows")]

use risco::{
    Color, DrawResult, Error, InputEvent, Key, Point, PointerAxis, PointerButton, Rect, RectRun,
    Scene,
};

const CLEAR: Color = [9, 16, 33, 255];
const GRID: Color = [44, 70, 97, 255];
const OUTLINE: Color = [238, 245, 255, 255];
const PALETTE: [Color; 6] = [
    [87, 248, 206, 255],
    [37, 168, 229, 255],
    [67, 95, 224, 255],
    [163, 126, 248, 255],
    [255, 134, 120, 255],
    [255, 193, 109, 255],
];
const MAX_SHAPES: usize = 64;
const MIN_SIZE: f32 = 16.;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Shape {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    color: Color,
}

struct Editor {
    shapes: Vec<Shape>,
    drawn: Vec<Shape>,
    // One run handle covers the shapes tracked in draw order.
    rects: Option<RectRun>,
    selected: Option<usize>,
    drag: Option<[f32; 2]>,
    pointer: [f32; 2],
    left_shift: bool,
    right_shift: bool,
    // Selection and size as of the last present. A wakeup whose
    // events leave all three snapshots unchanged drew nothing new,
    // so the frame stays on screen without presenting again.
    presented_selected: Option<usize>,
    presented_size: [f32; 2],
}

fn main() -> DrawResult {
    let mut editor = Editor::new();
    run(c"Risco editor", [640, 400], |frame, scene| {
        for &event in frame.events {
            editor.handle(event, frame.size);
        }
        let control = editor.control(frame.size);
        if control == risco::Control::Skip {
            return Ok(control);
        }
        editor.draw(scene, frame.size)?;
        editor.presented_selected = editor.selected;
        editor.presented_size = frame.size;
        Ok(control)
    })
}

impl Editor {
    fn new() -> Self {
        let mut shapes = Vec::new();
        for (i, (x, y, w, h)) in [
            (32., 32., 120., 72.),
            (200., 48., 96., 96.),
            (360., 120., 140., 64.),
            (96., 220., 88., 88.),
            (420., 260., 120., 72.),
        ]
        .into_iter()
        .enumerate()
        {
            shapes.push(Shape {
                x,
                y,
                w,
                h,
                color: PALETTE[i % PALETTE.len()],
            });
        }
        Self {
            shapes,
            drawn: Vec::new(),
            rects: None,
            selected: None,
            drag: None,
            pointer: [0.; 2],
            left_shift: false,
            right_shift: false,
            presented_selected: None,
            presented_size: [0.; 2],
        }
    }

    fn control(&self, size: [f32; 2]) -> risco::Control {
        if !self.dirty(size) {
            risco::Control::Skip
        } else if self.drag.is_some() {
            // Requesting the next frame paces drag presents to the
            // compositor instead of presenting per motion event.
            // Input queued meanwhile drains at the callback, so the
            // shape still lands on the latest pointer position.
            risco::Control::Animate
        } else {
            risco::Control::Wait
        }
    }

    fn dirty(&self, size: [f32; 2]) -> bool {
        self.shapes != self.drawn
            || self.selected != self.presented_selected
            || size != self.presented_size
    }

    fn hit(&self, [x, y]: [f32; 2]) -> Option<usize> {
        // Reverse order keeps the last drawn shape on top.
        self.shapes.iter().rposition(|shape| {
            Rect::new(shape.x, shape.y, shape.w, shape.h).contains(Point { x, y })
        })
    }

    fn clamp(shape: &mut Shape, [w, h]: [f32; 2]) {
        shape.w = shape.w.clamp(MIN_SIZE, w.max(MIN_SIZE));
        shape.h = shape.h.clamp(MIN_SIZE, h.max(MIN_SIZE));
        shape.x = shape.x.clamp(0., (w - shape.w).max(0.));
        shape.y = shape.y.clamp(0., (h - shape.h).max(0.));
    }

    fn selected_shape(&mut self) -> Option<&mut Shape> {
        self.selected.and_then(|i| self.shapes.get_mut(i))
    }

    fn shift_held(&self) -> bool {
        self.left_shift || self.right_shift
    }

    fn cycle_color(shape: &mut Shape) {
        let next = PALETTE
            .iter()
            .position(|&color| color == shape.color)
            .map_or(0, |i| (i + 1) % PALETTE.len());
        shape.color = PALETTE[next];
    }

    fn cycle_selection(&mut self, reverse: bool) {
        if self.shapes.is_empty() {
            self.selected = None;
            return;
        }
        let next = match self.selected {
            None if reverse => self.shapes.len() - 1,
            None => 0,
            Some(i) if reverse => (i + self.shapes.len() - 1) % self.shapes.len(),
            Some(i) => (i + 1) % self.shapes.len(),
        };
        self.selected = Some(next);
    }

    fn remove_selected(&mut self) {
        let Some(index) = self.selected else {
            return;
        };
        if index >= self.shapes.len() {
            self.selected = None;
            return;
        }
        self.shapes.remove(index);
        self.drag = None;
        self.selected = if self.shapes.is_empty() {
            None
        } else {
            Some(index.min(self.shapes.len() - 1))
        };
    }

    fn duplicate_selected(&mut self, size: [f32; 2]) {
        let Some(index) = self.selected else { return };
        let Some(mut copy) = self.shapes.get(index).copied() else {
            return;
        };
        if self.shapes.len() >= MAX_SHAPES {
            return;
        }
        copy.x += 16.;
        copy.y += 16.;
        Self::clamp(&mut copy, size);
        self.shapes.insert(index + 1, copy);
        self.selected = Some(index + 1);
    }

    fn handle(&mut self, event: InputEvent, size: [f32; 2]) {
        match event {
            InputEvent::PointerEnter { position } | InputEvent::PointerMotion { position } => {
                self.pointer = position;
                if let (Some(grab), Some(shape)) = (self.drag, self.selected_shape()) {
                    shape.x = position[0] - grab[0];
                    shape.y = position[1] - grab[1];
                    Self::clamp(shape, size);
                }
            }
            InputEvent::PointerLeave => self.drag = None,
            InputEvent::PointerButton {
                button: PointerButton::LEFT,
                pressed: true,
            } => match self.hit(self.pointer) {
                Some(index) => {
                    let shape = self.shapes[index];
                    self.selected = Some(index);
                    self.drag = Some([self.pointer[0] - shape.x, self.pointer[1] - shape.y]);
                }
                None => {
                    self.selected = None;
                    self.drag = None;
                }
            },
            InputEvent::PointerButton {
                button: PointerButton::LEFT,
                pressed: false,
            } => self.drag = None,
            InputEvent::PointerButton {
                button: PointerButton::RIGHT,
                pressed: true,
            } => {
                if let Some(index) = self.hit(self.pointer).or(self.selected) {
                    self.selected = Some(index);
                    if let Some(shape) = self.shapes.get_mut(index) {
                        Self::cycle_color(shape);
                    }
                }
            }
            InputEvent::PointerAxis { axis, value } => {
                let delta = value.clamp(-16., 16.);
                if let Some(shape) = self.selected_shape() {
                    match axis {
                        PointerAxis::VERTICAL => shape.h += delta,
                        PointerAxis::HORIZONTAL => shape.w += delta,
                        _ => {}
                    }
                    Self::clamp(shape, size);
                }
            }
            InputEvent::KeyboardEnter => {}
            InputEvent::KeyboardLeave | InputEvent::Reset => {
                self.drag = None;
                self.left_shift = false;
                self.right_shift = false;
            }
            // Held at focus time is state only. Held Delete, Enter or
            // Space must not run the action a fresh press would run.
            InputEvent::HeldKey { key } => match key {
                Key::LEFT_SHIFT => self.left_shift = true,
                Key::RIGHT_SHIFT => self.right_shift = true,
                _ => {}
            },
            InputEvent::Key { key, pressed } => {
                match key {
                    Key::LEFT_SHIFT => self.left_shift = pressed,
                    Key::RIGHT_SHIFT => self.right_shift = pressed,
                    _ => {}
                }
                if pressed {
                    self.key_action(key, size);
                }
            }
            _ => {}
        }
    }

    fn key_action(&mut self, key: Key, size: [f32; 2]) {
        match key {
            Key::TAB => self.cycle_selection(self.shift_held()),
            Key::DELETE | Key::BACKSPACE => self.remove_selected(),
            Key::ENTER => self.duplicate_selected(size),
            Key::LEFT | Key::RIGHT | Key::UP | Key::DOWN => {
                let step = if self.shift_held() { 16. } else { 4. };
                let delta = match key {
                    Key::LEFT => [-step, 0.],
                    Key::RIGHT => [step, 0.],
                    Key::UP => [0., -step],
                    _ => [0., step],
                };
                if let Some(shape) = self.selected_shape() {
                    shape.x += delta[0];
                    shape.y += delta[1];
                    Self::clamp(shape, size);
                }
            }
            Key::LEFT_BRACE | Key::RIGHT_BRACE | Key::MINUS | Key::EQUAL => {
                let delta = if matches!(key, Key::RIGHT_BRACE | Key::EQUAL) {
                    8.
                } else {
                    -8.
                };
                if let Some(shape) = self.selected_shape() {
                    if matches!(key, Key::LEFT_BRACE | Key::RIGHT_BRACE) {
                        shape.w += delta;
                    } else {
                        shape.h += delta;
                    }
                    Self::clamp(shape, size);
                }
            }
            Key::R => {
                if let Some(shape) = self.selected_shape() {
                    Self::cycle_color(shape);
                }
            }
            _ => {}
        }
    }

    fn draw(&mut self, scene: &mut Scene, [w, h]: [f32; 2]) -> DrawResult {
        scene.clear = CLEAR;
        let background = &mut scene.background;
        background.rect(8., 8., (w - 16.).max(0.), 2., GRID)?;
        background.rect(8., h - 10., (w - 16.).max(0.), 2., GRID)?;
        background.rect(8., 8., 2., (h - 16.).max(0.), GRID)?;
        background.rect(w - 10., 8., 2., (h - 16.).max(0.), GRID)?;
        if let Some(shape) = self.selected.and_then(|i| self.shapes.get(i)) {
            let (x, y) = (shape.x - 4., shape.y - 4.);
            let (bw, bh) = (shape.w + 8., shape.h + 8.);
            background.rect(x, y, bw, 3., OUTLINE)?;
            background.rect(x, y + bh - 3., bw, 3., OUTLINE)?;
            background.rect(x, y, 3., bh, OUTLINE)?;
            background.rect(x + bw - 3., y, 3., bh, OUTLINE)?;
        }

        let overlay = &mut scene.overlay;
        if self.drawn.len() != self.shapes.len() || overlay.vertices().is_empty() {
            overlay.clear();
            let run = overlay.canvas().track_rects(
                self.shapes
                    .iter()
                    .map(|shape| (Rect::new(shape.x, shape.y, shape.w, shape.h), shape.color)),
            )?;
            self.rects = Some(run);
            overlay.retain();
            self.drawn.clone_from(&self.shapes);
            return Ok(());
        }
        for (index, (shape, drawn)) in self.shapes.iter().zip(&self.drawn).enumerate() {
            if shape == drawn {
                continue;
            }
            let run = self.rects.ok_or(Error::InvalidHandle)?;
            let rect = run.get(index).ok_or(Error::InvalidHandle)?;
            if shape.color != drawn.color {
                overlay.set_color(rect, shape.color)?;
            }
            // Absolute placement. Incremental translates would drift
            // bits away from a fresh build over fractional drags.
            if shape.x != drawn.x || shape.y != drawn.y || shape.w != drawn.w || shape.h != drawn.h
            {
                overlay.set_rect(rect, Rect::new(shape.x, shape.y, shape.w, shape.h))?;
            }
        }
        self.drawn.clone_from(&self.shapes);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: [f32; 2] = [640., 400.];

    include!("shared/events.rs");

    fn press(editor: &mut Editor, which: Key) {
        editor.handle(key(which, true), SIZE);
        editor.handle(key(which, false), SIZE);
    }

    fn fresh_like(editor: &Editor) -> Editor {
        Editor {
            shapes: editor.shapes.clone(),
            selected: editor.selected,
            pointer: editor.pointer,
            left_shift: editor.left_shift,
            right_shift: editor.right_shift,
            presented_selected: editor.presented_selected,
            presented_size: editor.presented_size,
            ..Editor::new()
        }
    }

    #[test]
    fn dragging_moves_the_shape_and_clamps_to_the_window() {
        let mut editor = Editor::new();
        editor.handle(enter([40., 40.]), SIZE);
        editor.handle(button(PointerButton::LEFT, true), SIZE);
        assert_eq!(editor.selected, Some(0));
        editor.handle(motion([1000., 1000.]), SIZE);
        let shape = editor.shapes[0];
        assert_eq!([shape.x, shape.y], [SIZE[0] - shape.w, SIZE[1] - shape.h]);
        editor.handle(button(PointerButton::LEFT, false), SIZE);
        editor.handle(motion([40., 40.]), SIZE);
        assert_eq!(editor.shapes[0].x, SIZE[0] - shape.w);
    }

    #[test]
    fn pointer_leave_cancels_the_drag_but_keeps_the_selection() {
        let mut editor = Editor::new();
        editor.handle(enter([40., 40.]), SIZE);
        editor.handle(button(PointerButton::LEFT, true), SIZE);
        editor.handle(motion([100., 90.]), SIZE);
        let moved = editor.shapes[0];
        editor.handle(InputEvent::PointerLeave, SIZE);
        editor.handle(motion([300., 300.]), SIZE);
        assert_eq!(editor.selected, Some(0));
        assert_eq!([editor.shapes[0].x, editor.shapes[0].y], [moved.x, moved.y]);
    }

    #[test]
    fn clicking_empty_space_deselects() {
        let mut editor = Editor::new();
        editor.handle(enter([40., 40.]), SIZE);
        editor.handle(button(PointerButton::LEFT, true), SIZE);
        editor.handle(button(PointerButton::LEFT, false), SIZE);
        editor.handle(enter([600., 380.]), SIZE);
        editor.handle(button(PointerButton::LEFT, true), SIZE);
        assert_eq!(editor.selected, None);
    }

    #[test]
    fn the_topmost_shape_wins_and_right_click_cycles_its_color() {
        let mut editor = Editor::new();
        editor.shapes.push(Shape {
            x: 32.,
            y: 32.,
            w: 120.,
            h: 72.,
            color: PALETTE[0],
        });
        editor.handle(enter([40., 40.]), SIZE);
        editor.handle(button(PointerButton::LEFT, true), SIZE);
        assert_eq!(editor.selected, Some(5));
        editor.handle(button(PointerButton::LEFT, false), SIZE);
        editor.handle(button(PointerButton::RIGHT, true), SIZE);
        assert_eq!(editor.shapes[5].color, PALETTE[1]);
        assert_eq!(editor.shapes[0].color, PALETTE[0]);
    }

    #[test]
    fn tab_cycles_selection_and_shift_reverses_it() {
        let mut editor = Editor::new();
        press(&mut editor, Key::TAB);
        assert_eq!(editor.selected, Some(0));
        press(&mut editor, Key::TAB);
        assert_eq!(editor.selected, Some(1));
        editor.handle(key(Key::LEFT_SHIFT, true), SIZE);
        press(&mut editor, Key::TAB);
        assert_eq!(editor.selected, Some(0));
        editor.handle(key(Key::LEFT_SHIFT, false), SIZE);
        press(&mut editor, Key::TAB);
        assert_eq!(editor.selected, Some(1));
        editor.handle(InputEvent::KeyboardLeave, SIZE);
        assert!(!editor.shift_held());
    }

    #[test]
    fn releasing_one_shift_while_holding_the_other_keeps_shift_active() {
        let mut editor = Editor::new();
        press(&mut editor, Key::TAB);
        assert_eq!(editor.selected, Some(0));
        editor.handle(key(Key::LEFT_SHIFT, true), SIZE);
        editor.handle(key(Key::RIGHT_SHIFT, true), SIZE);
        editor.handle(key(Key::LEFT_SHIFT, false), SIZE);
        assert!(editor.shift_held());
        press(&mut editor, Key::TAB);
        assert_eq!(editor.selected, Some(editor.shapes.len() - 1));
        editor.handle(key(Key::RIGHT_SHIFT, false), SIZE);
        assert!(!editor.shift_held());
        press(&mut editor, Key::TAB);
        assert_eq!(editor.selected, Some(0));
    }

    #[test]
    fn arrows_nudge_resize_keys_and_scroll_respect_the_minimum_size() {
        let mut editor = Editor::new();
        press(&mut editor, Key::TAB);
        let before = editor.shapes[0];
        press(&mut editor, Key::RIGHT);
        assert_eq!(editor.shapes[0].x, before.x + 4.);
        editor.handle(key(Key::LEFT_SHIFT, true), SIZE);
        press(&mut editor, Key::DOWN);
        assert_eq!(editor.shapes[0].y, before.y + 16.);
        editor.handle(key(Key::LEFT_SHIFT, false), SIZE);
        press(&mut editor, Key::RIGHT_BRACE);
        assert_eq!(editor.shapes[0].w, before.w + 8.);
        press(&mut editor, Key::MINUS);
        assert_eq!(editor.shapes[0].h, before.h - 8.);
        for _ in 0..20 {
            press(&mut editor, Key::MINUS);
        }
        assert_eq!(editor.shapes[0].h, MIN_SIZE);
        editor.handle(axis(PointerAxis::VERTICAL, -100.), SIZE);
        assert_eq!(editor.shapes[0].h, MIN_SIZE);
        press(&mut editor, Key::R);
        assert_eq!(editor.shapes[0].color, PALETTE[1]);
    }

    #[test]
    fn delete_removes_the_selection_and_enter_duplicates_it() {
        let mut editor = Editor::new();
        press(&mut editor, Key::TAB);
        press(&mut editor, Key::TAB);
        let removed_color = editor.shapes[1].color;
        press(&mut editor, Key::DELETE);
        assert_eq!(editor.shapes.len(), 4);
        assert_eq!(editor.selected, Some(1));
        assert!(editor.shapes.iter().all(|s| s.color != removed_color));
        press(&mut editor, Key::ENTER);
        assert_eq!(editor.shapes.len(), 5);
        assert_eq!(editor.selected, Some(2));
        assert_eq!(editor.shapes[2].x, editor.shapes[1].x + 16.);
        press(&mut editor, Key::BACKSPACE);
        assert_eq!(editor.shapes.len(), 4);
    }

    #[test]
    fn duplication_stops_at_the_shape_limit() {
        let mut editor = Editor::new();
        while editor.shapes.len() < MAX_SHAPES {
            let shape = editor.shapes[0];
            editor.shapes.push(shape);
        }
        editor.selected = Some(0);
        press(&mut editor, Key::ENTER);
        assert_eq!(editor.shapes.len(), MAX_SHAPES);
    }

    #[test]
    fn retained_edits_match_a_fresh_build_after_drag_resize_delete_and_duplicate() {
        let mut editor = Editor::new();
        let mut scene = Scene::default();
        let batches: Vec<Vec<InputEvent>> = vec![
            vec![
                enter([40., 40.]),
                button(PointerButton::LEFT, true),
                motion([90., 80.]),
                button(PointerButton::LEFT, false),
            ],
            vec![key(Key::RIGHT_BRACE, true), key(Key::R, true)],
            vec![key(Key::ENTER, true)],
            vec![key(Key::DELETE, true)],
            vec![axis(PointerAxis::HORIZONTAL, 8.)],
        ];
        for batch in &batches {
            for &event in batch {
                editor.handle(event, SIZE);
            }
            scene.reset();
            editor.draw(&mut scene, SIZE).unwrap();
            let mut reference = Scene::default();
            let mut fresh = fresh_like(&editor);
            fresh.draw(&mut reference, SIZE).unwrap();
            assert_eq!(scene.overlay.vertices(), reference.overlay.vertices());
            assert_eq!(scene.background.vertices(), reference.background.vertices());
            assert_eq!(editor.drawn, editor.shapes);
        }
    }

    #[test]
    fn fractional_drags_match_a_fresh_build_bit_for_bit() {
        // Repeated fractional motion. Incremental vertex edits would
        // accumulate rounding drift against a fresh absolute build.
        let mut editor = Editor::new();
        let mut scene = Scene::default();
        editor.handle(enter([40., 40.]), SIZE);
        editor.handle(button(PointerButton::LEFT, true), SIZE);
        for step in 1..=40 {
            let position = [40. + step as f32 * 0.1, 40. + step as f32 * 0.37];
            editor.handle(motion(position), SIZE);
            scene.reset();
            editor.draw(&mut scene, SIZE).unwrap();
            let mut reference = Scene::default();
            let mut fresh = fresh_like(&editor);
            fresh.draw(&mut reference, SIZE).unwrap();
            assert_eq!(scene.overlay.vertices(), reference.overlay.vertices());
        }
        editor.handle(button(PointerButton::LEFT, false), SIZE);
    }

    #[test]
    fn reset_cancels_the_drag_and_the_held_shift() {
        let mut editor = Editor::new();
        editor.handle(enter([40., 40.]), SIZE);
        editor.handle(button(PointerButton::LEFT, true), SIZE);
        editor.handle(key(Key::LEFT_SHIFT, true), SIZE);
        let before = editor.shapes[0];
        editor.handle(InputEvent::Reset, SIZE);
        assert!(!editor.shift_held());
        editor.handle(motion([300., 300.]), SIZE);
        assert_eq!(
            [editor.shapes[0].x, editor.shapes[0].y],
            [before.x, before.y]
        );
        press(&mut editor, Key::RIGHT);
        assert_eq!(editor.shapes[0].x, before.x + 4.);
    }

    #[test]
    fn pure_motion_after_present_is_not_dirty() {
        let mut editor = Editor::new();
        // Simulate the state right after a present at SIZE.
        editor.drawn = editor.shapes.clone();
        editor.presented_selected = editor.selected;
        editor.presented_size = SIZE;
        editor.handle(enter([40., 40.]), SIZE);
        editor.handle(motion([100., 100.]), SIZE);
        assert!(!editor.dirty(SIZE));
        // Selecting through a press changes the outline.
        editor.handle(button(PointerButton::LEFT, true), SIZE);
        assert!(editor.dirty(SIZE));
        editor.drawn = editor.shapes.clone();
        editor.presented_selected = editor.selected;
        assert!(!editor.dirty(SIZE));
        // A drag motion that moves the shape is dirty, a resize is too.
        editor.handle(motion([120., 110.]), SIZE);
        assert!(editor.dirty(SIZE));
        editor.drawn = editor.shapes.clone();
        editor.presented_size = SIZE;
        assert!(!editor.dirty(SIZE));
        assert!(editor.dirty([800., SIZE[1]]));
    }

    #[test]
    fn control_skips_clean_skips_animates_dragging_and_waits_otherwise() {
        let mut editor = Editor::new();
        editor.drawn = editor.shapes.clone();
        editor.presented_selected = editor.selected;
        editor.presented_size = SIZE;
        editor.handle(enter([40., 40.]), SIZE);
        editor.handle(motion([100., 100.]), SIZE);
        assert!(matches!(editor.control(SIZE), risco::Control::Skip));
        // Pressing selects and starts a drag, so presents animate.
        editor.handle(button(PointerButton::LEFT, true), SIZE);
        assert!(matches!(editor.control(SIZE), risco::Control::Animate));
        editor.handle(motion([120., 110.]), SIZE);
        assert!(matches!(editor.control(SIZE), risco::Control::Animate));
        // Releasing ends the drag, so the final position waits.
        editor.handle(button(PointerButton::LEFT, false), SIZE);
        assert!(matches!(editor.control(SIZE), risco::Control::Wait));
        // After presenting that state, a clean wakeup skips again.
        editor.drawn = editor.shapes.clone();
        editor.presented_selected = editor.selected;
        editor.presented_size = SIZE;
        assert!(matches!(editor.control(SIZE), risco::Control::Skip));
    }

    #[test]
    fn keys_held_before_focus_report_state_without_actions() {
        let mut editor = Editor::new();
        press(&mut editor, Key::TAB);
        assert_eq!(editor.selected, Some(0));
        let shapes = editor.shapes.clone();
        for held in [Key::DELETE, Key::ENTER, Key::SPACE] {
            editor.handle(InputEvent::HeldKey { key: held }, SIZE);
        }
        assert_eq!(editor.shapes, shapes);
        assert_eq!(editor.selected, Some(0));
        editor.handle(held(Key::LEFT_SHIFT), SIZE);
        assert!(editor.shift_held());
        press(&mut editor, Key::TAB);
        assert_eq!(editor.selected, Some(editor.shapes.len() - 1));
        editor.handle(key(Key::LEFT_SHIFT, false), SIZE);
        assert!(!editor.shift_held());
    }
}

#[cfg(target_os = "macos")]
#[path = "support/apple.rs"]
mod apple;
#[cfg(target_os = "macos")]
use apple::run;
#[cfg(not(target_os = "macos"))]
use risco::run;
