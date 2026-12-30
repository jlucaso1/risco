//! Pointer and keyboard events plus the bounded queue between the
//! platform dispatcher and callers, compiled only with `input`.
//!
//! Motion replaces a motion event at the tail. When the fixed queue
//! is full, motion and scroll drop first; a key or button evicts the
//! oldest motion or scroll, or clears the queue to a single
//! [`InputEvent::Reset`] when nothing can be evicted. Held-set
//! overflow queues the same reset. On `Reset` a consumer must clear
//! all input-derived state (drag, modifiers, buttons), so a stuck
//! key or drag stays impossible. Drops and resets count together in
//! [`InputQueue::dropped`].

/// Fixed number of events the input queue can hold.
pub const INPUT_QUEUE_CAPACITY: usize = 64;

/// A key by its Linux evdev code from `linux/input-event-codes.h`. The
/// platform dispatchers translate physical keys to these values, so the
/// constants mean the same key on Linux, Windows and macOS. Codes without a
/// named constant stay usable as `Key(code)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Key(pub u32);

macro_rules! key_codes {
    ($( $name:ident = $code:expr ),+ $(,)?) => {
        $(
            #[doc = concat!(
                "The ", stringify!($name), " key, evdev code ", stringify!($code), "."
            )]
            pub const $name: Self = Self($code);
        )+
    };
}

impl Key {
    key_codes! {
        ESCAPE = 1,
        DIGIT_1 = 2,
        DIGIT_2 = 3,
        DIGIT_3 = 4,
        DIGIT_4 = 5,
        DIGIT_5 = 6,
        DIGIT_6 = 7,
        DIGIT_7 = 8,
        DIGIT_8 = 9,
        DIGIT_9 = 10,
        DIGIT_0 = 11,
        MINUS = 12,
        EQUAL = 13,
        BACKSPACE = 14,
        TAB = 15,
        Q = 16,
        W = 17,
        E = 18,
        R = 19,
        T = 20,
        Y = 21,
        U = 22,
        I = 23,
        O = 24,
        P = 25,
        LEFT_BRACE = 26,
        RIGHT_BRACE = 27,
        ENTER = 28,
        LEFT_CONTROL = 29,
        A = 30,
        S = 31,
        D = 32,
        F = 33,
        G = 34,
        H = 35,
        J = 36,
        K = 37,
        L = 38,
        SEMICOLON = 39,
        APOSTROPHE = 40,
        GRAVE = 41,
        LEFT_SHIFT = 42,
        BACKSLASH = 43,
        Z = 44,
        X = 45,
        C = 46,
        V = 47,
        B = 48,
        N = 49,
        M = 50,
        COMMA = 51,
        PERIOD = 52,
        SLASH = 53,
        RIGHT_SHIFT = 54,
        LEFT_ALT = 56,
        SPACE = 57,
        CAPS_LOCK = 58,
        F1 = 59,
        F2 = 60,
        F3 = 61,
        F4 = 62,
        F5 = 63,
        F6 = 64,
        F7 = 65,
        F8 = 66,
        F9 = 67,
        F10 = 68,
        NUM_LOCK = 69,
        SCROLL_LOCK = 70,
        F11 = 87,
        F12 = 88,
        RIGHT_CONTROL = 97,
        RIGHT_ALT = 100,
        HOME = 102,
        UP = 103,
        PAGE_UP = 104,
        LEFT = 105,
        RIGHT = 106,
        END = 107,
        DOWN = 108,
        PAGE_DOWN = 109,
        INSERT = 110,
        DELETE = 111,
        PAUSE = 119,
        LEFT_META = 125,
        RIGHT_META = 126,
    }
}

/// A pointer button by its evdev button code.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PointerButton(pub u32);

impl PointerButton {
    /// Left pointer button, evdev code 0x110.
    pub const LEFT: Self = Self(0x110);
    /// Right pointer button, evdev code 0x111.
    pub const RIGHT: Self = Self(0x111);
    /// Middle pointer button, evdev code 0x112.
    pub const MIDDLE: Self = Self(0x112);
}

/// A scroll axis by its `wl_pointer.axis` code. Windows wheel axes use
/// the same values.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PointerAxis(pub u32);

impl PointerAxis {
    /// Vertical scroll axis, `wl_pointer.axis` code 0.
    pub const VERTICAL: Self = Self(0);
    /// Horizontal scroll axis, `wl_pointer.axis` code 1.
    pub const HORIZONTAL: Self = Self(1);
}

/// One pointer or keyboard event. Coordinates are buffer pixels with
/// positive Y down, matching flat layers and `Frame::size`. On Wayland
/// the dispatcher scales surface-local logical coordinates by the buffer
/// scale, or by the pixel to logical ratio when a viewport applies a
/// fractional scale. Windows reports client coordinates in physical
/// pixels, which already match buffer pixels. Scroll values use that
/// same buffer-pixel unit, subject to the per-platform source notes on
/// [`InputEvent::PointerAxis`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum InputEvent {
    /// The pointer entered the surface.
    PointerEnter {
        /// Pointer position in surface pixels, with +Y down.
        position: [f32; 2],
    },
    /// The pointer left the surface.
    PointerLeave,
    /// The pointer moved within the surface.
    PointerMotion {
        /// Pointer position in surface pixels, with +Y down.
        position: [f32; 2],
    },
    /// A pointer button changed state.
    PointerButton {
        /// Button that changed.
        button: PointerButton,
        /// True for a press, false for a release.
        pressed: bool,
    },
    /// The pointer scrolled on one axis.
    PointerAxis {
        /// Axis that scrolled.
        axis: PointerAxis,
        /// Scroll delta in buffer pixels, the same unit as pointer
        /// positions. Positive vertical means down and positive
        /// horizontal means right on all platforms. Each event keeps
        /// its own delta, fractional values included.
        ///
        /// On Wayland the protocol value is already in surface-local
        /// units, so the dispatcher multiplies it by the same buffer
        /// factor as positions. One wheel step is whatever the
        /// compositor sends in those units. On Windows a wheel detent
        /// has no pixel length, so this library defines one detent,
        /// 120 raw units, as 15 logical pixels times the DPI buffer
        /// scale. Smaller raw deltas from high-resolution wheels or
        /// precision touchpads convert proportionally. Windows reports
        /// wheel up as positive, so its dispatcher negates vertical
        /// deltas. Positive horizontal already means right.
        value: f32,
    },
    /// Keyboard focus arrived for this surface.
    KeyboardEnter,
    /// Keyboard focus left this surface.
    KeyboardLeave,
    /// A key that was already down when keyboard focus arrived. This
    /// reports held state only, not a fresh press. It must not trigger
    /// the action a press triggers, such as deleting a selection for a
    /// key held before focus. The eventual release arrives as a normal
    /// unpressed `Key` event.
    HeldKey {
        /// Key reported as already held when focus arrived.
        key: Key,
    },
    /// A key was pressed or released.
    Key {
        /// Key that changed.
        key: Key,
        /// True for a press, false for a release.
        pressed: bool,
    },
    /// One committed text scalar. Wayland splits
    /// `zwp_text_input_v3.commit_string` per scalar and also
    /// translates presses through the compositor keymap until an
    /// input method commit is accepted for the focus, so typing
    /// works without one; a commit repeating a translated press
    /// is dropped, and without the system keymap library only
    /// commits deliver text. Windows uses `WM_CHAR`. AppKit uses the active keyboard layout.
    /// A configured IME cursor switches to composition events. Control scalars other than
    /// `'\r'`, `'\n'` and `'\t'` drop, the physical `Key` still
    /// arrives (handle one or the other, not both), and excess
    /// scalars under queue pressure drop counted, without reset.
    Text(char),
    /// Trackpad or touch input from the native gesture recognizer.
    #[cfg(feature = "gestures")]
    Gesture {
        /// Movement or transform.
        gesture: super::Gesture,
        /// Boundary, update or inertial motion.
        phase: super::GesturePhase,
    },
    /// A native menu or editing shortcut requested an action.
    #[cfg(feature = "ime")]
    Edit(super::EditCommand),
    /// Confirmed text for a window with an active IME cursor.
    #[cfg(feature = "ime")]
    TextCommit {
        /// One part of the committed string.
        text: super::TextChunk,
    },
    /// Replace composition text. An empty string removes the preview.
    #[cfg(feature = "ime")]
    TextPreedit {
        /// One part of the preview.
        text: super::TextChunk,
        /// Anchor and cursor in UTF-8 bytes of the whole preview.
        selection: Option<[u32; 2]>,
    },
    /// Input state became unknowable, through queue overflow or a held set
    /// overflow. Clear drags, held keys and pressed buttons on receipt.
    Reset,
}

impl InputEvent {
    fn is_motion(self) -> bool {
        matches!(self, Self::PointerMotion { .. })
    }

    fn is_expendable(self) -> bool {
        #[cfg(feature = "gestures")]
        if matches!(
            self,
            Self::Gesture {
                phase: super::GesturePhase::Update | super::GesturePhase::Momentum,
                ..
            }
        ) {
            return true;
        }
        matches!(self, Self::PointerMotion { .. } | Self::PointerAxis { .. })
    }
}

/// Fixed-size first-in-first-out queue. See the module notes for the policy
/// used when it fills.
#[derive(Clone, Copy)]
pub struct InputQueue {
    slots: [Option<InputEvent>; INPUT_QUEUE_CAPACITY],
    head: usize,
    len: usize,
    dropped: u32,
}

impl Default for InputQueue {
    fn default() -> Self {
        Self {
            slots: [None; INPUT_QUEUE_CAPACITY],
            head: 0,
            len: 0,
            dropped: 0,
        }
    }
}

fn key_ctor(code: u32, pressed: bool) -> InputEvent {
    InputEvent::Key {
        key: Key(code),
        pressed,
    }
}

fn button_ctor(code: u32, pressed: bool) -> InputEvent {
    InputEvent::PointerButton {
        button: PointerButton(code),
        pressed,
    }
}

impl InputQueue {
    pub fn dropped(&self) -> u32 {
        self.dropped
    }

    fn at(&self, index: usize) -> Option<InputEvent> {
        self.slots[(self.head + index) % INPUT_QUEUE_CAPACITY]
    }

    fn put_at(&mut self, index: usize, event: Option<InputEvent>) {
        self.slots[(self.head + index) % INPUT_QUEUE_CAPACITY] = event;
    }

    fn remove_at(&mut self, index: usize) {
        for i in index..self.len - 1 {
            let next = self.at(i + 1);
            self.put_at(i, next);
        }
        let last = (self.head + self.len - 1) % INPUT_QUEUE_CAPACITY;
        self.slots[last] = None;
        self.len -= 1;
    }

    /// Add an event. Motion and scroll events return false when dropped
    /// from a full queue. Other events return true, evicting the oldest
    /// motion or scroll event when needed, or replacing the whole queue
    /// with [`InputEvent::Reset`] when nothing can be evicted.
    pub fn push(&mut self, mut event: InputEvent) -> bool {
        if event.is_motion()
            && self.len > 0
            && self.at(self.len - 1).is_some_and(InputEvent::is_motion)
        {
            self.put_at(self.len - 1, Some(event));
            return true;
        }
        if self.len == INPUT_QUEUE_CAPACITY {
            self.dropped = self.dropped.saturating_add(1);
            if event.is_expendable() {
                return false;
            }
            if let Some(index) =
                (0..self.len).find(|&i| self.at(i).is_some_and(InputEvent::is_expendable))
            {
                self.remove_at(index);
            } else if matches!(event, InputEvent::Text(_)) {
                // Long commits lose their excess here instead of
                // wiping queued transitions the way Reset does.
                return false;
            } else {
                self.head = 0;
                self.len = 0;
                event = InputEvent::Reset;
            }
        } else if event == InputEvent::Reset {
            self.dropped = self.dropped.saturating_add(1);
        }
        self.put_at(self.len, Some(event));
        self.len += 1;
        true
    }

    pub fn pop(&mut self) -> Option<InputEvent> {
        if self.len == 0 {
            return None;
        }
        let event = self.slots[self.head].take();
        self.head = (self.head + 1) % INPUT_QUEUE_CAPACITY;
        self.len -= 1;
        event
    }

    /// Multiply queued positions and pixel deltas by a
    /// per-axis factor, so events queued at the old buffer scale
    /// still mean the same logical point at the new scale.
    #[cfg(any(not(windows), test))]
    pub(crate) fn rescale_positions(&mut self, factor: [f32; 2]) {
        for index in 0..self.len {
            let slot = &mut self.slots[(self.head + index) % INPUT_QUEUE_CAPACITY];
            match slot {
                Some(
                    InputEvent::PointerEnter { position } | InputEvent::PointerMotion { position },
                ) => *position = [position[0] * factor[0], position[1] * factor[1]],
                #[cfg(feature = "gestures")]
                Some(InputEvent::Gesture { gesture, .. }) => {
                    let delta = match gesture {
                        super::Gesture::Pinch { delta, .. } => delta,
                        super::Gesture::Swipe { delta } if !cfg!(target_os = "macos") => delta,
                        _ => continue,
                    };
                    *delta = [delta[0] * factor[0], delta[1] * factor[1]];
                }
                Some(InputEvent::PointerAxis { axis, value }) => {
                    *value *= factor[usize::from(*axis != PointerAxis::HORIZONTAL)];
                }
                _ => {}
            }
        }
    }

    /// Copy up to `out.len()` events in arrival order and remove
    /// them. Events beyond the capacity of `out` stay queued.
    pub fn drain_into(&mut self, out: &mut [InputEvent]) -> usize {
        let count = out.len().min(self.len);
        for slot in out.iter_mut().take(count) {
            *slot = self.pop().expect("count is bounded by len");
        }
        count
    }
}

/// Bounded set of raw codes for keys or buttons currently held. Insertion
/// order is kept so synthesized releases follow press order.
#[derive(Clone, Copy, Default)]
pub struct HeldCodes {
    codes: [u32; INPUT_QUEUE_CAPACITY / 2],
    len: usize,
}

impl HeldCodes {
    /// Track a code as held. Returns true when it was newly added, and
    /// false for a duplicate or for a code beyond the bound.
    pub fn press(&mut self, code: u32) -> bool {
        if self.contains(code) || self.len == self.codes.len() {
            return false;
        }
        self.codes[self.len] = code;
        self.len += 1;
        true
    }

    pub fn release(&mut self, code: u32) -> bool {
        let Some(index) = self.codes[..self.len].iter().position(|&held| held == code) else {
            return false;
        };
        self.codes.copy_within(index + 1..self.len, index);
        self.len -= 1;
        true
    }

    pub fn codes(&self) -> &[u32] {
        &self.codes[..self.len]
    }

    pub fn contains(&self, code: u32) -> bool {
        self.codes().contains(&code)
    }

    pub fn clear(&mut self) {
        self.len = 0;
    }

    /// Replace the set with the codes reported by the compositor.
    #[cfg(test)]
    pub fn seed(&mut self, codes: &[u32]) {
        self.len = 0;
        for &code in codes {
            self.press(code);
        }
    }

    /// Remove every code, copying them to `out` in press order. Returns the
    /// number copied. Codes beyond `out` are still removed.
    pub fn take_all(&mut self, out: &mut [u32]) -> usize {
        let count = self.len.min(out.len());
        out[..count].copy_from_slice(&self.codes[..count]);
        self.len = 0;
        count
    }
}

/// Whether a fresh Escape press closes the window.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum EscapePolicy {
    #[default]
    Close,
    Ignore,
}

/// Held-key, held-button, focus and queue transitions shared by the
/// dispatchers, plus the per-window Escape policy. Platform code owns
/// protocol decoding and focus snapshots; accepted events mark the
/// tracker dirty for [`InputTracker::take_dirty`] once per pump.
#[derive(Clone, Copy, Default)]
pub(crate) struct InputTracker {
    queue: InputQueue,
    held_keys: HeldCodes,
    held_buttons: HeldCodes,
    pointer_focused: bool,
    keyboard_focused: bool,
    dirty: bool,
    #[cfg(feature = "ime")]
    pub(super) ime: Option<[i32; 4]>,
    escape_policy: EscapePolicy,
}

impl InputTracker {
    #[cfg(feature = "ime")]
    pub(super) fn admit_text(&mut self, needed: usize) -> bool {
        let free = INPUT_QUEUE_CAPACITY - self.queue.len;
        if needed <= free {
            return true;
        }
        let disposable = (0..self.queue.len)
            .filter(|&i| self.queue.at(i).is_some_and(InputEvent::is_expendable))
            .count();
        if needed <= free + disposable {
            return true;
        }
        self.queue.dropped = self.queue.dropped.saturating_add(1);
        false
    }

    pub(crate) fn queue(&mut self, event: InputEvent) -> bool {
        let queued = self.queue.push(event);
        self.dirty |= queued;
        queued
    }

    /// Whether any event was accepted since the last call.
    pub(crate) fn take_dirty(&mut self) -> bool {
        std::mem::replace(&mut self.dirty, false)
    }

    pub(crate) fn dropped(&self) -> u32 {
        self.queue.dropped()
    }

    /// Whether a fresh Escape press closes this window. Only a fresh
    /// press consults the policy; repeats, releases, held keys and
    /// other close sources ignore it, and changing it never cancels a
    /// close already received. The policy is per window.
    pub(crate) fn close_on_escape(&self) -> bool {
        matches!(self.escape_policy, EscapePolicy::Close)
    }

    pub(crate) fn set_close_on_escape(&mut self, enabled: bool) {
        self.escape_policy = if enabled {
            EscapePolicy::Close
        } else {
            EscapePolicy::Ignore
        };
    }

    pub(crate) fn drain_into(&mut self, out: &mut [InputEvent]) -> usize {
        self.queue.drain_into(out)
    }

    #[cfg(not(windows))]
    pub(crate) fn rescale_queued(&mut self, factor: [f32; 2]) {
        self.queue.rescale_positions(factor);
    }

    pub(crate) fn pointer_focused(&self) -> bool {
        self.pointer_focused
    }

    pub(crate) fn keyboard_focused(&self) -> bool {
        self.keyboard_focused
    }

    #[cfg(test)]
    pub(crate) fn set_pointer_focused(&mut self, focused: bool) {
        self.pointer_focused = focused;
    }

    #[cfg(test)]
    pub(crate) fn set_keyboard_focused(&mut self, focused: bool) {
        self.keyboard_focused = focused;
    }

    #[cfg(test)]
    pub(crate) fn held_keys(&self) -> &HeldCodes {
        &self.held_keys
    }

    #[cfg(any(target_os = "windows", all(test, not(target_os = "macos"))))]
    pub(crate) fn held_buttons(&self) -> &HeldCodes {
        &self.held_buttons
    }

    #[cfg(test)]
    pub(crate) fn held_keys_mut(&mut self) -> &mut HeldCodes {
        &mut self.held_keys
    }

    #[cfg(test)]
    pub(crate) fn held_buttons_mut(&mut self) -> &mut HeldCodes {
        &mut self.held_buttons
    }

    /// Clear every held code and queue [`InputEvent::Reset`].
    pub(crate) fn queue_reset(&mut self) -> bool {
        self.held_keys.clear();
        self.held_buttons.clear();
        self.queue(InputEvent::Reset)
    }

    /// Track a press and queue its event. A code already held counts
    /// as pressed, as on repeat. The reset queues only when a new
    /// code cannot join a full held set.
    #[cfg(target_os = "macos")]
    pub(crate) fn key_down(&self, code: u32) -> bool {
        self.held_keys.contains(code)
    }

    pub(crate) fn press_key_event(&mut self, code: u32) -> bool {
        if self.held_keys.contains(code) || self.held_keys.press(code) {
            let queued = self.queue(key_ctor(code, true));
            #[cfg(all(feature = "ime", not(target_os = "macos")))]
            if self.ime.is_some()
                && (self.held_keys.contains(Key::LEFT_CONTROL.0)
                    || self.held_keys.contains(Key::RIGHT_CONTROL.0))
                && !self.held_keys.contains(Key::RIGHT_ALT.0)
                && !self.held_keys.contains(Key::LEFT_ALT.0)
            {
                use super::EditCommand;
                let command = match Key(code) {
                    Key::X => EditCommand::Cut,
                    Key::C => EditCommand::Copy,
                    Key::V => EditCommand::Paste,
                    Key::A => EditCommand::SelectAll,
                    _ => return queued,
                };
                self.queue(InputEvent::Edit(command));
            }
            queued
        } else {
            self.queue_reset()
        }
    }

    pub(crate) fn press_button_event(&mut self, code: u32) -> bool {
        if self.held_buttons.contains(code) || self.held_buttons.press(code) {
            self.queue(button_ctor(code, true))
        } else {
            self.queue_reset()
        }
    }

    /// Queue one committed text scalar unless it is a control other
    /// than carriage return, line feed or tab. Callers guard on
    /// keyboard focus so text never arrives for an unfocused window.
    pub(crate) fn queue_text(&mut self, text: char) -> bool {
        if text.is_control() && !matches!(text, '\r' | '\n' | '\t') {
            return false;
        }
        #[cfg(feature = "ime")]
        if self.ime.is_some() {
            self.commit_text(text.encode_utf8(&mut [0; 4]));
            return true;
        }
        self.queue(InputEvent::Text(text))
    }

    /// Stop tracking a key and queue its release while keyboard focus
    /// is held, even when the press left the set through a reset.
    /// Returns whether a release was queued.
    pub(crate) fn release_key(&mut self, code: u32) -> bool {
        self.held_keys.release(code);
        self.keyboard_focused && self.queue(key_ctor(code, false))
    }

    /// Stop tracking a button and queue its release. Returns whether
    /// the button was held. Buttons are synthesized on capture and
    /// pointer loss, so a later physical release would duplicate the
    /// synthesized one and is dropped here.
    pub(crate) fn release_button(&mut self, code: u32) -> bool {
        if !self.held_buttons.release(code) {
            return false;
        }
        self.queue(button_ctor(code, false))
    }

    pub(crate) fn release_buttons(&mut self) -> bool {
        let mut codes = [0; INPUT_QUEUE_CAPACITY / 2];
        let count = self.held_buttons.take_all(&mut codes);
        let mut queued = false;
        for &code in &codes[..count] {
            queued |= self.queue(button_ctor(code, false));
        }
        queued
    }

    pub(crate) fn release_keys(&mut self) -> bool {
        let mut codes = [0; INPUT_QUEUE_CAPACITY / 2];
        let count = self.held_keys.take_all(&mut codes);
        let mut queued = false;
        for &code in &codes[..count] {
            queued |= self.queue(key_ctor(code, false));
        }
        queued
    }

    /// Synthesized releases precede the leave that caused them, so a
    /// caller never sees a button still held after the pointer is gone.
    pub(crate) fn lose_pointer(&mut self) -> bool {
        let mut queued = self.release_buttons();
        if std::mem::replace(&mut self.pointer_focused, false) {
            queued |= self.queue(InputEvent::PointerLeave);
        }
        queued
    }

    pub(crate) fn lose_keyboard(&mut self) -> bool {
        let mut queued = self.release_keys();
        if std::mem::replace(&mut self.keyboard_focused, false) {
            queued |= self.queue(InputEvent::KeyboardLeave);
        }
        queued
    }

    pub(crate) fn enter_pointer(&mut self, position: [f32; 2]) -> bool {
        self.pointer_focused = true;
        self.queue(InputEvent::PointerEnter { position })
    }

    /// Resync held keys with the set reported at focus time. Dropped
    /// keys get a release, new keys get [`InputEvent::HeldKey`], then
    /// [`InputEvent::KeyboardEnter`]. More distinct keys than the held
    /// set stores resets instead of truncating.
    pub(crate) fn seed_keyboard(&mut self, codes: impl IntoIterator<Item = u32>) -> bool {
        let mut current = HeldCodes::default();
        for code in codes {
            if !current.contains(code) && !current.press(code) {
                let queued_reset = self.queue_reset();
                self.keyboard_focused = true;
                return queued_reset | self.queue(InputEvent::KeyboardEnter);
            }
        }
        let previous = std::mem::replace(&mut self.held_keys, current);
        let mut queued = false;
        for &code in previous.codes() {
            if !current.contains(code) {
                queued |= self.queue(key_ctor(code, false));
            }
        }
        for &code in current.codes() {
            if !previous.contains(code) {
                queued |= self.queue(InputEvent::HeldKey { key: Key(code) });
            }
        }
        self.keyboard_focused = true;
        queued | self.queue(InputEvent::KeyboardEnter)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TestRng;

    fn motion(x: f32) -> InputEvent {
        InputEvent::PointerMotion { position: [x, 0.] }
    }

    fn key(code: u32) -> InputEvent {
        key_ctor(code, true)
    }

    fn fill(mut push: impl FnMut(InputEvent) -> bool, count: usize) {
        for i in 0..count {
            assert!(push(key(30 + i as u32)));
        }
    }

    #[cfg(all(feature = "ime", not(target_os = "macos")))]
    #[test]
    fn shortcuts_are_typed_only_for_active_text_fields() {
        let mut input = InputTracker::default();
        input.press_key_event(Key::LEFT_CONTROL.0);
        input.press_key_event(Key::C.0);
        input.ime = Some([0, 0, 2, 14]);
        input.press_key_event(Key::V.0);
        let mut events = [InputEvent::Reset; 6];
        assert_eq!(input.drain_into(&mut events), 4);
        assert_eq!(
            events[3],
            InputEvent::Edit(super::super::EditCommand::Paste)
        );
    }

    #[test]
    fn close_on_escape_defaults_to_closing_and_is_per_tracker() {
        let mut tracker = InputTracker::default();
        assert!(tracker.close_on_escape());
        tracker.set_close_on_escape(false);
        assert!(!tracker.close_on_escape());
        // A second default tracker is unaffected by the first.
        assert!(InputTracker::default().close_on_escape());
        tracker.set_close_on_escape(true);
        assert!(tracker.close_on_escape());
    }

    #[test]
    fn named_codes_match_the_kernel_header_values() {
        for (key, code) in [
            (Key::ESCAPE, 1),
            (Key::DIGIT_1, 2),
            (Key::DIGIT_0, 11),
            (Key::MINUS, 12),
            (Key::TAB, 15),
            (Key::Q, 16),
            (Key::P, 25),
            (Key::ENTER, 28),
            (Key::A, 30),
            (Key::LEFT_SHIFT, 42),
            (Key::Z, 44),
            (Key::M, 50),
            (Key::SPACE, 57),
            (Key::F1, 59),
            (Key::F10, 68),
            (Key::F11, 87),
            (Key::F12, 88),
            (Key::RIGHT_CONTROL, 97),
            (Key::UP, 103),
            (Key::LEFT, 105),
            (Key::DOWN, 108),
            (Key::INSERT, 110),
            (Key::DELETE, 111),
            (Key::LEFT_META, 125),
        ] {
            assert_eq!(key.0, code, "{key:?}");
            assert_eq!(Key(code), key, "{key:?}");
        }
        assert_eq!(Key(999), Key(999));
        assert_eq!(PointerButton::LEFT.0, 0x110);
        assert_eq!(PointerButton::RIGHT.0, 0x111);
        assert_eq!(PointerButton::MIDDLE.0, 0x112);
        assert_eq!(PointerAxis::VERTICAL.0, 0);
        assert_eq!(PointerAxis::HORIZONTAL.0, 1);
    }

    #[test]
    fn queue_preserves_arrival_order_across_wrap() {
        let mut queue = InputQueue::default();
        fill(|event| queue.push(event), INPUT_QUEUE_CAPACITY);
        for i in 0..10 {
            assert_eq!(queue.pop(), Some(key(i + 30)));
        }
        for i in 0..10 {
            assert!(queue.push(key(200 + i)));
        }
        let mut out = [InputEvent::PointerLeave; INPUT_QUEUE_CAPACITY];
        assert_eq!(queue.drain_into(&mut out), INPUT_QUEUE_CAPACITY);
        for (i, event) in out.iter().enumerate() {
            let expected = if i < INPUT_QUEUE_CAPACITY - 10 {
                key(i as u32 + 40)
            } else {
                key(200 + (i as u32 - (INPUT_QUEUE_CAPACITY as u32 - 10)))
            };
            assert_eq!(*event, expected, "slot {i}");
        }
        assert_eq!(queue.pop(), None);
    }

    #[test]
    fn motion_replaces_only_a_motion_at_the_tail() {
        let mut queue = InputQueue::default();
        assert!(queue.push(motion(1.)));
        assert!(queue.push(motion(2.)));
        assert!(queue.push(key(30)));
        assert!(queue.push(motion(3.)));
        assert_eq!(
            [queue.pop(), queue.pop(), queue.pop()],
            [Some(motion(2.)), Some(key(30)), Some(motion(3.))]
        );
    }

    #[test]
    fn many_motions_coalesce_to_the_last_position_every_cycle() {
        for _ in 0..3 {
            let mut queue = InputQueue::default();
            for i in 0..1000 {
                assert!(queue.push(motion(i as f32)));
            }
            assert_eq!(queue.dropped(), 0);
            assert_eq!(queue.pop(), Some(motion(999.)));
            assert_eq!(queue.pop(), None);
        }
    }

    #[test]
    fn full_queue_drops_motion_and_scroll_before_keys() {
        let mut queue = InputQueue::default();
        assert!(queue.push(motion(1.)));
        fill(|event| queue.push(event), INPUT_QUEUE_CAPACITY - 1);
        assert!(!queue.push(motion(9.)));
        assert!(!queue.push(InputEvent::PointerAxis {
            axis: PointerAxis::VERTICAL,
            value: 1.,
        }));
        assert_eq!(queue.dropped(), 2);
        assert!(queue.push(key(57)));
        assert_eq!(queue.dropped(), 3);
        assert_eq!(queue.pop(), Some(key(30)));
    }

    #[test]
    fn full_queue_of_keys_resets_instead_of_dropping_a_release() {
        let mut queue = InputQueue::default();
        fill(|event| queue.push(event), INPUT_QUEUE_CAPACITY);
        let release = InputEvent::Key {
            key: Key::A,
            pressed: false,
        };
        assert!(queue.push(release));
        assert_eq!(queue.dropped(), 1);
        assert_eq!(queue.pop(), Some(InputEvent::Reset));
        assert_eq!(queue.pop(), None);
        assert!(queue.push(key(57)));
        assert_eq!(queue.pop(), Some(key(57)));
    }

    #[test]
    fn an_explicit_reset_is_counted_once_on_every_path() {
        let mut queue = InputQueue::default();
        assert!(queue.push(key(30)));
        assert!(queue.push(InputEvent::Reset));
        assert_eq!(queue.dropped(), 1);
        assert_eq!(queue.pop(), Some(key(30)));
        assert_eq!(queue.pop(), Some(InputEvent::Reset));

        let mut queue = InputQueue::default();
        assert!(queue.push(motion(1.)));
        fill(|event| queue.push(event), INPUT_QUEUE_CAPACITY - 1);
        assert!(queue.push(InputEvent::Reset));
        assert_eq!(queue.dropped(), 1);
        assert_eq!(queue.pop(), Some(key(30)));
    }

    #[test]
    fn partial_drain_leaves_the_rest_queued() {
        let mut queue = InputQueue::default();
        queue.push(key(30));
        queue.push(key(31));
        queue.push(key(32));
        let mut out = [InputEvent::PointerLeave; 2];
        assert_eq!(queue.drain_into(&mut out), 2);
        assert_eq!(out, [key(30), key(31)]);
        assert_eq!(queue.pop(), Some(key(32)));
        assert_eq!(queue.pop(), None);
    }

    #[test]
    fn random_queue_and_held_sequences_match_simple_models() {
        fn model_push(model: &mut Vec<InputEvent>, dropped: &mut u32, event: InputEvent) -> bool {
            if matches!(event, InputEvent::PointerMotion { .. })
                && model
                    .last()
                    .is_some_and(|e| matches!(e, InputEvent::PointerMotion { .. }))
            {
                *model.last_mut().unwrap() = event;
                return true;
            }
            let mut next = event;
            if model.len() == INPUT_QUEUE_CAPACITY {
                *dropped = dropped.saturating_add(1);
                if matches!(
                    event,
                    InputEvent::PointerMotion { .. } | InputEvent::PointerAxis { .. }
                ) {
                    return false;
                }
                if let Some(index) = model.iter().position(|e| {
                    matches!(
                        e,
                        InputEvent::PointerMotion { .. } | InputEvent::PointerAxis { .. }
                    )
                }) {
                    model.remove(index);
                } else {
                    model.clear();
                    next = InputEvent::Reset;
                }
            } else if event == InputEvent::Reset {
                *dropped = dropped.saturating_add(1);
            }
            model.push(next);
            true
        }

        fn queued(queue: &InputQueue) -> Vec<InputEvent> {
            let mut copy = *queue;
            let mut out = Vec::new();
            while let Some(event) = copy.pop() {
                out.push(event);
            }
            out
        }

        let mut rng = TestRng::new(0x1a07);
        let mut sequence = 0u32;
        for _ in 0..40 {
            let mut queue = InputQueue::default();
            let mut model: Vec<InputEvent> = Vec::new();
            let mut dropped = 0u32;
            for _ in 0..120 {
                sequence += 1;
                let event = match rng.below(6) {
                    0 => InputEvent::PointerMotion {
                        position: [sequence as f32, 0.],
                    },
                    1 => InputEvent::PointerAxis {
                        axis: PointerAxis::VERTICAL,
                        value: sequence as f32,
                    },
                    2 => InputEvent::Key {
                        key: Key(sequence),
                        pressed: true,
                    },
                    3 => InputEvent::PointerButton {
                        button: PointerButton(sequence),
                        pressed: sequence.is_multiple_of(2),
                    },
                    4 => InputEvent::Reset,
                    _ => InputEvent::PointerLeave,
                };
                assert_eq!(
                    queue.push(event),
                    model_push(&mut model, &mut dropped, event),
                    "event {event:?}"
                );
                assert_eq!(queue.dropped(), dropped);
                assert_eq!(queued(&queue), model);
                if rng.below(4) == 0 {
                    let expected = if model.is_empty() {
                        None
                    } else {
                        Some(model.remove(0))
                    };
                    assert_eq!(queue.pop(), expected);
                    assert_eq!(queued(&queue), model);
                }
            }
        }

        let mut held = HeldCodes::default();
        let mut codes: Vec<u32> = Vec::new();
        for _ in 0..500 {
            let code = rng.below(40) as u32;
            match rng.below(5) {
                0 => {
                    let expected = !codes.contains(&code) && codes.len() < 32;
                    assert_eq!(held.press(code), expected);
                    if expected {
                        codes.push(code);
                    }
                }
                1 => {
                    let expected = codes.contains(&code);
                    assert_eq!(held.release(code), expected);
                    codes.retain(|&held_code| held_code != code);
                }
                2 => {
                    held.clear();
                    codes.clear();
                }
                3 => {
                    let seed: Vec<u32> = (0..rng.below(36)).map(|_| rng.below(40) as u32).collect();
                    held.seed(&seed);
                    codes.clear();
                    for &seeded in &seed {
                        if !codes.contains(&seeded) && codes.len() < 32 {
                            codes.push(seeded);
                        }
                    }
                }
                _ => {
                    let mut out = [0u32; 4];
                    let count = held.take_all(&mut out);
                    assert_eq!(count, codes.len().min(4));
                    assert_eq!(&out[..count], &codes[..count]);
                    codes.clear();
                }
            }
            assert_eq!(held.codes(), codes.as_slice());
            assert_eq!(held.contains(code), codes.contains(&code));
        }
    }

    #[test]
    fn text_filtering_keeps_newlines_and_tabs_only() {
        let mut tracker = InputTracker::default();
        assert!(tracker.queue_text('a'));
        assert!(!tracker.queue_text('\u{1}'));
        assert!(!tracker.queue_text('\u{7f}'));
        assert!(tracker.queue_text('\r'));
        assert!(tracker.queue_text('\n'));
        assert!(tracker.queue_text('\t'));
        assert!(tracker.queue_text('é'));
        assert_eq!(
            drained(&mut tracker),
            [
                InputEvent::Text('a'),
                InputEvent::Text('\r'),
                InputEvent::Text('\n'),
                InputEvent::Text('\t'),
                InputEvent::Text('é'),
            ]
        );
    }

    #[test]
    fn text_evicts_motion_instead_of_dropping() {
        let mut tracker = InputTracker::default();
        assert!(tracker.queue(motion(1.)));
        fill(|event| tracker.queue(event), INPUT_QUEUE_CAPACITY - 1);
        assert!(tracker.queue_text('x'));
        let mut events = drained(&mut tracker);
        assert_eq!(events.len(), INPUT_QUEUE_CAPACITY);
        assert_eq!(events.pop(), Some(InputEvent::Text('x')));
        assert!(!events.contains(&motion(1.)));
    }

    #[test]
    fn excess_text_drops_without_resetting_a_full_queue() {
        let mut queue = InputQueue::default();
        fill(|event| queue.push(event), INPUT_QUEUE_CAPACITY);
        assert!(!queue.push(InputEvent::Text('x')));
        assert_eq!(queue.dropped(), 1);
        assert_eq!(queue.pop(), Some(key(30)));
        assert!(queue.push(InputEvent::Text('y')));
    }

    fn drained(tracker: &mut InputTracker) -> Vec<InputEvent> {
        let mut out = [InputEvent::PointerLeave; INPUT_QUEUE_CAPACITY];
        let count = tracker.drain_into(&mut out);
        out[..count].to_vec()
    }

    fn btn(button: PointerButton, pressed: bool) -> InputEvent {
        InputEvent::PointerButton { button, pressed }
    }

    fn key_ev(code: Key, pressed: bool) -> InputEvent {
        InputEvent::Key { key: code, pressed }
    }

    fn held_key(code: Key) -> InputEvent {
        InputEvent::HeldKey { key: code }
    }

    #[test]
    fn tracker_pointer_loss_releases_buttons_once_in_press_order() {
        let mut tracker = InputTracker::default();
        tracker.held_buttons_mut().seed(&[PointerButton::MIDDLE.0]);
        assert!(tracker.release_button(PointerButton::MIDDLE.0));
        assert_eq!(drained(&mut tracker), [btn(PointerButton::MIDDLE, false)]);
        assert!(tracker.enter_pointer([1., 2.]));
        for button in [PointerButton::LEFT, PointerButton::RIGHT] {
            assert!(tracker.held_buttons_mut().press(button.0));
            assert!(tracker.queue(btn(button, true)));
        }
        assert!(tracker.lose_pointer());
        assert_eq!(
            drained(&mut tracker),
            [
                InputEvent::PointerEnter { position: [1., 2.] },
                btn(PointerButton::LEFT, true),
                btn(PointerButton::RIGHT, true),
                btn(PointerButton::LEFT, false),
                btn(PointerButton::RIGHT, false),
                InputEvent::PointerLeave,
            ]
        );
        assert!(!tracker.release_button(PointerButton::LEFT.0));
        assert!(!tracker.lose_pointer());
        tracker.set_pointer_focused(true);
        assert!(tracker.lose_pointer());
        assert_eq!(drained(&mut tracker), [InputEvent::PointerLeave]);
        assert!(drained(&mut tracker).is_empty());
    }

    #[test]
    fn tracker_keyboard_seed_diffs_overflow_and_partial_drains() {
        let mut tracker = InputTracker::default();
        tracker.set_keyboard_focused(true);
        assert!(tracker.release_key(Key::A.0));
        assert_eq!(drained(&mut tracker), [key_ev(Key::A, false)]);
        assert!(tracker.seed_keyboard([Key::A.0, Key::SPACE.0]));
        assert!(tracker.keyboard_focused());
        assert_eq!(
            drained(&mut tracker),
            [
                held_key(Key::A),
                held_key(Key::SPACE),
                InputEvent::KeyboardEnter
            ]
        );
        assert!(tracker.seed_keyboard([Key::SPACE.0, Key::LEFT_SHIFT.0]));
        let mut out = [InputEvent::PointerLeave; 2];
        assert_eq!(tracker.drain_into(&mut out), 2);
        assert_eq!(out, [key_ev(Key::A, false), held_key(Key::LEFT_SHIFT)]);
        assert_eq!(drained(&mut tracker), [InputEvent::KeyboardEnter]);
        assert!(tracker.seed_keyboard([Key::SPACE.0; 40]));
        assert_eq!(
            drained(&mut tracker),
            [key_ev(Key::LEFT_SHIFT, false), InputEvent::KeyboardEnter]
        );
        assert!(tracker.seed_keyboard(0..(INPUT_QUEUE_CAPACITY / 2 + 1) as u32));
        assert_eq!(
            drained(&mut tracker),
            [InputEvent::Reset, InputEvent::KeyboardEnter]
        );
        assert_eq!(tracker.dropped(), 1);
        assert!(tracker.held_keys().codes().is_empty());
        assert!(tracker.keyboard_focused());
        tracker.held_keys_mut().seed(&[Key::LEFT_SHIFT.0, Key::A.0]);
        assert!(tracker.lose_keyboard());
        assert_eq!(
            drained(&mut tracker),
            [
                key_ev(Key::LEFT_SHIFT, false),
                key_ev(Key::A, false),
                InputEvent::KeyboardLeave
            ]
        );
        assert!(!tracker.lose_keyboard());
        assert!(!tracker.release_key(Key::A.0));
        assert!(drained(&mut tracker).is_empty());
    }

    #[test]
    fn held_codes_deduplicate_and_release_in_press_order() {
        let mut held = HeldCodes::default();
        assert!(held.press(30));
        assert!(!held.press(30));
        assert!(held.press(31));
        assert!(held.release(30));
        assert!(!held.release(30));
        let mut out = [0; 4];
        assert_eq!(held.take_all(&mut out), 1);
        assert_eq!(out[0], 31);
        assert!(!held.contains(31));
        assert!(held.press(99));
        assert!(held.release(99));
        assert!(!held.contains(99));
        held.seed(&[57, 57, 1]);
        assert!(held.contains(57));
        assert!(held.contains(1));
        for code in 100..100 + INPUT_QUEUE_CAPACITY {
            held.press(code as u32);
        }
        assert!(held.contains(129));
        assert!(!held.contains(130));
        assert!(!held.press(200));
    }

    #[cfg(feature = "gestures")]
    #[test]
    fn queued_gesture_units_follow_the_backend() {
        use crate::{Gesture, GesturePhase};
        let mut queue = InputQueue::default();
        let events = |pinch, swipe| {
            [
                Gesture::Pinch {
                    scale: 1.5,
                    rotation: 0.5,
                    delta: pinch,
                },
                Gesture::Swipe { delta: swipe },
            ]
            .map(|gesture| InputEvent::Gesture {
                gesture,
                phase: GesturePhase::Update,
            })
        };
        for e in events([3., 4.], [1., -1.]) {
            queue.push(e);
        }
        queue.rescale_positions([2., 0.5]);
        let mut out = [InputEvent::Reset; 2];
        assert_eq!(queue.drain_into(&mut out), 2);
        let swipe = if cfg!(target_os = "macos") {
            [1., -1.]
        } else {
            [2., -0.5]
        };
        assert_eq!(out, events([6., 2.], swipe));
    }

    #[test]
    fn rescale_positions_rewrites_queued_pointer_events() {
        let mut queue = InputQueue::default();
        queue.push(InputEvent::PointerEnter {
            position: [600., 400.],
        });
        queue.push(InputEvent::PointerAxis {
            axis: PointerAxis::VERTICAL,
            value: 30.,
        });
        queue.push(InputEvent::PointerAxis {
            axis: PointerAxis::HORIZONTAL,
            value: 10.,
        });
        queue.rescale_positions([2., 0.5]);
        let mut out = [InputEvent::Reset; 4];
        let count = queue.drain_into(&mut out);
        assert_eq!(
            &out[..count],
            [
                InputEvent::PointerEnter {
                    position: [1200., 200.],
                },
                InputEvent::PointerAxis {
                    axis: PointerAxis::VERTICAL,
                    value: 15.,
                },
                InputEvent::PointerAxis {
                    axis: PointerAxis::HORIZONTAL,
                    value: 20.,
                },
            ]
        );
    }
}
