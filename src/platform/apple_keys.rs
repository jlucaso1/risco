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

// IOLLEvent.h defines separate device bits for left and right modifiers.
// Some event sources expose only the device-independent aggregate.
const MODIFIERS: [(u16, usize, usize, usize); 10] = [
    (56, 1 << 17, 2, 4),
    (60, 1 << 17, 4, 2),
    (59, 1 << 18, 1, 0x2000),
    (62, 1 << 18, 0x2000, 1),
    (58, 1 << 19, 32, 64),
    (61, 1 << 19, 64, 32),
    (55, 1 << 20, 8, 16),
    (54, 1 << 20, 16, 8),
    (57, 1 << 16, 0, 0),
    (63, 1 << 23, 0, 0),
];

pub(super) fn modifier(key: u16, flags: usize, held: bool) -> bool {
    let Some(&(_, aggregate, side, other)) = MODIFIERS.iter().find(|&&(code, ..)| code == key)
    else {
        return false;
    };
    if flags & aggregate == 0 {
        return false;
    }
    if side == 0 {
        return true;
    }
    if flags & (side | other) != 0 {
        return flags & side != 0;
    }
    !held
}

pub(super) fn held_modifiers(flags: usize) -> impl Iterator<Item = u32> {
    MODIFIERS
        .into_iter()
        .filter(move |&(_, aggregate, side, _)| {
            flags & aggregate != 0 && (side == 0 || flags & side != 0)
        })
        .map(|(key, ..)| evdev(key))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn releasing_a_modifier_held_before_focus_does_not_press_it() {
        let shift = 1 << 17;
        assert_eq!(held_modifiers(shift | 2).collect::<Vec<_>>(), [42]);
        assert!(!modifier(56, 0, false));
        assert!(!modifier(56, shift | 4, true));
        assert!(modifier(60, shift | 4, false));
        assert_eq!(held_modifiers((1 << 18) | 0x2000).collect::<Vec<_>>(), [97]);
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
