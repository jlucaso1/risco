// Apple virtual key codes index physical positions, independent of the
// current keyboard layout. Zero marks an unassigned position.
pub(super) fn evdev(key: u16) -> u32 {
    const KEYS: [u16; 128] = [
        30, 31, 32, 33, 35, 34, 44, 45, 46, 47, 86, 48, 16, 17, 18, 19, 21, 20, 2, 3, 4, 5, 7, 6,
        13, 10, 8, 12, 9, 11, 27, 24, 22, 26, 23, 25, 28, 38, 36, 40, 37, 39, 43, 51, 53, 49, 50,
        52, 15, 57, 41, 14, 0, 1, 126, 125, 42, 58, 56, 29, 54, 100, 97, 464, 187, 83, 0, 55, 0,
        78, 0, 69, 115, 114, 113, 98, 96, 0, 74, 188, 189, 117, 82, 79, 80, 81, 75, 76, 77, 71,
        190, 72, 73, 124, 89, 121, 63, 64, 65, 61, 66, 67, 94, 87, 122, 183, 186, 184, 0, 68, 0,
        88, 0, 185, 110, 102, 104, 111, 62, 107, 60, 109, 59, 105, 106, 108, 103, 0,
    ];
    match KEYS.get(usize::from(key)) {
        Some(&code) if code != 0 => u32::from(code),
        _ => 0x1000 + u32::from(key),
    }
}

const MODIFIERS: core::ops::RangeInclusive<u16> = 54..=63;

// IOLLEvent.h supplies left and right bits. When only the aggregate is
// present the other side may still be down, even after a queue reset.
fn modifier(key: u16, flags: usize, session: impl FnOnce(u16) -> Option<bool>) -> Option<bool> {
    let (aggregate, side, other) = match key {
        54 => (1 << 20, 16, 8),
        55 => (1 << 20, 8, 16),
        56 => (1 << 17, 2, 4),
        57 => return Some(flags & (1 << 16) != 0),
        58 => (1 << 19, 32, 64),
        59 => (1 << 18, 1, 0x2000),
        60 => (1 << 17, 4, 2),
        61 => (1 << 19, 64, 32),
        62 => (1 << 18, 0x2000, 1),
        63 => return Some(flags & (1 << 23) != 0),
        _ => return None,
    };
    if flags & aggregate == 0 {
        Some(false)
    } else if flags & (side | other) != 0 {
        Some(flags & side != 0)
    } else {
        session(key)
    }
}

#[cfg(feature = "input")]
pub(super) fn flags_changed(
    input: &mut super::input::InputTracker,
    key: u16,
    flags: usize,
    session: impl FnOnce(u16) -> Option<bool>,
) {
    match modifier(key, flags, session) {
        Some(true) => {
            input.press_key_event(evdev(key));
        }
        Some(false) => {
            input.release_key(evdev(key));
        }
        None => {}
    }
}

pub(super) fn held_positions(
    flags: usize,
    session: impl Fn(u16) -> Option<bool>,
) -> impl Iterator<Item = u32> {
    (0..128u16)
        .filter(move |&key| {
            let down = if MODIFIERS.contains(&key) {
                modifier(key, flags, &session)
            } else {
                session(key)
            };
            down == Some(true)
        })
        .map(evdev)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_bits_take_precedence_over_the_session_snapshot() {
        let shift = 1 << 17;
        let unused = |_| panic!("the event determines the modifier state");
        assert_eq!(modifier(56, 0, unused), Some(false));
        assert_eq!(modifier(56, shift | 4, unused), Some(false));
        assert_eq!(modifier(60, shift | 4, unused), Some(true));
        assert_eq!(modifier(57, 1 << 16, unused), Some(true));
        assert_eq!(modifier(63, 0, unused), Some(false));
        assert_eq!(
            held_positions((1 << 18) | 0x2000, |_| None).collect::<Vec<_>>(),
            [97]
        );
    }

    #[test]
    fn aggregate_flags_preserve_the_held_side_at_focus() {
        for (flags, left, right) in [
            (1 << 17, 56, 60),
            (1 << 18, 59, 62),
            (1 << 19, 58, 61),
            (1 << 20, 55, 54),
        ] {
            for (up, down) in [(left, right), (right, left)] {
                let session = |key| Some(key == down);
                assert_eq!(modifier(up, flags, session), Some(false));
                assert_eq!(modifier(down, flags, session), Some(true));
                assert_eq!(
                    held_positions(flags, session).collect::<Vec<_>>(),
                    [evdev(down)]
                );
            }
            assert_eq!(modifier(left, flags, |_| None), None);
            assert_eq!(held_positions(flags, |_| None).next(), None);
        }
    }

    #[cfg(feature = "input")]
    #[test]
    fn releasing_left_shift_after_reset_while_right_shift_stays_down() {
        use super::super::input::{InputEvent, InputTracker, Key};

        let mut input = InputTracker::default();
        let mut events = [InputEvent::Reset; 4];
        let shift = 1 << 17;
        input.seed_keyboard(held_positions(shift, |key| Some(matches!(key, 56 | 60))));
        assert_eq!(input.drain_into(&mut events), 3);
        input.queue_reset();
        flags_changed(&mut input, 56, shift, |key| Some(key == 60));
        assert_eq!(input.drain_into(&mut events), 2);
        assert_eq!(events[0], InputEvent::Reset);
        assert_eq!(
            events[1],
            InputEvent::Key {
                key: Key::LEFT_SHIFT,
                pressed: false
            }
        );
        assert!(!input.held_keys().contains(Key::LEFT_SHIFT.0));
    }

    #[test]
    fn positions_do_not_alias_modifiers_or_keypad() {
        assert_eq!(
            [55, 54, 59, 62, 56, 60, 58, 61].map(evdev),
            [125, 126, 29, 97, 42, 54, 56, 100]
        );
        assert_eq!(
            [53, 49, 36, 76, 123, 126, 122, 111].map(evdev),
            [1, 57, 28, 96, 105, 103, 59, 88]
        );
        for i in 0..128 {
            assert!((0..i).all(|j| evdev(j) != evdev(i)));
        }
    }
}
