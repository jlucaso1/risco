//! Pointer and keyboard events plus the bounded queue between the Wayland
//! dispatcher and callers. This module is compiled only with the `input`
//! feature, so the default build keeps the Space and Escape handling that
//! predates it.
//!
//! The queue has a fixed capacity. Pointer motion replaces a motion event
//! at the tail. When the queue is full, motion and scroll events drop
//! first. A key or button event evicts the oldest motion or scroll event.
//! If nothing can be evicted, the queue is cleared and a single
//! [`InputEvent::Reset`] takes its place instead of dropping the incoming
//! event. The same reset is queued when the set of held keys or buttons
//! overflows. A consumer that receives `Reset` must clear every piece of
//! state it derives from input, such as an active drag, held modifiers and
//! pressed buttons. That keeps a drag or a stuck key impossible even when
//! the queue or the held set cannot admit a release or a leave event.
//! Drops and resets are counted together by [`InputQueue::dropped`].

pub const INPUT_QUEUE_CAPACITY: usize = 64;

/// A key by its raw Linux evdev code from `linux/input-event-codes.h`.
/// Codes without a named constant stay usable as `Key(code)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Key(pub u32);

impl Key {
    pub const ESCAPE: Self = Self(1);
    pub const DIGIT_1: Self = Self(2);
    pub const DIGIT_2: Self = Self(3);
    pub const DIGIT_3: Self = Self(4);
    pub const DIGIT_4: Self = Self(5);
    pub const DIGIT_5: Self = Self(6);
    pub const DIGIT_6: Self = Self(7);
    pub const DIGIT_7: Self = Self(8);
    pub const DIGIT_8: Self = Self(9);
    pub const DIGIT_9: Self = Self(10);
    pub const DIGIT_0: Self = Self(11);
    pub const MINUS: Self = Self(12);
    pub const EQUAL: Self = Self(13);
    pub const BACKSPACE: Self = Self(14);
    pub const TAB: Self = Self(15);
    pub const Q: Self = Self(16);
    pub const W: Self = Self(17);
    pub const E: Self = Self(18);
    pub const R: Self = Self(19);
    pub const T: Self = Self(20);
    pub const Y: Self = Self(21);
    pub const U: Self = Self(22);
    pub const I: Self = Self(23);
    pub const O: Self = Self(24);
    pub const P: Self = Self(25);
    pub const LEFT_BRACE: Self = Self(26);
    pub const RIGHT_BRACE: Self = Self(27);
    pub const ENTER: Self = Self(28);
    pub const LEFT_CONTROL: Self = Self(29);
    pub const A: Self = Self(30);
    pub const S: Self = Self(31);
    pub const D: Self = Self(32);
    pub const F: Self = Self(33);
    pub const G: Self = Self(34);
    pub const H: Self = Self(35);
    pub const J: Self = Self(36);
    pub const K: Self = Self(37);
    pub const L: Self = Self(38);
    pub const SEMICOLON: Self = Self(39);
    pub const APOSTROPHE: Self = Self(40);
    pub const GRAVE: Self = Self(41);
    pub const LEFT_SHIFT: Self = Self(42);
    pub const BACKSLASH: Self = Self(43);
    pub const Z: Self = Self(44);
    pub const X: Self = Self(45);
    pub const C: Self = Self(46);
    pub const V: Self = Self(47);
    pub const B: Self = Self(48);
    pub const N: Self = Self(49);
    pub const M: Self = Self(50);
    pub const COMMA: Self = Self(51);
    pub const PERIOD: Self = Self(52);
    pub const SLASH: Self = Self(53);
    pub const RIGHT_SHIFT: Self = Self(54);
    pub const LEFT_ALT: Self = Self(56);
    pub const SPACE: Self = Self(57);
    pub const CAPS_LOCK: Self = Self(58);
    pub const F1: Self = Self(59);
    pub const F2: Self = Self(60);
    pub const F3: Self = Self(61);
    pub const F4: Self = Self(62);
    pub const F5: Self = Self(63);
    pub const F6: Self = Self(64);
    pub const F7: Self = Self(65);
    pub const F8: Self = Self(66);
    pub const F9: Self = Self(67);
    pub const F10: Self = Self(68);
    pub const NUM_LOCK: Self = Self(69);
    pub const SCROLL_LOCK: Self = Self(70);
    pub const F11: Self = Self(87);
    pub const F12: Self = Self(88);
    pub const RIGHT_CONTROL: Self = Self(97);
    pub const RIGHT_ALT: Self = Self(100);
    pub const HOME: Self = Self(102);
    pub const UP: Self = Self(103);
    pub const PAGE_UP: Self = Self(104);
    pub const LEFT: Self = Self(105);
    pub const RIGHT: Self = Self(106);
    pub const END: Self = Self(107);
    pub const DOWN: Self = Self(108);
    pub const PAGE_DOWN: Self = Self(109);
    pub const INSERT: Self = Self(110);
    pub const DELETE: Self = Self(111);
    pub const PAUSE: Self = Self(119);
    pub const LEFT_META: Self = Self(125);
    pub const RIGHT_META: Self = Self(126);
}

/// A pointer button by its raw evdev button code.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PointerButton(pub u32);

impl PointerButton {
    pub const LEFT: Self = Self(0x110);
    pub const RIGHT: Self = Self(0x111);
    pub const MIDDLE: Self = Self(0x112);
}

/// A scroll axis by its raw `wl_pointer.axis` code.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PointerAxis(pub u32);

impl PointerAxis {
    pub const VERTICAL: Self = Self(0);
    pub const HORIZONTAL: Self = Self(1);
}

/// One pointer or keyboard event. Coordinates are surface-local pixels with
/// positive Y down, matching flat layers. Scroll values use the same unit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum InputEvent {
    PointerEnter {
        position: [f32; 2],
    },
    PointerLeave,
    PointerMotion {
        position: [f32; 2],
    },
    PointerButton {
        button: PointerButton,
        pressed: bool,
    },
    PointerAxis {
        axis: PointerAxis,
        value: f32,
    },
    KeyboardEnter,
    KeyboardLeave,
    /// A key that was already down when keyboard focus arrived. This
    /// reports held state only, not a fresh press. It must not trigger
    /// the action a press triggers, such as deleting a selection for a
    /// key held before focus. The eventual release arrives as a normal
    /// unpressed `Key` event.
    HeldKey {
        key: Key,
    },
    Key {
        key: Key,
        pressed: bool,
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
    pub fn push(&mut self, event: InputEvent) -> bool {
        if event.is_motion()
            && self.len > 0
            && self.at(self.len - 1).is_some_and(InputEvent::is_motion)
        {
            self.put_at(self.len - 1, Some(event));
            return true;
        }
        let mut next = event;
        if self.len == INPUT_QUEUE_CAPACITY {
            self.dropped = self.dropped.saturating_add(1);
            if event.is_expendable() {
                return false;
            }
            if let Some(index) =
                (0..self.len).find(|&i| self.at(i).is_some_and(InputEvent::is_expendable))
            {
                self.remove_at(index);
            } else {
                self.head = 0;
                self.len = 0;
                next = InputEvent::Reset;
            }
        } else if event == InputEvent::Reset {
            self.dropped = self.dropped.saturating_add(1);
        }
        self.put_at(self.len, Some(next));
        self.len += 1;
        true
    }

    pub fn pop(&mut self) -> Option<InputEvent> {
        if self.len == 0 {
            return None;
        }
        let event = self.slots[self.head];
        self.slots[self.head] = None;
        self.head = (self.head + 1) % INPUT_QUEUE_CAPACITY;
        self.len -= 1;
        event
    }

    /// Copy up to `out.len()` events in arrival order and remove them.
    /// Events beyond the capacity of `out` stay queued.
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
        self.codes[index..self.len].rotate_left(1);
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

#[cfg(test)]
mod tests {
    use super::*;

    fn motion(x: f32) -> InputEvent {
        InputEvent::PointerMotion { position: [x, 0.] }
    }

    fn key(code: u32) -> InputEvent {
        InputEvent::Key {
            key: Key(code),
            pressed: true,
        }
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
        for i in 0..INPUT_QUEUE_CAPACITY {
            assert!(queue.push(key(i as u32 + 30)));
        }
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
    fn full_queue_drops_motion_and_scroll_before_keys() {
        let mut queue = InputQueue::default();
        assert!(queue.push(motion(1.)));
        for i in 0..INPUT_QUEUE_CAPACITY - 1 {
            assert!(queue.push(key(30 + i as u32)));
        }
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
        for i in 0..INPUT_QUEUE_CAPACITY {
            assert!(queue.push(key(30 + i as u32)));
        }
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
        for i in 0..INPUT_QUEUE_CAPACITY - 1 {
            assert!(queue.push(key(30 + i as u32)));
        }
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
}
