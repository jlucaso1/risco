use std::fmt::Write as _;

use risco::{
    Batch, BitmapFont, Camera, Color, Composition, DrawResult, Error, Event, Glyph, InputEvent,
    Key, Layer, Mark, PointerAxis, PointerButton, Rect, RectRun, with_window,
};

#[cfg(test)]
#[path = "../bench/alloc_meter.rs"]
mod alloc_meter;

#[cfg(test)]
use std::hint::black_box;

const CLEAR: Color = [9, 16, 33, 255];
const PANEL: Color = [18, 32, 52, 255];
const BAR: Color = [24, 44, 66, 255];
const TRACK: Color = [12, 22, 38, 255];
const ICE: Color = [220, 238, 255, 255];
const MINT: Color = [87, 248, 206, 255];
const PALETTE: [Color; 4] = [
    [38, 54, 78, 255],
    [37, 168, 229, 255],
    [255, 193, 109, 255],
    [255, 134, 120, 255],
];
const NAMES: [&str; 4] = ["livre", "ocupado", "manutenção", "bloqueado"];

// Only viewport cells enter the cells batch.
const COLS: usize = 128;
const ROWS: usize = 64;
const CELLS: usize = COLS * ROWS;
const MARGIN: f32 = 8.;
const PITCH_X: f32 = 18.;
const PITCH_Y: f32 = 16.;
const TEXT_SCALE: f32 = 2.;

const _: () = assert!(CELLS <= u16::MAX as usize);

#[derive(Clone, Copy, Default, PartialEq)]
struct Layout {
    cols: usize,
    rows: usize,
    pitch_x: f32,
    pitch_y: f32,
    grid_x: f32,
    grid_y: f32,
    grid_w: f32,
    grid_h: f32,
    header_h: f32,
    footer_h: f32,
    scale: f32,
    width: f32,
    height: f32,
}

fn layout(size: [f32; 2]) -> Layout {
    let clean = |v: f32| if v.is_finite() { v.max(0.) } else { 0. };
    let (width, height) = (clean(size[0]), clean(size[1]));
    let header_h = if height >= 180. {
        40.
    } else if height >= 110. {
        30.
    } else if height >= 64. {
        20.
    } else {
        0.
    };
    let footer_h = if height >= 180. {
        32.
    } else if height >= 110. {
        26.
    } else if height >= 64. {
        16.
    } else {
        0.
    };
    let scale = if header_h >= 30. { TEXT_SCALE } else { 1. };
    let grid_x = MARGIN;
    let grid_y = MARGIN + header_h + if header_h > 0. { 8. } else { 0. };
    let grid_bottom = height - MARGIN - footer_h - if footer_h > 0. { 8. } else { 0. };
    let grid_w = (width - 2. * MARGIN).max(0.);
    let grid_h = (grid_bottom - grid_y).max(0.);
    let pitch_x = PITCH_X.min(grid_w.max(1.));
    let pitch_y = PITCH_Y.min(grid_h.max(1.));
    let cols = ((grid_w / pitch_x.max(1.)) as usize).clamp(1, COLS);
    let rows = ((grid_h / pitch_y.max(1.)) as usize).clamp(1, ROWS);
    Layout {
        cols,
        rows,
        pitch_x,
        pitch_y,
        grid_x,
        grid_y,
        grid_w,
        grid_h,
        header_h,
        footer_h,
        scale,
        width,
        height,
    }
}

// Snap thumb start and end to pixel boundaries inside the snapped track.
// Length rounds to a positive size and the offset reaches the track ends.
fn thumb(start: f32, len: f32, visible: usize, total: usize, origin: usize) -> (f32, f32) {
    fn clamp_f32(value: f32, min: f32, max: f32) -> f32 {
        if value < min {
            min
        } else if value > max {
            max
        } else {
            value
        }
    }
    let track_start = start.round();
    let track_len = ((start + len).round() - track_start).max(0.);
    if track_len == 0. || total == 0 || visible == 0 {
        return (track_start, 0.);
    }
    let thumb_len = clamp_f32(
        (track_len * visible as f32 / total as f32).round(),
        1.,
        track_len,
    );
    let span = total.saturating_sub(visible);
    let travel = track_len - thumb_len;
    let offset = if span == 0 {
        0.
    } else {
        clamp_f32((travel * origin as f32 / span as f32).round(), 0., travel)
    };
    (track_start + offset, thumb_len)
}

fn initial_value(col: usize, row: usize) -> u8 {
    let rank = (col * 31 + row * 17 + (col * row) % 13) % 10;
    match rank {
        0..=4 => 0,
        5..=7 => 1,
        8 => 2,
        _ => 3,
    }
}

// Chrome under cells, then selection and text. Cells edit in place.
struct Timeline {
    values: [u8; CELLS],
    selected: (usize, usize),
    origin: (usize, usize),
    pointer: [f32; 2],
    drag: bool,
    left_shift: bool,
    right_shift: bool,
    cells: Batch,
    // One run handle covers the whole run of visible cells tracked in
    // rebuild order. Deriving a cell costs one bounds check, so the
    // timeline stores no per-cell handle table.
    cells_run: Option<RectRun>,
    chrome: Batch,
    selection: Batch,
    text: Batch,
    // Boundary before the status line. The title and footer before it
    // only change with the layout, so an edit rewinds to here and
    // redraws the status alone.
    text_status: Option<Mark>,
    built: bool,
    built_layout: Layout,
    built_origin: (usize, usize),
    built_selected: (usize, usize),
    built_value: u8,
    pending: [u16; risco::INPUT_QUEUE_CAPACITY],
    pending_len: usize,
    pending_overflow: bool,
    status: String,
    font: BitmapFont<'static>,
}

fn main() -> DrawResult {
    let font = BitmapFont::new(&GLYPHS, Some('?'))?;
    let mut app = Timeline::new(font);
    with_window::<4, _>(c"Risco | Timeline", [800, 520], |window, renderer| {
        let mut events = [InputEvent::PointerLeave; risco::INPUT_QUEUE_CAPACITY];
        while let Event::Redraw { size, .. } = window.wait()? {
            loop {
                let count = window.drain_input(&mut events);
                for &event in &events[..count] {
                    app.handle(event, size.map(|n| n as f32));
                }
                if count < events.len() {
                    break;
                }
            }
            let frame_size = size.map(|n| n as f32);
            let composition = app.render(frame_size)?;
            renderer.present(&composition)?;
        }
        Ok(())
    })
}

impl Timeline {
    fn new(font: BitmapFont<'static>) -> Self {
        let mut values = [0u8; CELLS];
        for row in 0..ROWS {
            for col in 0..COLS {
                values[row * COLS + col] = initial_value(col, row);
            }
        }
        Self {
            values,
            selected: (12, 5),
            origin: (0, 0),
            pointer: [0.; 2],
            drag: false,
            left_shift: false,
            right_shift: false,
            cells: Batch::default(),
            cells_run: None,
            chrome: Batch::default(),
            selection: Batch::default(),
            text: Batch::default(),
            text_status: None,
            built: false,
            built_layout: Layout::default(),
            built_origin: (0, 0),
            built_selected: (12, 5),
            built_value: 0,
            pending: [0; risco::INPUT_QUEUE_CAPACITY],
            pending_len: 0,
            pending_overflow: false,
            status: String::with_capacity(96),
            font,
        }
    }

    #[cfg(test)]
    fn fresh_like(&self) -> Self {
        Self {
            values: self.values,
            selected: self.selected,
            origin: self.origin,
            pointer: self.pointer,
            drag: false,
            left_shift: self.left_shift,
            right_shift: self.right_shift,
            cells: Batch::default(),
            cells_run: None,
            chrome: Batch::default(),
            selection: Batch::default(),
            text: Batch::default(),
            text_status: None,
            built: false,
            built_layout: Layout::default(),
            built_origin: (0, 0),
            built_selected: self.selected,
            built_value: 0,
            pending: [0; risco::INPUT_QUEUE_CAPACITY],
            pending_len: 0,
            pending_overflow: false,
            status: String::with_capacity(96),
            font: self.font,
        }
    }

    fn selected_index(&self) -> usize {
        self.selected.1 * COLS + self.selected.0
    }

    fn selected_value(&self) -> u8 {
        self.values[self.selected_index()]
    }

    fn shift_held(&self) -> bool {
        self.left_shift || self.right_shift
    }

    fn clamp_origin(&mut self, lay: Layout) {
        let max_col = COLS.saturating_sub(lay.cols);
        let max_row = ROWS.saturating_sub(lay.rows);
        self.origin.0 = self.origin.0.min(max_col);
        self.origin.1 = self.origin.1.min(max_row);
    }

    fn ensure_visible(&mut self, lay: Layout) {
        self.clamp_origin(lay);
        if self.selected.0 < self.origin.0 {
            self.origin.0 = self.selected.0;
        } else if self.selected.0 >= self.origin.0 + lay.cols {
            self.origin.0 = self.selected.0 + 1 - lay.cols;
        }
        if self.selected.1 < self.origin.1 {
            self.origin.1 = self.selected.1;
        } else if self.selected.1 >= self.origin.1 + lay.rows {
            self.origin.1 = self.selected.1 + 1 - lay.rows;
        }
        self.clamp_origin(lay);
    }

    fn cell_at(&self, position: [f32; 2], size: [f32; 2]) -> Option<(usize, usize)> {
        let lay = layout(size);
        let [x, y] = position;
        if !x.is_finite() || !y.is_finite() {
            return None;
        }
        let dx = x - lay.grid_x;
        let dy = y - lay.grid_y;
        if dx < 0. || dy < 0. {
            return None;
        }
        let col = self.origin.0.checked_add((dx / lay.pitch_x) as usize)?;
        let row = self.origin.1.checked_add((dy / lay.pitch_y) as usize)?;
        if col >= self.origin.0 + lay.cols || row >= self.origin.1 + lay.rows {
            return None;
        }
        if col >= COLS || row >= ROWS {
            return None;
        }
        Some((col, row))
    }

    fn select(&mut self, cell: (usize, usize), size: [f32; 2]) {
        self.selected = cell;
        self.ensure_visible(layout(size));
    }

    fn set_selected_value(&mut self, value: u8) {
        let index = self.selected_index();
        if self.values[index] == value {
            return;
        }
        self.values[index] = value;
        if self.pending_len < self.pending.len() {
            self.pending[self.pending_len] = index as u16;
            self.pending_len += 1;
        } else {
            self.pending_overflow = true;
        }
    }

    fn cycle_selected(&mut self, delta: i32) {
        let next = (i32::from(self.selected_value()) + delta).rem_euclid(4) as u8;
        self.set_selected_value(next);
    }

    fn move_selection(&mut self, dx: i32, dy: i32, size: [f32; 2]) {
        let step = if self.shift_held() { 8 } else { 1 };
        let col = (self.selected.0 as i32 + dx * step).clamp(0, COLS as i32 - 1);
        let row = (self.selected.1 as i32 + dy * step).clamp(0, ROWS as i32 - 1);
        self.select((col as usize, row as usize), size);
    }

    fn handle(&mut self, event: InputEvent, size: [f32; 2]) {
        match event {
            InputEvent::PointerEnter { position } | InputEvent::PointerMotion { position } => {
                self.pointer = position;
                if self.drag
                    && let Some(cell) = self.cell_at(position, size)
                {
                    self.select(cell, size);
                }
            }
            InputEvent::PointerLeave => self.drag = false,
            InputEvent::PointerButton {
                button: PointerButton::LEFT,
                pressed: true,
            } => {
                if let Some(cell) = self.cell_at(self.pointer, size) {
                    self.select(cell, size);
                    self.drag = true;
                } else {
                    self.drag = false;
                }
            }
            InputEvent::PointerButton {
                button: PointerButton::LEFT,
                pressed: false,
            } => self.drag = false,
            InputEvent::PointerButton {
                button: PointerButton::RIGHT,
                pressed: true,
            } => {
                if let Some(cell) = self.cell_at(self.pointer, size) {
                    self.select(cell, size);
                    self.cycle_selected(1);
                }
            }
            InputEvent::PointerAxis { axis, value } => {
                if !value.is_finite() || value == 0. {
                    return;
                }
                let step = if value > 0. { 3 } else { -3 };
                match axis {
                    PointerAxis::VERTICAL => {
                        let next = self.origin.1 as i32 + step;
                        self.origin.1 = next.clamp(0, ROWS as i32 - 1) as usize;
                    }
                    PointerAxis::HORIZONTAL => {
                        let next = self.origin.0 as i32 + step;
                        self.origin.0 = next.clamp(0, COLS as i32 - 1) as usize;
                    }
                    _ => {}
                }
                self.clamp_origin(layout(size));
            }
            InputEvent::PointerButton { .. } => {}
            InputEvent::KeyboardEnter => {}
            InputEvent::KeyboardLeave | InputEvent::Reset => {
                self.drag = false;
                self.left_shift = false;
                self.right_shift = false;
            }
            InputEvent::Key { key, pressed } => match key {
                Key::LEFT_SHIFT => self.left_shift = pressed,
                Key::RIGHT_SHIFT => self.right_shift = pressed,
                _ => {
                    if pressed {
                        self.key_action(key, size);
                    }
                }
            },
            InputEvent::HeldKey { key } => match key {
                Key::LEFT_SHIFT => self.left_shift = true,
                Key::RIGHT_SHIFT => self.right_shift = true,
                _ => {}
            },
        }
    }

    fn key_action(&mut self, key: Key, size: [f32; 2]) {
        match key {
            Key::LEFT => self.move_selection(-1, 0, size),
            Key::RIGHT => self.move_selection(1, 0, size),
            Key::UP => self.move_selection(0, -1, size),
            Key::DOWN => self.move_selection(0, 1, size),
            Key::TAB => {
                let index = self.selected_index();
                let next = if self.shift_held() {
                    (index + CELLS - 1) % CELLS
                } else {
                    (index + 1) % CELLS
                };
                self.select((next % COLS, next / COLS), size);
            }
            Key::HOME => self.select((0, self.selected.1), size),
            Key::END => self.select((COLS - 1, self.selected.1), size),
            Key::SPACE | Key::ENTER => self.cycle_selected(1),
            Key::BACKSPACE | Key::DELETE => self.cycle_selected(-1),
            Key::DIGIT_1 => self.set_selected_value(0),
            Key::DIGIT_2 => self.set_selected_value(1),
            Key::DIGIT_3 => self.set_selected_value(2),
            Key::DIGIT_4 => self.set_selected_value(3),
            _ => {}
        }
    }

    fn rebuild_cells(&mut self, lay: Layout) -> DrawResult {
        let count = lay.cols * lay.rows;
        self.cells.clear();
        self.cells_run = None;
        self.cells.reserve_triangles(2 * count)?;
        let cell_w = (lay.pitch_x - 2.).max(1.);
        let cell_h = (lay.pitch_y - 2.).max(1.);
        let (origin_col, origin_row) = self.origin;
        let run = self.cells.canvas().track_rects((0..count).map(|index| {
            let col = index % lay.cols;
            let row = index / lay.cols;
            let value = self.values[(origin_row + row) * COLS + origin_col + col];
            (
                Rect::new(
                    lay.grid_x + col as f32 * lay.pitch_x,
                    lay.grid_y + row as f32 * lay.pitch_y,
                    cell_w,
                    cell_h,
                ),
                PALETTE[value as usize],
            )
        }))?;
        self.cells_run = Some(run);
        self.cells.retain();
        Ok(())
    }

    fn rebuild_chrome(&mut self, lay: Layout) -> DrawResult {
        self.chrome.clear();
        self.chrome.reserve_triangles(32)?;
        let panel_w = (lay.cols as f32 * lay.pitch_x + 8.).min(lay.grid_w + 8.);
        let panel_h = (lay.rows as f32 * lay.pitch_y + 8.).min(lay.grid_h + 8.);
        self.chrome.rect(
            (lay.grid_x - 4.).max(0.),
            (lay.grid_y - 4.).max(0.),
            panel_w.max(0.),
            panel_h.max(0.),
            PANEL,
        )?;
        if lay.header_h > 0. {
            self.chrome.rect(
                MARGIN,
                MARGIN,
                (lay.width - 2. * MARGIN).max(0.),
                lay.header_h,
                BAR,
            )?;
        }
        if lay.footer_h > 0. {
            let y = lay.height - MARGIN - lay.footer_h;
            self.chrome.rect(
                MARGIN,
                y.max(0.),
                (lay.width - 2. * MARGIN).max(0.),
                lay.footer_h,
                BAR,
            )?;
        }
        let grid_w = lay.cols as f32 * lay.pitch_x;
        let grid_h = lay.rows as f32 * lay.pitch_y;
        let track_y = (lay.grid_y + grid_h + 6.).round();
        if lay.width >= 40. && track_y + 4. <= lay.height - MARGIN {
            let track_x0 = lay.grid_x.round();
            let track_w = (lay.grid_x + grid_w).round() - track_x0;
            self.chrome.rect(track_x0, track_y, track_w, 4., TRACK)?;
            let (thumb_x, thumb_w) = thumb(track_x0, track_w, lay.cols, COLS, self.origin.0);
            self.chrome.rect(thumb_x, track_y, thumb_w, 4., MINT)?;
        }
        let track_x = (lay.grid_x + grid_w + 6.).round();
        if lay.height >= 40. && track_x + 4. <= lay.width - MARGIN {
            let track_y0 = lay.grid_y.round();
            let track_h = (lay.grid_y + grid_h).round() - track_y0;
            self.chrome.rect(track_x, track_y0, 4., track_h, TRACK)?;
            let (thumb_y, thumb_h) = thumb(track_y0, track_h, lay.rows, ROWS, self.origin.1);
            self.chrome.rect(track_x, thumb_y, 4., thumb_h, MINT)?;
        }
        self.chrome.retain();
        Ok(())
    }

    fn rebuild_selection(&mut self, lay: Layout) -> DrawResult {
        self.selection.clear();
        self.selection.reserve_triangles(8)?;
        let (col, row) = self.selected;
        if col >= self.origin.0
            && col < self.origin.0 + lay.cols
            && row >= self.origin.1
            && row < self.origin.1 + lay.rows
        {
            let x = lay.grid_x + (col - self.origin.0) as f32 * lay.pitch_x;
            let y = lay.grid_y + (row - self.origin.1) as f32 * lay.pitch_y;
            let thick = (lay.pitch_x.min(lay.pitch_y) / 4.).round().max(1.);
            let w = lay.pitch_x + 2. * thick;
            let h = lay.pitch_y + 2. * thick;
            let top = y - thick;
            let left = x - thick;
            self.selection.rect(left, top, w, thick, MINT)?;
            self.selection.rect(left, top + h - thick, w, thick, MINT)?;
            self.selection.rect(left, top, thick, h, MINT)?;
            self.selection.rect(left + w - thick, top, thick, h, MINT)?;
        }
        self.selection.retain();
        Ok(())
    }

    fn rebuild_text(&mut self, lay: Layout) -> DrawResult {
        self.text.clear();
        self.text_status = None;
        self.text.reserve_triangles(1024)?;
        let font = self.font;
        let avail = (lay.width - 2. * MARGIN - 12.).max(0.);
        let line_h = font.height() as f32 * lay.scale;
        // Static lines first, status last: the three lines never
        // overlap, so drawing the status after the footer keeps every
        // pixel and lets edits rewind past the static prefix.
        if lay.header_h >= 38. && avail > 0. {
            draw_fit(
                &mut self.text,
                font,
                "Cronograma",
                Fit {
                    x: MARGIN + 6.,
                    y: MARGIN + 3.,
                    scale: lay.scale,
                    color: MINT,
                    max_width: avail,
                },
            )?;
        }
        if lay.footer_h >= 16. && avail > 0. {
            let y = lay.height - MARGIN - lay.footer_h + ((lay.footer_h - line_h) / 2.).max(0.);
            draw_fit(
                &mut self.text,
                font,
                "Setas movem, espaço edita, roda do mouse rola a grade.",
                Fit {
                    x: MARGIN + 6.,
                    y: y.max(0.),
                    scale: lay.scale,
                    color: ICE,
                    max_width: avail,
                },
            )?;
        }
        self.text_status = Some(self.text.mark()?);
        self.draw_status(lay)?;
        self.text.retain();
        Ok(())
    }

    fn draw_status(&mut self, lay: Layout) -> DrawResult {
        let font = self.font;
        let avail = (lay.width - 2. * MARGIN - 12.).max(0.);
        if lay.header_h < 16. || avail <= 0. {
            return Ok(());
        }
        let line_h = font.height() as f32 * lay.scale;
        let y = if lay.header_h >= 38. {
            MARGIN + 3. + line_h + 2.
        } else {
            MARGIN + ((lay.header_h - line_h) / 2.).max(0.)
        };
        self.status.clear();
        write!(
            self.status,
            "Seleção C{:03} L{:03} {}",
            self.selected.0,
            self.selected.1,
            NAMES[self.selected_value() as usize]
        )
        .expect("writing to a String cannot fail");
        draw_fit(
            &mut self.text,
            font,
            &self.status,
            Fit {
                x: MARGIN + 6.,
                y,
                scale: lay.scale,
                color: ICE,
                max_width: avail,
            },
        )
    }

    fn rebuild_status(&mut self, lay: Layout) -> DrawResult {
        let Some(mark) = self.text_status else {
            return self.rebuild_text(lay);
        };
        self.text.rewind(mark)?;
        if self.text.vertices().is_empty() {
            // Rewinding to an empty prefix invalidates the batch key,
            // so the saved mark is stale for the next edit.
            self.text_status = Some(self.text.mark()?);
        }
        self.text.reserve_triangles(512)?;
        self.draw_status(lay)?;
        self.text.retain();
        Ok(())
    }

    fn render(&mut self, size: [f32; 2]) -> DrawResult<Composition<'_, 4>> {
        let lay = layout(size);
        let size_changed = !self.built || self.built_layout != lay;
        if size_changed {
            // Scrolling owns the origin here. Navigation recenters in
            // select() when the event arrives, never in render.
            self.clamp_origin(lay);
            self.rebuild_cells(lay)?;
            self.rebuild_chrome(lay)?;
            self.rebuild_selection(lay)?;
            self.rebuild_text(lay)?;
            self.pending_len = 0;
            self.pending_overflow = false;
        } else if self.built_origin != self.origin {
            // A scroll moves the cells, the chrome scrollbars and the
            // selection box, but the header, footer and status text
            // depend only on the layout, so they keep their retained
            // glyphs instead of paying a text rebuild per scroll step.
            self.clamp_origin(lay);
            self.rebuild_cells(lay)?;
            self.rebuild_chrome(lay)?;
            self.rebuild_selection(lay)?;
            self.pending_len = 0;
            self.pending_overflow = false;
            if self.selected != self.built_selected || self.selected_value() != self.built_value {
                self.rebuild_status(lay)?;
            }
        } else {
            if self.pending_overflow {
                self.rebuild_cells(lay)?;
            } else if self.pending_len > 0 {
                let count = self.pending_len;
                for &index in &self.pending[..count] {
                    let index = index as usize;
                    let col = index % COLS;
                    let row = index / COLS;
                    if col < self.origin.0
                        || col >= self.origin.0 + lay.cols
                        || row < self.origin.1
                        || row >= self.origin.1 + lay.rows
                    {
                        continue;
                    }
                    let visible = (row - self.origin.1) * lay.cols + (col - self.origin.0);
                    let run = self.cells_run.ok_or(Error::InvalidHandle)?;
                    let rect = run.get(visible).ok_or(Error::InvalidHandle)?;
                    let color = PALETTE[self.values[index] as usize];
                    self.cells.set_color(rect, color)?;
                }
            }
            self.pending_len = 0;
            self.pending_overflow = false;
            if self.selected != self.built_selected {
                self.rebuild_selection(lay)?;
            }
            let value = self.selected_value();
            if self.selected != self.built_selected || value != self.built_value {
                self.rebuild_status(lay)?;
            }
        }
        self.built = true;
        self.built_layout = lay;
        self.built_origin = self.origin;
        self.built_selected = self.selected;
        self.built_value = self.selected_value();
        Ok(Composition {
            clear: CLEAR,
            camera: Camera::default(),
            layers: [
                Layer::Flat(&self.chrome),
                Layer::Flat(&self.cells),
                Layer::Flat(&self.selection),
                Layer::Flat(&self.text),
            ],
        })
    }
}

struct Fit {
    x: f32,
    y: f32,
    scale: f32,
    color: Color,
    max_width: f32,
}

// Draw one line in one pass over its scalars.
fn draw_fit(batch: &mut Batch, font: BitmapFont<'_>, text: &str, fit: Fit) -> DrawResult {
    if fit.max_width <= 0. || text.is_empty() {
        return Ok(());
    }
    if text.contains('\n') {
        if font.measure(text, fit.scale)?.width <= fit.max_width {
            font.draw(batch, text, fit.x, fit.y, fit.scale, fit.color)?;
        }
        return Ok(());
    }
    let mut width = 0f32;
    let mut end = 0usize;
    for (index, ch) in text.char_indices() {
        let next = index + ch.len_utf8();
        let char_w = font.measure(&text[index..next], fit.scale)?.width;
        let total = if end == 0 {
            char_w
        } else {
            width + fit.scale + char_w
        };
        if total > fit.max_width {
            break;
        }
        width = total;
        end = next;
    }
    if end == 0 {
        return Ok(());
    }
    font.draw(batch, &text[..end], fit.x, fit.y, fit.scale, fit.color)?;
    if end < text.len() {
        let dot = font.measure(".", fit.scale)?.width;
        if width + fit.scale + dot <= fit.max_width {
            font.draw(
                batch,
                ".",
                fit.x + width + fit.scale,
                fit.y,
                fit.scale,
                fit.color,
            )?;
        }
    }
    Ok(())
}

include!("shared/glyphs.rs");
#[cfg(test)]
mod tests {
    use super::*;

    fn font() -> BitmapFont<'static> {
        BitmapFont::new(&GLYPHS, Some('?')).unwrap()
    }

    const SIZE: [f32; 2] = [800., 520.];

    fn right_click(app: &mut Timeline, position: [f32; 2], size: [f32; 2]) {
        app.handle(InputEvent::PointerMotion { position }, size);
        app.handle(
            InputEvent::PointerButton {
                button: PointerButton::RIGHT,
                pressed: true,
            },
            size,
        );
    }

    fn key(app: &mut Timeline, which: Key, size: [f32; 2]) {
        app.handle(
            InputEvent::Key {
                key: which,
                pressed: true,
            },
            size,
        );
        app.handle(
            InputEvent::Key {
                key: which,
                pressed: false,
            },
            size,
        );
    }

    #[test]
    fn focus_restores_shift_without_editing() {
        let mut app = Timeline::new(font());
        let initial = app.selected_value();
        app.handle(InputEvent::HeldKey { key: Key::SPACE }, SIZE);
        assert_eq!(app.selected_value(), initial);
        app.handle(
            InputEvent::HeldKey {
                key: Key::LEFT_SHIFT,
            },
            SIZE,
        );
        let start = app.selected_index();
        key(&mut app, Key::TAB, SIZE);
        assert_eq!(app.selected_index(), start - 1);
    }

    fn assert_same_batches(a: &Timeline, b: &Timeline) {
        assert_eq!(a.cells.vertices(), b.cells.vertices(), "cells");
        assert_eq!(a.chrome.vertices(), b.chrome.vertices(), "chrome");
        assert_eq!(a.selection.vertices(), b.selection.vertices(), "selection");
        assert_eq!(a.text.vertices(), b.text.vertices(), "text");
    }

    fn render_pair(app: &mut Timeline, twin: &mut Timeline) {
        app.render(SIZE).unwrap();
        twin.render(SIZE).unwrap();
        assert_same_batches(app, twin);
        let mut fresh = app.fresh_like();
        fresh.render(SIZE).unwrap();
        assert_same_batches(app, &fresh);
    }

    #[test]
    fn replay_matches_a_fresh_build_and_a_second_replay() {
        let lay = layout(SIZE);
        let cell = |col: usize, row: usize| {
            [
                lay.grid_x + col as f32 * lay.pitch_x + 2.,
                lay.grid_y + row as f32 * lay.pitch_y + 2.,
            ]
        };
        let script = [
            InputEvent::PointerEnter {
                position: cell(2, 1),
            },
            InputEvent::PointerButton {
                button: PointerButton::LEFT,
                pressed: true,
            },
            InputEvent::PointerMotion {
                position: cell(4, 3),
            },
            InputEvent::PointerButton {
                button: PointerButton::LEFT,
                pressed: false,
            },
            InputEvent::Key {
                key: Key::SPACE,
                pressed: true,
            },
            InputEvent::Key {
                key: Key::DIGIT_3,
                pressed: true,
            },
            InputEvent::PointerAxis {
                axis: PointerAxis::VERTICAL,
                value: 12.,
            },
            InputEvent::Key {
                key: Key::TAB,
                pressed: true,
            },
            InputEvent::PointerButton {
                button: PointerButton::RIGHT,
                pressed: true,
            },
            InputEvent::Key {
                key: Key::HOME,
                pressed: true,
            },
        ];
        let mut app = Timeline::new(font());
        let mut twin = Timeline::new(font());
        for &event in &script {
            app.handle(event, SIZE);
            twin.handle(event, SIZE);
            render_pair(&mut app, &mut twin);
        }
        for side in [&mut app, &mut twin] {
            side.handle(
                InputEvent::PointerButton {
                    button: PointerButton::LEFT,
                    pressed: true,
                },
                SIZE,
            );
        }
        let before = app.selected;
        for side in [&mut app, &mut twin] {
            side.handle(InputEvent::Reset, SIZE);
            side.handle(
                InputEvent::PointerMotion {
                    position: cell(5, 5),
                },
                SIZE,
            );
        }
        assert_eq!(app.selected, before);
        render_pair(&mut app, &mut twin);
    }

    #[test]
    fn cycle_edits_only_the_selected_cell_vertices() {
        let mut app = Timeline::new(font());
        app.render(SIZE).unwrap();
        let before = app.cells.vertices().to_vec();
        let chrome_before = app.chrome.vertices().to_vec();
        let selection_before = app.selection.vertices().to_vec();
        key(&mut app, Key::SPACE, SIZE);
        app.render(SIZE).unwrap();
        assert_eq!(app.cells.vertices().len(), before.len());
        let lay = layout(SIZE);
        let cell_x = lay.grid_x + (app.selected.0 - app.origin.0) as f32 * lay.pitch_x;
        let cell_y = lay.grid_y + (app.selected.1 - app.origin.1) as f32 * lay.pitch_y;
        let cell_w = (lay.pitch_x - 2.).max(1.);
        let cell_h = (lay.pitch_y - 2.).max(1.);
        let corners = [
            [cell_x, cell_y, 0.],
            [cell_x + cell_w, cell_y, 0.],
            [cell_x + cell_w, cell_y + cell_h, 0.],
            [cell_x, cell_y + cell_h, 0.],
        ];
        let changed: Vec<usize> = app
            .cells
            .vertices()
            .iter()
            .zip(&before)
            .enumerate()
            .filter(|(_, (a, b))| a != b)
            .map(|(index, _)| index)
            .collect();
        assert_eq!(changed.len(), 6);
        let color = PALETTE[app.selected_value() as usize];
        assert!(changed.iter().all(|&i| {
            let vertex = &app.cells.vertices()[i];
            vertex.color == color
                && vertex.position == before[i].position
                && corners.contains(&vertex.position)
        }));
        assert_eq!(app.chrome.vertices(), chrome_before.as_slice());
        assert_eq!(app.selection.vertices(), selection_before.as_slice());
    }

    #[test]
    fn right_click_edits_only_the_hit_cell() {
        let lay = layout(SIZE);
        // Misses: margins, header, scrollbars, footer, corner, NaN and
        // tiny windows. Nothing is selected, edited or queued.
        for (size, position) in [
            (SIZE, [1., 1.]),
            (SIZE, [4., lay.grid_y + 2.]),
            (SIZE, [lay.grid_x + 2., 20.]),
            (SIZE, [790., 100.]),
            (SIZE, [100., 480.]),
            (SIZE, [796., SIZE[1] - 4.]),
            (SIZE, [f32::NAN, lay.grid_y + 2.]),
            ([24., 18.], [1., 1.]),
            ([72., 64.], [1., 1.]),
            ([1., 1.], [1., 1.]),
            ([0., 0.], [1., 1.]),
        ] {
            let mut app = Timeline::new(font());
            let before = (app.selected, app.selected_value());
            right_click(&mut app, position, size);
            assert_eq!(
                (app.selected, app.selected_value(), app.pending_len),
                (before.0, before.1, 0),
                "size {size:?} position {position:?}"
            );
        }
        // Hits: the hit cell cycles, the previous selection does not.
        let hit = [
            lay.grid_x + 3. * lay.pitch_x + 2.,
            lay.grid_y + 2. * lay.pitch_y + 2.,
        ];
        for (size, position, cell) in [(SIZE, hit, (3, 2)), ([24., 18.], [9., 9.], (0, 0))] {
            let mut app = Timeline::new(font());
            let (prev, prev_value) = (app.selected, app.selected_value());
            let before = app.values[cell.1 * COLS + cell.0];
            right_click(&mut app, position, size);
            assert_eq!(app.selected, cell);
            assert_eq!(app.selected_value(), (before + 1) % 4);
            assert_eq!(app.values[prev.1 * COLS + prev.0], prev_value);
            assert_eq!(app.pending_len, 1);
        }
    }

    #[test]
    fn selection_and_scroll_leave_the_other_retained_batches_alone() {
        let mut app = Timeline::new(font());
        app.render(SIZE).unwrap();
        let cells_ptr = app.cells.vertices().as_ptr();
        let cells_before = app.cells.vertices().to_vec();
        key(&mut app, Key::RIGHT, SIZE);
        app.render(SIZE).unwrap();
        assert_eq!(app.cells.vertices().as_ptr(), cells_ptr);
        assert_eq!(app.cells.vertices(), cells_before.as_slice());
        assert!(!app.selection.vertices().is_empty());

        let lay = layout(SIZE);
        app.handle(
            InputEvent::PointerAxis {
                axis: PointerAxis::VERTICAL,
                value: 5.,
            },
            SIZE,
        );
        app.render(SIZE).unwrap();
        assert_eq!(app.origin.1, 3);
        assert_eq!(
            app.cells.vertices().len(),
            lay.cols * lay.rows * 6,
            "visible cells rebuild at the new viewport"
        );
        let mut fresh = app.fresh_like();
        fresh.render(SIZE).unwrap();
        assert_same_batches(&app, &fresh);
    }

    #[test]
    fn scroll_does_not_rebuild_the_text_batch() {
        let mut app = Timeline::new(font());
        app.render(SIZE).unwrap();
        let text_ptr = app.text.vertices().as_ptr();
        let text_before = app.text.vertices().to_vec();
        app.handle(
            InputEvent::PointerAxis {
                axis: PointerAxis::VERTICAL,
                value: 5.,
            },
            SIZE,
        );
        app.render(SIZE).unwrap();
        assert_eq!(app.origin.1, 3);
        // The retained glyphs survive the scroll untouched: text
        // depends on the layout, not on the scroll origin.
        assert_eq!(app.text.vertices().as_ptr(), text_ptr);
        assert_eq!(app.text.vertices(), text_before.as_slice());
        // A later selection change still redraws only the status line
        // on top of the kept prefix.
        key(&mut app, Key::RIGHT, SIZE);
        app.render(SIZE).unwrap();
        assert_ne!(app.text.vertices(), text_before.as_slice());
        let mut fresh = app.fresh_like();
        fresh.render(SIZE).unwrap();
        assert_same_batches(&app, &fresh);
    }

    #[test]
    fn narrow_and_tiny_windows_stay_finite_and_fit_text() {
        for size in [
            [800., 520.],
            [320., 200.],
            [160., 110.],
            [72., 64.],
            [24., 18.],
            [1., 1.],
        ] {
            let mut app = Timeline::new(font());
            app.render(size).unwrap();
            let mut fresh = app.fresh_like();
            fresh.render(size).unwrap();
            assert_same_batches(&app, &fresh);
            for batch in [&app.cells, &app.chrome, &app.selection, &app.text] {
                assert!(
                    batch
                        .vertices()
                        .iter()
                        .all(|v| v.position.iter().all(|n| n.is_finite()))
                );
            }
            if size[0] >= 72. && size[1] >= 64. {
                assert!(
                    app.text
                        .vertices()
                        .iter()
                        .all(|v| v.position[0] >= 0. && v.position[0] <= size[0])
                );
            }
        }
    }

    #[test]
    fn text_truncation_keeps_unicode_scalars_whole() {
        let font = BitmapFont::new(&GLYPHS, Some('?')).unwrap();
        // Two 5 cell glyphs plus the gap measure 11 pixels at scale 1.
        let mut batch = Batch::default();
        draw_fit(
            &mut batch,
            font,
            "Árvore coração",
            Fit {
                x: 0.,
                y: 0.,
                scale: 1.,
                color: ICE,
                max_width: 11.,
            },
        )
        .unwrap();
        let mut expected = Batch::default();
        font.draw(&mut expected, "Ár", 0., 0., 1., ICE).unwrap();
        assert_eq!(batch.vertices(), expected.vertices());
        // A scalar with no glyph uses the fallback once.
        let mut euro = Batch::default();
        draw_fit(
            &mut euro,
            font,
            "€uro",
            Fit {
                x: 0.,
                y: 0.,
                scale: 1.,
                color: ICE,
                max_width: 11.,
            },
        )
        .unwrap();
        let mut question = Batch::default();
        draw_fit(
            &mut question,
            font,
            "?uro",
            Fit {
                x: 0.,
                y: 0.,
                scale: 1.,
                color: ICE,
                max_width: 11.,
            },
        )
        .unwrap();
        assert_eq!(euro.vertices(), question.vertices());
    }

    #[test]
    fn scroll_thumbs_have_pixel_aligned_edges() {
        fn edges(batch: &Batch, color: Color) -> Vec<(f32, f32, f32, f32)> {
            let mut found = Vec::new();
            for quad in batch.vertices().as_chunks::<6>().0 {
                if quad[0].color != color {
                    continue;
                }
                let (mut x0, mut y0, mut x1, mut y1) = (
                    f32::INFINITY,
                    f32::INFINITY,
                    f32::NEG_INFINITY,
                    f32::NEG_INFINITY,
                );
                for vertex in quad {
                    x0 = x0.min(vertex.position[0]);
                    y0 = y0.min(vertex.position[1]);
                    x1 = x1.max(vertex.position[0]);
                    y1 = y1.max(vertex.position[1]);
                }
                found.push((x0, y0, x1, y1));
            }
            found
        }

        for size in [[800., 520.], [1000., 700.], [640., 400.], [320., 200.]] {
            let lay = layout(size);
            let check = |app: &Timeline, origin_col: usize, origin_row: usize| {
                let tracks = edges(&app.chrome, TRACK);
                let thumbs = edges(&app.chrome, MINT);
                assert_eq!(tracks.len(), 2, "size {size:?}");
                assert_eq!(thumbs.len(), 2, "size {size:?}");
                let horizontal = |e: &(f32, f32, f32, f32)| e.2 - e.0 > e.3 - e.1;
                let h_track = tracks.iter().find(|e| horizontal(e)).unwrap();
                let v_track = tracks.iter().find(|e| !horizontal(e)).unwrap();
                let h_thumb = thumbs.iter().find(|e| horizontal(e)).unwrap();
                let v_thumb = thumbs.iter().find(|e| !horizontal(e)).unwrap();
                for (track, thumb, origin, span) in [
                    (h_track, h_thumb, origin_col, COLS - lay.cols),
                    (v_track, v_thumb, origin_row, ROWS - lay.rows),
                ] {
                    let (t0, t1, s, e) = if horizontal(track) {
                        (track.0, track.2, thumb.0, thumb.2)
                    } else {
                        (track.1, track.3, thumb.1, thumb.3)
                    };
                    assert_eq!(s.fract(), 0., "thumb start {s} at size {size:?}");
                    assert_eq!(e.fract(), 0., "thumb end {e} at size {size:?}");
                    assert!(e - s >= 1., "thumb length {} at size {size:?}", e - s);
                    assert!(e - s <= t1 - t0, "thumb longer than track at {size:?}");
                    assert!(s >= t0 && e <= t1, "thumb outside track at {size:?}");
                    if origin == 0 {
                        assert_eq!(s, t0, "thumb start at track start, size {size:?}");
                    }
                    if origin == span {
                        assert_eq!(e, t1, "thumb end at track end, size {size:?}");
                    }
                }
            };
            let mut app = Timeline::new(font());
            app.render(size).unwrap();
            if size == [800., 520.] {
                app.handle(
                    InputEvent::PointerAxis {
                        axis: PointerAxis::VERTICAL,
                        value: 10.,
                    },
                    size,
                );
                app.render(size).unwrap();
                check(&app, app.origin.0, app.origin.1);
            }
            for col in 0..=COLS - lay.cols {
                app.origin = (col, 0);
                app.render(size).unwrap();
                check(&app, col, 0);
            }
            for row in 0..=ROWS - lay.rows {
                app.origin = (0, row);
                app.render(size).unwrap();
                check(&app, 0, row);
            }
        }
    }

    #[test]
    fn wheel_scroll_stays_detached_until_keyboard_navigation_recenters() {
        let mut app = Timeline::new(font());
        app.render(SIZE).unwrap();
        let lay = layout(SIZE);
        let selected = app.selected;
        for _ in 0..20 {
            app.handle(
                InputEvent::PointerAxis {
                    axis: PointerAxis::VERTICAL,
                    value: 10.,
                },
                SIZE,
            );
            app.render(SIZE).unwrap();
        }
        assert_eq!(app.selected, selected);
        assert!(
            app.origin.1 >= selected.1 + lay.rows,
            "viewport row {} still shows selected row {}",
            app.origin.1,
            selected.1
        );
        assert!(app.selection.vertices().is_empty());
        let origin = app.origin;
        app.render(SIZE).unwrap();
        assert_eq!(app.origin, origin, "idle render snapped the viewport back");
        let mut fresh = app.fresh_like();
        fresh.render(SIZE).unwrap();
        assert_same_batches(&app, &fresh);

        let before = app.selected_value();
        right_click(&mut app, [1., 1.], SIZE);
        assert_eq!(app.selected, selected);
        assert_eq!(app.selected_value(), before);
        assert_eq!(app.pending_len, 0);
        key(&mut app, Key::SPACE, SIZE);
        app.render(SIZE).unwrap();
        let edited = app.selected_value();
        assert_ne!(edited, before);
        assert_eq!(app.origin, origin, "offscreen edit moved the viewport");
        assert!(app.selection.vertices().is_empty());

        key(&mut app, Key::RIGHT, SIZE);
        app.render(SIZE).unwrap();
        assert_eq!(app.selected, (selected.0 + 1, selected.1));
        assert!(app.origin.1 <= selected.1 && selected.1 < app.origin.1 + lay.rows);
        assert!(!app.selection.vertices().is_empty());
        let cell_x = lay.grid_x + (selected.0 - app.origin.0) as f32 * lay.pitch_x;
        let cell_y = lay.grid_y + (selected.1 - app.origin.1) as f32 * lay.pitch_y;
        assert_eq!(
            app.cells
                .vertices()
                .iter()
                .find(|v| v.position == [cell_x, cell_y, 0.])
                .map(|v| v.color),
            Some(PALETTE[edited as usize]),
            "offscreen edit missing after recentering"
        );
        let mut fresh = app.fresh_like();
        fresh.render(SIZE).unwrap();
        assert_same_batches(&app, &fresh);
    }

    #[test]
    fn second_identical_viewport_rebuild_allocates_nothing() {
        let mut app = Timeline::new(font());
        app.render(SIZE).unwrap();
        let big = [1200., 800.];
        app.render(big).unwrap();
        let cells_ptr = app.cells.vertices().as_ptr();
        let text_ptr = app.text.vertices().as_ptr();
        alloc_meter::reset_cost();
        for value in [5., -5., 5., -5.] {
            app.handle(
                InputEvent::PointerAxis {
                    axis: PointerAxis::VERTICAL,
                    value,
                },
                big,
            );
            app.render(big).unwrap();
            assert_eq!(app.cells.vertices().as_ptr(), cells_ptr);
            assert_eq!(app.text.vertices().as_ptr(), text_ptr);
        }
        assert_eq!(alloc_meter::cost(), (0, 0));
    }

    #[test]
    fn steady_work_allocates_nothing() {
        let mut app = Timeline::new(font());
        app.render(SIZE).unwrap();
        // Warm the scroll rebuild path and every batch at this size first.
        for value in [5., -5.] {
            app.handle(
                InputEvent::PointerAxis {
                    axis: PointerAxis::VERTICAL,
                    value,
                },
                SIZE,
            );
            app.render(SIZE).unwrap();
        }
        let cells_ptr = app.cells.vertices().as_ptr();
        let text_ptr = app.text.vertices().as_ptr();
        let lay = layout(SIZE);
        assert!(lay.cols * lay.rows > 500);
        alloc_meter::reset_cost();
        for _ in 0..32 {
            key(&mut app, Key::RIGHT, SIZE);
            key(&mut app, Key::SPACE, SIZE);
            key(&mut app, Key::LEFT, SIZE);
            for value in [5., -5.] {
                app.handle(
                    InputEvent::PointerAxis {
                        axis: PointerAxis::VERTICAL,
                        value,
                    },
                    SIZE,
                );
                let composition = app.render(SIZE).unwrap();
                black_box(&composition);
            }
            assert_eq!(app.cells.vertices().as_ptr(), cells_ptr);
            assert_eq!(app.text.vertices().as_ptr(), text_ptr);
        }
        assert_eq!(
            alloc_meter::cost(),
            (0, 0),
            "steady selection, cell edits, scroll and status text allocated"
        );
    }

    #[test]
    fn tiny_window_status_edits_keep_working() {
        // No static text fits, so the status mark sits at vertex zero
        // and every rewind invalidates it.
        let mut app = Timeline::new(font());
        app.render([24., 18.]).unwrap();
        for _ in 0..3 {
            key(&mut app, Key::SPACE, [24., 18.]);
            app.render([24., 18.]).unwrap();
        }
        let mut fresh = app.fresh_like();
        fresh.render([24., 18.]).unwrap();
        assert_same_batches(&app, &fresh);
    }

    #[test]
    fn status_edit_keeps_the_static_text_prefix() {
        let mut app = Timeline::new(font());
        app.render(SIZE).unwrap();
        let before = app.text.vertices().to_vec();
        let ptr = app.text.vertices().as_ptr();
        key(&mut app, Key::RIGHT, SIZE);
        key(&mut app, Key::SPACE, SIZE);
        app.render(SIZE).unwrap();
        assert_eq!(app.text.vertices().as_ptr(), ptr);
        let common = before
            .iter()
            .zip(app.text.vertices())
            .take_while(|(a, b)| a == b)
            .count();
        assert!(
            common * 2 > before.len(),
            "only {common} of {} text vertices survived a status edit",
            before.len()
        );
        let mut fresh = app.fresh_like();
        fresh.render(SIZE).unwrap();
        assert_same_batches(&app, &fresh);
    }
}
