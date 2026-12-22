//! Pure text segmentation shared by shaped drawing and by callers that
//! map byte offsets to cursor or selection positions.
//!
//! This module owns no font data and draws nothing. [`graphemes`]
//! implements the extended grapheme cluster rules of UAX #29 with
//! hand-written range tables for the scripts drawing code meets in
//! practice (Latin, Hebrew, Arabic, common Indic, Hangul and emoji).
//! The tables are subsets: a character outside every table is its own
//! cluster, which keeps the boundary set safe (never inside a scalar)
//! at the cost of splitting clusters in scripts the tables omit.
//!
//! The bidirectional resolver used by the shaper lives here as well.
//! It implements the weak, neutral and implicit rules (W1 to W7, N1,
//! N2, I1, I2 and the L1, L2 reordering) of UAX #9 for a single
//! paragraph with automatic embedding direction. Explicit embedding
//! and isolate controls (RLE, LRE, RLI and friends) are treated as
//! zero width format characters and bracket pairs are not resolved
//! (rule N0 is skipped), so text that relies on those controls can
//! order differently from a full implementation. Nothing here errors
//! or panics on any input.

use core::{iter::Peekable, ops::Range, str::CharIndices};

/// Iterator over the extended grapheme clusters of one text as byte
/// ranges. See [`graphemes`].
pub struct Graphemes<'a> {
    indices: Peekable<CharIndices<'a>>,
    start: usize,
    prev_end: usize,
    regional_odd: bool,
    indic: Indic,
    emoji_zwj: EmojiZwj,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EmojiZwj {
    None,
    Pictograph,
    // A pictograph, any Extend code points, then one ZWJ (GB11).
    PictographJoiner,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Indic {
    None,
    Consonant,
    ConsonantLinker,
}

/// Cluster boundaries of `text`, allocation free and lazy.
///
/// Concatenating the slices yields `text`. Empty text yields nothing.
/// A cluster ends after a control character, a carriage return or a
/// line feed, and `"\r\n"` is one cluster, so callers that also split
/// lines can drop the line ending cluster or keep it as text.
pub fn graphemes<'a>(text: &'a str) -> Graphemes<'a> {
    Graphemes {
        indices: text.char_indices().peekable(),
        start: 0,
        prev_end: 0,
        regional_odd: false,
        indic: Indic::None,
        emoji_zwj: EmojiZwj::None,
    }
}

pub(crate) fn in_ranges(cp: u32, ranges: &[(u32, u32)]) -> bool {
    ranges
        .binary_search_by(|&(lo, hi)| {
            if cp < lo {
                core::cmp::Ordering::Greater
            } else if cp > hi {
                core::cmp::Ordering::Less
            } else {
                core::cmp::Ordering::Equal
            }
        })
        .is_ok()
}

/// Combining marks, emoji modifiers and tag characters (GB9 Extend),
/// plus ZWNJ, which UAX #29 folds into Extend. The ranges cover the
/// widely used blocks. A mark outside them still renders, it only
/// forms its own cluster.
pub(crate) fn is_extend(ch: char) -> bool {
    let cp = ch as u32;
    cp == 0x200C
        || in_ranges(cp, EXTEND)
        || (0x1F3FB..=0x1F3FF).contains(&cp)
        || (0xE0020..=0xE007F).contains(&cp)
        || cp == 0x20E3
}

const EXTEND: &[(u32, u32)] = &[
    (0x300, 0x36F),
    (0x483, 0x489),
    (0x591, 0x5BD),
    (0x5BF, 0x5BF),
    (0x5C1, 0x5C2),
    (0x5C4, 0x5C5),
    (0x5C7, 0x5C7),
    (0x610, 0x61A),
    (0x64B, 0x65F),
    (0x670, 0x670),
    (0x6D6, 0x6DC),
    (0x6DF, 0x6E4),
    (0x6E7, 0x6E8),
    (0x6EA, 0x6ED),
    (0x711, 0x711),
    (0x730, 0x74A),
    (0x7A6, 0x7B0),
    (0x7EB, 0x7F3),
    (0x7FD, 0x7FD),
    (0x816, 0x819),
    (0x81B, 0x823),
    (0x825, 0x827),
    (0x829, 0x82D),
    (0x859, 0x85B),
    (0x897, 0x89F),
    (0x8CA, 0x8E1),
    (0x8E3, 0x902),
    (0x93A, 0x93A),
    (0x93C, 0x93C),
    (0x941, 0x948),
    (0x94D, 0x94D),
    (0x951, 0x957),
    (0x962, 0x963),
    (0x981, 0x981),
    (0x9BC, 0x9BC),
    (0x9C1, 0x9C4),
    (0x9CD, 0x9CD),
    (0x9E2, 0x9E3),
    (0x9FE, 0x9FE),
    (0xA01, 0xA02),
    (0xA3C, 0xA3C),
    (0xA41, 0xA42),
    (0xA47, 0xA48),
    (0xA4B, 0xA4D),
    (0xA51, 0xA51),
    (0xA70, 0xA71),
    (0xA75, 0xA75),
    (0xA81, 0xA82),
    (0xABC, 0xABC),
    (0xAC1, 0xAC5),
    (0xAC7, 0xAC8),
    (0xACD, 0xACD),
    (0xAE2, 0xAE3),
    (0xAFA, 0xAFF),
    (0xB01, 0xB01),
    (0xB3C, 0xB3C),
    (0xB3F, 0xB3F),
    (0xB41, 0xB44),
    (0xB4D, 0xB4D),
    (0xB55, 0xB56),
    (0xB62, 0xB63),
    (0xB82, 0xB82),
    (0xBC0, 0xBC0),
    (0xBCD, 0xBCD),
    (0xC00, 0xC00),
    (0xC04, 0xC04),
    (0xC3C, 0xC3C),
    (0xC3E, 0xC40),
    (0xC46, 0xC48),
    (0xC4A, 0xC4D),
    (0xC55, 0xC56),
    (0xC62, 0xC63),
    (0xC81, 0xC81),
    (0xCBC, 0xCBC),
    (0xCBF, 0xCBF),
    (0xCC6, 0xCC6),
    (0xCCC, 0xCCD),
    (0xCE2, 0xCE3),
    (0xD00, 0xD01),
    (0xD3B, 0xD3C),
    (0xD41, 0xD44),
    (0xD4D, 0xD4D),
    (0xD62, 0xD63),
    (0xD81, 0xD81),
    (0xDCA, 0xDCA),
    (0xDD2, 0xDD4),
    (0xDD6, 0xDD6),
    (0xE31, 0xE31),
    (0xE34, 0xE3A),
    (0xE47, 0xE4E),
    (0xEB1, 0xEB1),
    (0xEB4, 0xEBC),
    (0xEC8, 0xECE),
    (0xF18, 0xF19),
    (0xF35, 0xF35),
    (0xF37, 0xF37),
    (0xF39, 0xF39),
    (0xF71, 0xF7E),
    (0xF80, 0xF84),
    (0xF86, 0xF87),
    (0xF8D, 0xF97),
    (0xF99, 0xFBC),
    (0xFC6, 0xFC6),
    (0x102D, 0x1030),
    (0x1032, 0x1037),
    (0x1039, 0x103A),
    (0x103D, 0x103E),
    (0x1058, 0x1059),
    (0x105E, 0x1060),
    (0x1071, 0x1074),
    (0x1082, 0x1082),
    (0x1085, 0x1086),
    (0x108D, 0x108D),
    (0x109D, 0x109D),
    (0x135D, 0x135F),
    (0x1712, 0x1714),
    (0x1732, 0x1733),
    (0x1752, 0x1753),
    (0x1772, 0x1773),
    (0x17B4, 0x17B5),
    (0x17B7, 0x17BD),
    (0x17C6, 0x17C6),
    (0x17C9, 0x17D3),
    (0x17DD, 0x17DD),
    (0x180B, 0x180D),
    (0x180F, 0x180F),
    (0x1885, 0x1886),
    (0x18A9, 0x18A9),
    (0x1920, 0x1922),
    (0x1927, 0x1928),
    (0x1932, 0x1932),
    (0x1939, 0x193B),
    (0x1A17, 0x1A18),
    (0x1A1B, 0x1A1B),
    (0x1A56, 0x1A56),
    (0x1A58, 0x1A5E),
    (0x1A60, 0x1A60),
    (0x1A62, 0x1A62),
    (0x1A65, 0x1A6C),
    (0x1A73, 0x1A7C),
    (0x1A7F, 0x1A7F),
    (0x1AB0, 0x1ACE),
    (0x1B00, 0x1B03),
    (0x1B34, 0x1B34),
    (0x1B36, 0x1B3A),
    (0x1B3C, 0x1B3C),
    (0x1B42, 0x1B42),
    (0x1B6B, 0x1B73),
    (0x1B80, 0x1B81),
    (0x1BA2, 0x1BA5),
    (0x1BA8, 0x1BA9),
    (0x1BAB, 0x1BAD),
    (0x1BE6, 0x1BE6),
    (0x1BE8, 0x1BE9),
    (0x1BED, 0x1BED),
    (0x1BEF, 0x1BF1),
    (0x1C2C, 0x1C33),
    (0x1C36, 0x1C37),
    (0x1CD0, 0x1CD2),
    (0x1CD4, 0x1CE0),
    (0x1CE2, 0x1CE8),
    (0x1CED, 0x1CED),
    (0x1CF4, 0x1CF4),
    (0x1CF8, 0x1CF9),
    (0x1DC0, 0x1DFF),
    (0x20D0, 0x20F0),
    (0x2CEF, 0x2CF1),
    (0x2D7F, 0x2D7F),
    (0x2DE0, 0x2DFF),
    (0x302A, 0x302D),
    (0x3099, 0x309A),
    (0xA66F, 0xA672),
    (0xA674, 0xA67D),
    (0xA69E, 0xA69F),
    (0xA6F0, 0xA6F1),
    (0xA802, 0xA802),
    (0xA806, 0xA806),
    (0xA80B, 0xA80B),
    (0xA825, 0xA826),
    (0xA82C, 0xA82C),
    (0xA8C4, 0xA8C5),
    (0xA8E0, 0xA8F1),
    (0xA8FF, 0xA8FF),
    (0xA926, 0xA92D),
    (0xA947, 0xA951),
    (0xA980, 0xA982),
    (0xA9B3, 0xA9B3),
    (0xA9B6, 0xA9B9),
    (0xA9BC, 0xA9BD),
    (0xA9E5, 0xA9E5),
    (0xAA29, 0xAA2E),
    (0xAA31, 0xAA32),
    (0xAA35, 0xAA36),
    (0xAA43, 0xAA43),
    (0xAA4C, 0xAA4C),
    (0xAA7C, 0xAA7C),
    (0xAAB0, 0xAAB0),
    (0xAAB2, 0xAAB4),
    (0xAAB7, 0xAAB8),
    (0xAABE, 0xAABF),
    (0xAAC1, 0xAAC1),
    (0xAAEC, 0xAAED),
    (0xAAF6, 0xAAF6),
    (0xABE5, 0xABE5),
    (0xABE8, 0xABE8),
    (0xABED, 0xABED),
    (0xFB1E, 0xFB1E),
    (0xFE00, 0xFE0F),
    (0xFE20, 0xFE2F),
    (0xFF9E, 0xFF9F),
    (0x101FD, 0x101FD),
    (0x102E0, 0x102E0),
    (0x10376, 0x1037A),
    (0x10A01, 0x10A03),
    (0x10A05, 0x10A06),
    (0x10A0C, 0x10A0F),
    (0x10A38, 0x10A3A),
    (0x10A3F, 0x10A3F),
    (0x10AE5, 0x10AE6),
    (0x10D24, 0x10D27),
    (0x10D69, 0x10D6D),
    (0x10EAB, 0x10EAC),
    (0x10EFA, 0x10EFF),
    (0x10F46, 0x10F50),
    (0x10F82, 0x10F85),
    (0x11001, 0x11001),
    (0x11038, 0x11046),
    (0x11070, 0x11070),
    (0x11073, 0x11074),
    (0x1107F, 0x11081),
    (0x110B3, 0x110B6),
    (0x110B9, 0x110BA),
    (0x110C2, 0x110C2),
    (0x11100, 0x11102),
    (0x11127, 0x1112B),
    (0x1112D, 0x11134),
    (0x11173, 0x11173),
    (0x11180, 0x11181),
    (0x111B6, 0x111BE),
    (0x111C9, 0x111CC),
    (0x111CF, 0x111CF),
    (0x1122F, 0x11231),
    (0x11234, 0x11234),
    (0x11236, 0x11237),
    (0x1123E, 0x1123E),
    (0x11241, 0x11241),
    (0x112DF, 0x112DF),
    (0x112E3, 0x112EA),
    (0x11300, 0x11301),
    (0x1133B, 0x1133C),
    (0x11340, 0x11340),
    (0x11366, 0x1136C),
    (0x11370, 0x11374),
    (0x113BB, 0x113C0),
    (0x113CE, 0x113CE),
    (0x113D0, 0x113D0),
    (0x113D2, 0x113D2),
    (0x113E1, 0x113E2),
    (0x11438, 0x1143F),
    (0x11442, 0x11444),
    (0x11446, 0x11446),
    (0x1145E, 0x1145E),
    (0x114B3, 0x114B8),
    (0x114BA, 0x114BA),
    (0x114BF, 0x114C0),
    (0x114C2, 0x114C3),
    (0x115B2, 0x115B5),
    (0x115BC, 0x115BD),
    (0x115BF, 0x115C0),
    (0x115DC, 0x115DD),
    (0x11633, 0x1163A),
    (0x1163D, 0x1163D),
    (0x1163F, 0x11640),
    (0x116AB, 0x116AB),
    (0x116AD, 0x116AD),
    (0x116B0, 0x116B5),
    (0x116B7, 0x116B7),
    (0x1171D, 0x1171D),
    (0x1171F, 0x1171F),
    (0x11722, 0x11725),
    (0x11727, 0x1172B),
    (0x1182F, 0x11837),
    (0x11839, 0x1183A),
    (0x1193B, 0x1193C),
    (0x1193E, 0x1193E),
    (0x11943, 0x11943),
    (0x119D4, 0x119D7),
    (0x119DA, 0x119DB),
    (0x119E0, 0x119E0),
    (0x11A01, 0x11A0A),
    (0x11A33, 0x11A38),
    (0x11A3B, 0x11A3E),
    (0x11A47, 0x11A47),
    (0x11A51, 0x11A56),
    (0x11A59, 0x11A5B),
    (0x11A8A, 0x11A96),
    (0x11A98, 0x11A99),
    (0x11C30, 0x11C36),
    (0x11C38, 0x11C3D),
    (0x11C3F, 0x11C3F),
    (0x11C92, 0x11CA7),
    (0x11CAA, 0x11CB0),
    (0x11CB2, 0x11CB3),
    (0x11CB5, 0x11CB6),
    (0x11D31, 0x11D36),
    (0x11D3A, 0x11D3A),
    (0x11D3C, 0x11D3D),
    (0x11D3F, 0x11D45),
    (0x11D47, 0x11D47),
    (0x11D90, 0x11D91),
    (0x11D95, 0x11D95),
    (0x11D97, 0x11D97),
    (0x11EF3, 0x11EF4),
    (0x11F00, 0x11F01),
    (0x11F36, 0x11F3A),
    (0x11F40, 0x11F40),
    (0x11F42, 0x11F42),
    (0x11F5A, 0x11F5A),
    (0x13440, 0x13440),
    (0x13447, 0x13455),
    (0x1611E, 0x16129),
    (0x1612D, 0x1612F),
    (0x16AF0, 0x16AF4),
    (0x16B30, 0x16B36),
    (0x16F4F, 0x16F4F),
    (0x16F8F, 0x16F92),
    (0x16FE4, 0x16FE4),
    (0x1BC9D, 0x1BC9E),
    (0x1CF00, 0x1CF2D),
    (0x1CF30, 0x1CF46),
    (0x1D167, 0x1D169),
    (0x1D17B, 0x1D182),
    (0x1D185, 0x1D18B),
    (0x1D1AA, 0x1D1AD),
    (0x1D242, 0x1D244),
    (0x1DA00, 0x1DA36),
    (0x1DA3B, 0x1DA6C),
    (0x1DA75, 0x1DA75),
    (0x1DA84, 0x1DA84),
    (0x1DA9B, 0x1DA9F),
    (0x1DAA1, 0x1DAAF),
    (0x1E000, 0x1E006),
    (0x1E008, 0x1E018),
    (0x1E01B, 0x1E021),
    (0x1E023, 0x1E024),
    (0x1E026, 0x1E02A),
    (0x1E08F, 0x1E08F),
    (0x1E130, 0x1E136),
    (0x1E2AE, 0x1E2AE),
    (0x1E2EC, 0x1E2EF),
    (0x1E4EC, 0x1E4EF),
    (0x1E5EE, 0x1E5EF),
    (0x1E6E3, 0x1E6E3),
    (0x1E6E6, 0x1E6E6),
    (0x1E6EE, 0x1E6EF),
    (0x1E6F5, 0x1E6F5),
    (0x1E8D0, 0x1E8D6),
    (0x1E944, 0x1E94A),
    (0xE0100, 0xE01EF),
];

const SPACING_MARK: &[(u32, u32)] = &[
    (0x903, 0x903),
    (0x93B, 0x93B),
    (0x93E, 0x940),
    (0x949, 0x94C),
    (0x94E, 0x94F),
    (0x982, 0x983),
    (0x9BE, 0x9C0),
    (0x9C7, 0x9C8),
    (0x9CB, 0x9CC),
    (0x9D7, 0x9D7),
    (0xA03, 0xA03),
    (0xA3E, 0xA40),
    (0xA83, 0xA83),
    (0xABE, 0xAC0),
    (0xAC9, 0xAC9),
    (0xACB, 0xACC),
    (0xB02, 0xB03),
    (0xB3E, 0xB3E),
    (0xB40, 0xB40),
    (0xB47, 0xB48),
    (0xB4B, 0xB4C),
    (0xB57, 0xB57),
    (0xBBE, 0xBBF),
    (0xBC1, 0xBC2),
    (0xBC6, 0xBC8),
    (0xBCA, 0xBCC),
    (0xBD7, 0xBD7),
    (0xC01, 0xC03),
    (0xC41, 0xC44),
    (0xC82, 0xC83),
    (0xCBE, 0xCBE),
    (0xCC0, 0xCC4),
    (0xCC7, 0xCC8),
    (0xCCA, 0xCCB),
    (0xCD5, 0xCD6),
    (0xCF3, 0xCF3),
    (0xD02, 0xD03),
    (0xD3E, 0xD40),
    (0xD46, 0xD48),
    (0xD4A, 0xD4C),
    (0xD57, 0xD57),
    (0xD82, 0xD83),
    (0xDCF, 0xDD1),
    (0xDD8, 0xDDF),
    (0xDF2, 0xDF3),
    (0xE33, 0xE33),
    (0xEB3, 0xEB3),
    (0xF3E, 0xF3F),
    (0xF7F, 0xF7F),
    (0x1031, 0x1031),
    (0x103B, 0x103C),
    (0x1056, 0x1057),
    (0x1084, 0x1084),
    (0x1715, 0x1715),
    (0x1734, 0x1734),
    (0x17B6, 0x17B6),
    (0x17BE, 0x17C5),
    (0x17C7, 0x17C8),
    (0x1923, 0x1926),
    (0x1929, 0x192B),
    (0x1930, 0x1931),
    (0x1933, 0x1938),
    (0x1A19, 0x1A1A),
    (0x1A55, 0x1A55),
    (0x1A57, 0x1A57),
    (0x1A6D, 0x1A72),
    (0x1ACF, 0x1ADD),
    (0x1AE0, 0x1AEB),
    (0x1B04, 0x1B04),
    (0x1B35, 0x1B35),
    (0x1B3B, 0x1B3B),
    (0x1B3D, 0x1B41),
    (0x1B43, 0x1B44),
    (0x1B82, 0x1B82),
    (0x1BA1, 0x1BA1),
    (0x1BA6, 0x1BA7),
    (0x1BAA, 0x1BAA),
    (0x1BE7, 0x1BE7),
    (0x1BEA, 0x1BEC),
    (0x1BEE, 0x1BEE),
    (0x1BF2, 0x1BF3),
    (0x1C24, 0x1C2B),
    (0x1C34, 0x1C35),
    (0x1CE1, 0x1CE1),
    (0x1CF7, 0x1CF7),
    (0x302E, 0x302F),
    (0xA823, 0xA824),
    (0xA827, 0xA827),
    (0xA880, 0xA881),
    (0xA8B4, 0xA8C3),
    (0xA952, 0xA953),
    (0xA983, 0xA983),
    (0xA9B4, 0xA9B5),
    (0xA9BA, 0xA9BB),
    (0xA9BE, 0xA9C0),
    (0xAA2F, 0xAA30),
    (0xAA33, 0xAA34),
    (0xAA4D, 0xAA4D),
    (0xAAEB, 0xAAEB),
    (0xAAEE, 0xAAEF),
    (0xAAF5, 0xAAF5),
    (0xABE3, 0xABE4),
    (0xABE6, 0xABE7),
    (0xABE9, 0xABEA),
    (0xABEC, 0xABEC),
    (0x11000, 0x11000),
    (0x11002, 0x11002),
    (0x11082, 0x11082),
    (0x110B0, 0x110B2),
    (0x110B7, 0x110B8),
    (0x1112C, 0x1112C),
    (0x11145, 0x11146),
    (0x11182, 0x11182),
    (0x111B3, 0x111B5),
    (0x111BF, 0x111C0),
    (0x111CE, 0x111CE),
    (0x1122C, 0x1122E),
    (0x11232, 0x11233),
    (0x11235, 0x11235),
    (0x112E0, 0x112E2),
    (0x11302, 0x11303),
    (0x1133E, 0x1133F),
    (0x11341, 0x11344),
    (0x11347, 0x11348),
    (0x1134B, 0x1134D),
    (0x11357, 0x11357),
    (0x11362, 0x11363),
    (0x113B8, 0x113BA),
    (0x113C2, 0x113C2),
    (0x113C5, 0x113C5),
    (0x113C7, 0x113CA),
    (0x113CC, 0x113CD),
    (0x113CF, 0x113CF),
    (0x11435, 0x11437),
    (0x11440, 0x11441),
    (0x11445, 0x11445),
    (0x114B0, 0x114B2),
    (0x114B9, 0x114B9),
    (0x114BB, 0x114BE),
    (0x114C1, 0x114C1),
    (0x115AF, 0x115B1),
    (0x115B8, 0x115BB),
    (0x115BE, 0x115BE),
    (0x11630, 0x11632),
    (0x1163B, 0x1163C),
    (0x1163E, 0x1163E),
    (0x116AC, 0x116AC),
    (0x116AE, 0x116AF),
    (0x116B6, 0x116B6),
    (0x1171E, 0x1171E),
    (0x11726, 0x11726),
    (0x1182C, 0x1182E),
    (0x11838, 0x11838),
    (0x11930, 0x11935),
    (0x11937, 0x11938),
    (0x1193D, 0x1193D),
    (0x11940, 0x11940),
    (0x11942, 0x11942),
    (0x119D1, 0x119D3),
    (0x119DC, 0x119DF),
    (0x119E4, 0x119E4),
    (0x11A39, 0x11A39),
    (0x11A57, 0x11A58),
    (0x11A97, 0x11A97),
    (0x11B60, 0x11B67),
    (0x11C2F, 0x11C2F),
    (0x11C3E, 0x11C3E),
    (0x11CA9, 0x11CA9),
    (0x11CB1, 0x11CB1),
    (0x11CB4, 0x11CB4),
    (0x11D8A, 0x11D8E),
    (0x11D93, 0x11D94),
    (0x11D96, 0x11D96),
    (0x11EF5, 0x11EF6),
    (0x11F03, 0x11F03),
    (0x11F34, 0x11F35),
    (0x11F3E, 0x11F3F),
    (0x11F41, 0x11F41),
    (0x1612A, 0x1612C),
    (0x16F51, 0x16F87),
    (0x16FF0, 0x16FF1),
    (0x1D165, 0x1D166),
    (0x1D16D, 0x1D172),
];

const PREPEND: &[(u32, u32)] = &[
    (0x600, 0x605),
    (0x6DD, 0x6DD),
    (0x70F, 0x70F),
    (0x890, 0x891),
    (0x8E2, 0x8E2),
    (0xD4E, 0xD4E),
    (0x110BD, 0x110BD),
    (0x110CD, 0x110CD),
    (0x111C2, 0x111C3),
];

const PICTOGRAPHIC: &[(u32, u32)] = &[
    (0xA9, 0xA9),
    (0xAE, 0xAE),
    (0x203C, 0x203C),
    (0x2049, 0x2049),
    (0x2122, 0x2122),
    (0x2139, 0x2139),
    (0x2194, 0x2199),
    (0x21A9, 0x21AA),
    (0x231A, 0x231B),
    (0x2328, 0x2328),
    (0x23CF, 0x23CF),
    (0x23E9, 0x23F3),
    (0x23F8, 0x23FA),
    (0x24C2, 0x24C2),
    (0x25AA, 0x25AB),
    (0x25B6, 0x25B6),
    (0x25C0, 0x25C0),
    (0x25FB, 0x25FE),
    (0x2600, 0x2604),
    (0x260E, 0x260E),
    (0x2611, 0x2611),
    (0x2614, 0x2615),
    (0x2618, 0x2618),
    (0x261D, 0x261D),
    (0x2620, 0x2620),
    (0x2622, 0x2623),
    (0x2626, 0x2626),
    (0x262A, 0x262A),
    (0x262E, 0x262F),
    (0x2638, 0x263A),
    (0x2640, 0x2640),
    (0x2642, 0x2642),
    (0x2648, 0x2653),
    (0x265F, 0x2660),
    (0x2663, 0x2663),
    (0x2665, 0x2666),
    (0x2668, 0x2668),
    (0x267B, 0x267B),
    (0x267E, 0x267F),
    (0x2692, 0x2697),
    (0x2699, 0x2699),
    (0x269B, 0x269C),
    (0x26A0, 0x26A1),
    (0x26A7, 0x26A7),
    (0x26AA, 0x26AB),
    (0x26B0, 0x26B1),
    (0x26BD, 0x26BE),
    (0x26C4, 0x26C5),
    (0x26C8, 0x26C8),
    (0x26CE, 0x26CF),
    (0x26D1, 0x26D1),
    (0x26D3, 0x26D4),
    (0x26E9, 0x26EA),
    (0x26F0, 0x26F5),
    (0x26F7, 0x26FA),
    (0x26FD, 0x26FD),
    (0x2702, 0x2702),
    (0x2705, 0x2705),
    (0x2708, 0x270D),
    (0x270F, 0x270F),
    (0x2712, 0x2712),
    (0x2714, 0x2714),
    (0x2716, 0x2716),
    (0x271D, 0x271D),
    (0x2721, 0x2721),
    (0x2728, 0x2728),
    (0x2733, 0x2734),
    (0x2744, 0x2744),
    (0x2747, 0x2747),
    (0x274C, 0x274C),
    (0x274E, 0x274E),
    (0x2753, 0x2755),
    (0x2757, 0x2757),
    (0x2763, 0x2764),
    (0x2795, 0x2797),
    (0x27A1, 0x27A1),
    (0x27B0, 0x27B0),
    (0x27BF, 0x27BF),
    (0x2934, 0x2935),
    (0x2B05, 0x2B07),
    (0x2B1B, 0x2B1C),
    (0x2B50, 0x2B50),
    (0x2B55, 0x2B55),
    (0x3030, 0x3030),
    (0x303D, 0x303D),
    (0x3297, 0x3297),
    (0x3299, 0x3299),
    (0x1F004, 0x1F004),
    (0x1F02C, 0x1F02F),
    (0x1F094, 0x1F09F),
    (0x1F0AF, 0x1F0B0),
    (0x1F0C0, 0x1F0C0),
    (0x1F0CF, 0x1F0D0),
    (0x1F0F6, 0x1F0FF),
    (0x1F170, 0x1F171),
    (0x1F17E, 0x1F17F),
    (0x1F18E, 0x1F18E),
    (0x1F191, 0x1F19A),
    (0x1F1AE, 0x1F1E5),
    (0x1F201, 0x1F20F),
    (0x1F21A, 0x1F21A),
    (0x1F22F, 0x1F22F),
    (0x1F232, 0x1F23A),
    (0x1F23C, 0x1F23F),
    (0x1F249, 0x1F25F),
    (0x1F266, 0x1F321),
    (0x1F324, 0x1F393),
    (0x1F396, 0x1F397),
    (0x1F399, 0x1F39B),
    (0x1F39E, 0x1F3F0),
    (0x1F3F3, 0x1F3F5),
    (0x1F3F7, 0x1F3FA),
    (0x1F400, 0x1F4FD),
    (0x1F4FF, 0x1F53D),
    (0x1F549, 0x1F54E),
    (0x1F550, 0x1F567),
    (0x1F56F, 0x1F570),
    (0x1F573, 0x1F57A),
    (0x1F587, 0x1F587),
    (0x1F58A, 0x1F58D),
    (0x1F590, 0x1F590),
    (0x1F595, 0x1F596),
    (0x1F5A4, 0x1F5A5),
    (0x1F5A8, 0x1F5A8),
    (0x1F5B1, 0x1F5B2),
    (0x1F5BC, 0x1F5BC),
    (0x1F5C2, 0x1F5C4),
    (0x1F5D1, 0x1F5D3),
    (0x1F5DC, 0x1F5DE),
    (0x1F5E1, 0x1F5E1),
    (0x1F5E3, 0x1F5E3),
    (0x1F5E8, 0x1F5E8),
    (0x1F5EF, 0x1F5EF),
    (0x1F5F3, 0x1F5F3),
    (0x1F5FA, 0x1F64F),
    (0x1F680, 0x1F6C5),
    (0x1F6CB, 0x1F6D2),
    (0x1F6D5, 0x1F6E5),
    (0x1F6E9, 0x1F6E9),
    (0x1F6EB, 0x1F6F0),
    (0x1F6F3, 0x1F6FF),
    (0x1F7DA, 0x1F7FF),
    (0x1F80C, 0x1F80F),
    (0x1F848, 0x1F84F),
    (0x1F85A, 0x1F85F),
    (0x1F888, 0x1F88F),
    (0x1F8AE, 0x1F8AF),
    (0x1F8BC, 0x1F8BF),
    (0x1F8C2, 0x1F8CF),
    (0x1F8D9, 0x1F8FF),
    (0x1F90C, 0x1F93A),
    (0x1F93C, 0x1F945),
    (0x1F947, 0x1F9FF),
    (0x1FA58, 0x1FA5F),
    (0x1FA6E, 0x1FAFF),
    (0x1FC00, 0x1FFFD),
];

pub(crate) fn is_pictographic(ch: char) -> bool {
    in_ranges(ch as u32, PICTOGRAPHIC)
}

/// Indic_Conjunct_Break=Linker codepoints. Not every virama is a
/// linker: Tamil, Kannada, Gurmukhi and Sinhala viramas do not
/// join conjuncts under GB9c (verified against Node Intl.Segmenter
/// per script), so only these six carry linker state.
fn is_linker(ch: char) -> bool {
    matches!(
        ch as u32,
        0x094D | 0x09CD | 0x0ACD | 0x0B4D | 0x0C4D | 0x0D4D
    )
}

fn is_indic_consonant(ch: char) -> bool {
    // Indic_Conjunct_Break=Consonant ranges, probed against Node
    // Intl.Segmenter (a codepoint counts only when it joins after
    // a linker but not after a plain consonant). Independent
    // vowels such as U+0D60/U+0D61 are excluded, as are consonants
    // of scripts whose virama is not a GB9c linker.
    in_ranges(
        ch as u32,
        &[
            (0x915, 0x939),
            (0x958, 0x95F),
            (0x978, 0x97F),
            (0x995, 0x9A8),
            (0x9AA, 0x9B0),
            (0x9B2, 0x9B2),
            (0x9B6, 0x9B9),
            (0x9DC, 0x9DD),
            (0x9DF, 0x9DF),
            (0x9F0, 0x9F1),
            (0xA95, 0xAA8),
            (0xAAA, 0xAB0),
            (0xAB2, 0xAB3),
            (0xAB5, 0xAB9),
            (0xAF9, 0xAF9),
            (0xB15, 0xB28),
            (0xB2A, 0xB30),
            (0xB32, 0xB33),
            (0xB35, 0xB39),
            (0xB5C, 0xB5D),
            (0xB5F, 0xB5F),
            (0xB71, 0xB71),
            (0xC15, 0xC28),
            (0xC2A, 0xC39),
            (0xC58, 0xC5A),
            (0xD15, 0xD3A),
            (0x1000, 0x102A),
            (0x103F, 0x103F),
            (0x1050, 0x1055),
            (0x105A, 0x105D),
            (0x1061, 0x1061),
            (0x1065, 0x1066),
            (0x106E, 0x1070),
            (0x1075, 0x1081),
            (0x108E, 0x108E),
        ],
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Control,
    Extend,
    Zwj,
    SpacingMark,
    Prepend,
    Regional,
    HangulL,
    HangulV,
    HangulT,
    HangulLv,
    HangulLvt,
    Other,
    Cr,
    Lf,
}

fn is_control(ch: char) -> bool {
    let cp = ch as u32;
    (cp < 0x20 && cp != 0x0D && cp != 0x0A)
        || (0x7F..=0x9F).contains(&cp)
        || cp == 0x00AD
        || cp == 0x061C
        || cp == 0x180E
        || cp == 0x200B
        || cp == 0x200E
        || cp == 0x200F
        || (0x202A..=0x202E).contains(&cp)
        || (0x2060..=0x2064).contains(&cp)
        || (0x2066..=0x206F).contains(&cp)
        || cp == 0xFEFF
        || cp == 0x2028
        || cp == 0x2029
        || (0xFFF9..=0xFFFB).contains(&cp)
        || (0x13430..=0x1343F).contains(&cp)
        || (0x1BCA0..=0x1BCA3).contains(&cp)
        || (0x1D173..=0x1D17A).contains(&cp)
        || cp == 0xE0001
}

fn class_of(ch: char) -> Class {
    let cp = ch as u32;
    match cp {
        0x0D => return Class::Cr,
        0x0A => return Class::Lf,
        0x200D => return Class::Zwj,
        0x1100..=0x115F | 0xA960..=0xA97C => return Class::HangulL,
        0x1160..=0x11A7 | 0xD7B0..=0xD7C6 => return Class::HangulV,
        0x11A8..=0x11FF | 0xD7CB..=0xD7FB => return Class::HangulT,
        0xAC00..=0xD7A3 => {
            return if (cp - 0xAC00) % 28 == 0 {
                Class::HangulLv
            } else {
                Class::HangulLvt
            };
        }
        0x1F1E6..=0x1F1FF => return Class::Regional,
        _ => {}
    }
    if is_control(ch) {
        Class::Control
    } else if is_extend(ch) {
        Class::Extend
    } else if in_ranges(cp, PREPEND) {
        Class::Prepend
    } else if in_ranges(cp, SPACING_MARK) {
        Class::SpacingMark
    } else {
        Class::Other
    }
}

impl Graphemes<'_> {
    fn note(&mut self, ch: char) {
        if class_of(ch) == Class::Regional {
            self.regional_odd = !self.regional_odd;
        }
        if is_pictographic(ch) {
            self.emoji_zwj = EmojiZwj::Pictograph;
        } else if class_of(ch) == Class::Zwj {
            // GB11 allows exactly one joiner directly before the
            // next pictograph; a second joiner voids the prefix.
            self.emoji_zwj = if self.emoji_zwj == EmojiZwj::Pictograph {
                EmojiZwj::PictographJoiner
            } else {
                EmojiZwj::None
            };
        } else if is_extend(ch) {
            if self.emoji_zwj == EmojiZwj::PictographJoiner {
                self.emoji_zwj = EmojiZwj::None;
            }
        } else {
            self.emoji_zwj = EmojiZwj::None;
        }
        if is_linker(ch) {
            if self.indic == Indic::Consonant {
                self.indic = Indic::ConsonantLinker;
            }
        } else if is_indic_consonant(ch) {
            self.indic = Indic::Consonant;
        } else if ch == '\u{200C}' || (!is_extend(ch) && class_of(ch) != Class::Zwj) {
            // ZWNJ breaks the conjunct even though it is a grapheme
            // Extend, while ZWJ has Indic_Conjunct_Break=Extend and
            // preserves the linker state (GB9c).
            self.indic = Indic::None;
        }
    }

    fn breaks(&self, prev: char, cur: char) -> bool {
        let (p, c) = (class_of(prev), class_of(cur));
        if p == Class::Cr && c == Class::Lf {
            return false;
        }
        if matches!(p, Class::Control | Class::Cr | Class::Lf) {
            return true;
        }
        if matches!(c, Class::Control | Class::Cr | Class::Lf) {
            return true;
        }
        match (p, c) {
            (
                Class::HangulL,
                Class::HangulL | Class::HangulV | Class::HangulLv | Class::HangulLvt,
            ) => return false,
            (Class::HangulLv | Class::HangulV, Class::HangulV | Class::HangulT) => return false,
            (Class::HangulLvt | Class::HangulT, Class::HangulT) => return false,
            _ => {}
        }
        if matches!(c, Class::Extend | Class::Zwj) {
            return false;
        }
        if c == Class::SpacingMark {
            return false;
        }
        if p == Class::Prepend {
            return false;
        }
        if self.indic == Indic::ConsonantLinker && is_indic_consonant(cur) {
            return false;
        }
        if p == Class::Zwj && self.emoji_zwj == EmojiZwj::PictographJoiner && is_pictographic(cur) {
            return false;
        }
        if p == Class::Regional && c == Class::Regional && self.regional_odd {
            return false;
        }
        true
    }
}

impl Iterator for Graphemes<'_> {
    type Item = Range<usize>;

    fn next(&mut self) -> Option<Range<usize>> {
        let (byte, first) = self.indices.next()?;
        self.start = byte;
        self.prev_end = byte + first.len_utf8();
        self.regional_odd = false;
        self.indic = Indic::None;
        self.emoji_zwj = EmojiZwj::None;
        self.note(first);
        let mut prev = first;
        while let Some(&(next_byte, next)) = self.indices.peek() {
            if self.breaks(prev, next) {
                break;
            }
            self.indices.next();
            self.prev_end = next_byte + next.len_utf8();
            self.note(next);
            prev = next;
        }
        let _ = prev;
        Some(self.start..self.prev_end)
    }
}

// ---- Bidirectional resolution (UAX #9 subset) ----

#[cfg(any(feature = "vector-font", test))]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Bidi {
    L,
    R,
    AL,
    EN,
    AN,
    Nonspacing,
    BN,
    ES,
    CS,
    ET,
    ON,
    WS,
}

#[cfg(any(feature = "vector-font", test))]
const EN_RANGES: &[(u32, u32)] = &[
    (0x30, 0x39),
    (0xB2, 0xB3),
    (0xB9, 0xB9),
    (0x6F0, 0x6F9),
    (0x2070, 0x2070),
    (0x2074, 0x2079),
    (0x2080, 0x2089),
    (0x2488, 0x249B),
    (0xFF10, 0xFF19),
    (0x102E1, 0x102FB),
    (0x1CCF0, 0x1CCF9),
    (0x1D7CE, 0x1D7FF),
    (0x1F100, 0x1F10A),
    (0x1FBF0, 0x1FBF9),
];

#[cfg(any(feature = "vector-font", test))]
const AN_RANGES: &[(u32, u32)] = &[
    (0x600, 0x605),
    (0x660, 0x669),
    (0x66B, 0x66C),
    (0x6DD, 0x6DD),
    (0x890, 0x891),
    (0x8E2, 0x8E2),
    (0x10D30, 0x10D39),
    (0x10D40, 0x10D49),
    (0x10E60, 0x10E7E),
];

#[cfg(any(feature = "vector-font", test))]
const ES_RANGES: &[(u32, u32)] = &[
    (0x2B, 0x2B),
    (0x2D, 0x2D),
    (0x207A, 0x207B),
    (0x208A, 0x208B),
    (0x2212, 0x2212),
    (0xFB29, 0xFB29),
    (0xFE62, 0xFE63),
    (0xFF0B, 0xFF0B),
    (0xFF0D, 0xFF0D),
];

#[cfg(any(feature = "vector-font", test))]
const CS_RANGES: &[(u32, u32)] = &[
    (0x2C, 0x2C),
    (0x2E, 0x2F),
    (0x3A, 0x3A),
    (0xA0, 0xA0),
    (0x60C, 0x60C),
    (0x202F, 0x202F),
    (0x2044, 0x2044),
    (0xFE50, 0xFE50),
    (0xFE52, 0xFE52),
    (0xFE55, 0xFE55),
    (0xFF0C, 0xFF0C),
    (0xFF0E, 0xFF0F),
    (0xFF1A, 0xFF1A),
];

#[cfg(any(feature = "vector-font", test))]
const ET_RANGES: &[(u32, u32)] = &[
    (0x23, 0x25),
    (0xA2, 0xA5),
    (0xB0, 0xB1),
    (0x58F, 0x58F),
    (0x609, 0x60A),
    (0x66A, 0x66A),
    (0x9F2, 0x9F3),
    (0x9FB, 0x9FB),
    (0xAF1, 0xAF1),
    (0xBF9, 0xBF9),
    (0xE3F, 0xE3F),
    (0x17DB, 0x17DB),
    (0x2030, 0x2034),
    (0x20A0, 0x20C0),
    (0x212E, 0x212E),
    (0x2213, 0x2213),
    (0xA838, 0xA839),
    (0xFE5F, 0xFE5F),
    (0xFE69, 0xFE6A),
    (0xFF03, 0xFF05),
    (0xFFE0, 0xFFE1),
    (0xFFE5, 0xFFE6),
    (0x11FDD, 0x11FE0),
    (0x1E2FF, 0x1E2FF),
];

#[cfg(any(feature = "vector-font", test))]
const BN_RANGES: &[(u32, u32)] = &[
    (0x0, 0x8),
    (0xE, 0x1B),
    (0x7F, 0x84),
    (0x86, 0x9F),
    (0xAD, 0xAD),
    (0x180E, 0x180E),
    (0x200B, 0x200D),
    (0x2060, 0x2064),
    (0x206A, 0x206F),
    (0xFEFF, 0xFEFF),
    (0x1BCA0, 0x1BCA3),
    (0x1D173, 0x1D17A),
    (0xE0001, 0xE0001),
    (0xE0020, 0xE007F),
];

#[cfg(any(feature = "vector-font", test))]
const R_RANGES: &[(u32, u32)] = &[
    (0x5BE, 0x5BE),
    (0x5C0, 0x5C0),
    (0x5C3, 0x5C3),
    (0x5C6, 0x5C6),
    (0x5D0, 0x5EA),
    (0x5EF, 0x5F4),
    (0x7C0, 0x7EA),
    (0x7F4, 0x7F5),
    (0x7FA, 0x7FA),
    (0x7FE, 0x815),
    (0x81A, 0x81A),
    (0x824, 0x824),
    (0x828, 0x828),
    (0x830, 0x83E),
    (0x840, 0x858),
    (0x85E, 0x85E),
    (0x200F, 0x200F),
    (0xFB1D, 0xFB1D),
    (0xFB1F, 0xFB28),
    (0xFB2A, 0xFB36),
    (0xFB38, 0xFB3C),
    (0xFB3E, 0xFB3E),
    (0xFB40, 0xFB41),
    (0xFB43, 0xFB44),
    (0xFB46, 0xFB4F),
    (0x10800, 0x10805),
    (0x10808, 0x10808),
    (0x1080A, 0x10835),
    (0x10837, 0x10838),
    (0x1083C, 0x1083C),
    (0x1083F, 0x10855),
    (0x10857, 0x1089E),
    (0x108A7, 0x108AF),
    (0x108E0, 0x108F2),
    (0x108F4, 0x108F5),
    (0x108FB, 0x1091B),
    (0x10920, 0x10939),
    (0x1093F, 0x1093F),
    (0x10980, 0x109B7),
    (0x109BC, 0x109CF),
    (0x109D2, 0x10A00),
    (0x10A10, 0x10A13),
    (0x10A15, 0x10A17),
    (0x10A19, 0x10A35),
    (0x10A40, 0x10A48),
    (0x10A50, 0x10A58),
    (0x10A60, 0x10A9F),
    (0x10AC0, 0x10AE4),
    (0x10AEB, 0x10AF6),
    (0x10B00, 0x10B35),
    (0x10B40, 0x10B55),
    (0x10B58, 0x10B72),
    (0x10B78, 0x10B91),
    (0x10B99, 0x10B9C),
    (0x10BA9, 0x10BAF),
    (0x10C00, 0x10C48),
    (0x10C80, 0x10CB2),
    (0x10CC0, 0x10CF2),
    (0x10CFA, 0x10CFF),
    (0x10D4A, 0x10D65),
    (0x10D6F, 0x10D85),
    (0x10D8E, 0x10D8F),
    (0x10E80, 0x10EA9),
    (0x10EAD, 0x10EAD),
    (0x10EB0, 0x10EB1),
    (0x10F00, 0x10F27),
    (0x10F70, 0x10F81),
    (0x10F86, 0x10F89),
    (0x10FB0, 0x10FCB),
    (0x10FE0, 0x10FF6),
    (0x1E800, 0x1E8C4),
    (0x1E8C7, 0x1E8CF),
    (0x1E900, 0x1E943),
    (0x1E94B, 0x1E94B),
    (0x1E950, 0x1E959),
    (0x1E95E, 0x1E95F),
];

#[cfg(any(feature = "vector-font", test))]
const AL_RANGES: &[(u32, u32)] = &[
    (0x608, 0x608),
    (0x60B, 0x60B),
    (0x60D, 0x60D),
    (0x61B, 0x64A),
    (0x66D, 0x66F),
    (0x671, 0x6D5),
    (0x6E5, 0x6E6),
    (0x6EE, 0x6EF),
    (0x6FA, 0x70D),
    (0x70F, 0x710),
    (0x712, 0x72F),
    (0x74D, 0x7A5),
    (0x7B1, 0x7B1),
    (0x860, 0x86A),
    (0x870, 0x88E),
    (0x8A0, 0x8C9),
    (0xFB50, 0xFBC2),
    (0xFBD3, 0xFD3D),
    (0xFD50, 0xFD8F),
    (0xFD92, 0xFDC7),
    (0xFDF0, 0xFDFC),
    (0xFE70, 0xFE74),
    (0xFE76, 0xFEFC),
    (0x10D00, 0x10D23),
    (0x10EC2, 0x10EC4),
    (0x10F30, 0x10F45),
    (0x10F51, 0x10F59),
    (0x1EC71, 0x1ECB4),
    (0x1ED01, 0x1ED3D),
    (0x1EE00, 0x1EE03),
    (0x1EE05, 0x1EE1F),
    (0x1EE21, 0x1EE22),
    (0x1EE24, 0x1EE24),
    (0x1EE27, 0x1EE27),
    (0x1EE29, 0x1EE32),
    (0x1EE34, 0x1EE37),
    (0x1EE39, 0x1EE39),
    (0x1EE3B, 0x1EE3B),
    (0x1EE42, 0x1EE42),
    (0x1EE47, 0x1EE47),
    (0x1EE49, 0x1EE49),
    (0x1EE4B, 0x1EE4B),
    (0x1EE4D, 0x1EE4F),
    (0x1EE51, 0x1EE52),
    (0x1EE54, 0x1EE54),
    (0x1EE57, 0x1EE57),
    (0x1EE59, 0x1EE59),
    (0x1EE5B, 0x1EE5B),
    (0x1EE5D, 0x1EE5D),
    (0x1EE5F, 0x1EE5F),
    (0x1EE61, 0x1EE62),
    (0x1EE64, 0x1EE64),
    (0x1EE67, 0x1EE6A),
    (0x1EE6C, 0x1EE72),
    (0x1EE74, 0x1EE77),
    (0x1EE79, 0x1EE7C),
    (0x1EE7E, 0x1EE7E),
    (0x1EE80, 0x1EE89),
    (0x1EE8B, 0x1EE9B),
    (0x1EEA1, 0x1EEA3),
    (0x1EEA5, 0x1EEA9),
    (0x1EEAB, 0x1EEBB),
];

#[cfg(any(feature = "vector-font", test))]
const NSM_RANGES: &[(u32, u32)] = &[
    (0x300, 0x36F),
    (0x483, 0x489),
    (0x591, 0x5BD),
    (0x5BF, 0x5BF),
    (0x5C1, 0x5C2),
    (0x5C4, 0x5C5),
    (0x5C7, 0x5C7),
    (0x610, 0x61A),
    (0x64B, 0x65F),
    (0x670, 0x670),
    (0x6D6, 0x6DC),
    (0x6DF, 0x6E4),
    (0x6E7, 0x6E8),
    (0x6EA, 0x6ED),
    (0x711, 0x711),
    (0x730, 0x74A),
    (0x7A6, 0x7B0),
    (0x7EB, 0x7F3),
    (0x7FD, 0x7FD),
    (0x816, 0x819),
    (0x81B, 0x823),
    (0x825, 0x827),
    (0x829, 0x82D),
    (0x859, 0x85B),
    (0x897, 0x89F),
    (0x8CA, 0x8E1),
    (0x8E3, 0x902),
    (0x93A, 0x93A),
    (0x93C, 0x93C),
    (0x941, 0x948),
    (0x94D, 0x94D),
    (0x951, 0x957),
    (0x962, 0x963),
    (0x981, 0x981),
    (0x9BC, 0x9BC),
    (0x9C1, 0x9C4),
    (0x9CD, 0x9CD),
    (0x9E2, 0x9E3),
    (0x9FE, 0x9FE),
    (0xA01, 0xA02),
    (0xA3C, 0xA3C),
    (0xA41, 0xA42),
    (0xA47, 0xA48),
    (0xA4B, 0xA4D),
    (0xA51, 0xA51),
    (0xA70, 0xA71),
    (0xA75, 0xA75),
    (0xA81, 0xA82),
    (0xABC, 0xABC),
    (0xAC1, 0xAC5),
    (0xAC7, 0xAC8),
    (0xACD, 0xACD),
    (0xAE2, 0xAE3),
    (0xAFA, 0xAFF),
    (0xB01, 0xB01),
    (0xB3C, 0xB3C),
    (0xB3F, 0xB3F),
    (0xB41, 0xB44),
    (0xB4D, 0xB4D),
    (0xB55, 0xB56),
    (0xB62, 0xB63),
    (0xB82, 0xB82),
    (0xBC0, 0xBC0),
    (0xBCD, 0xBCD),
    (0xC00, 0xC00),
    (0xC04, 0xC04),
    (0xC3C, 0xC3C),
    (0xC3E, 0xC40),
    (0xC46, 0xC48),
    (0xC4A, 0xC4D),
    (0xC55, 0xC56),
    (0xC62, 0xC63),
    (0xC81, 0xC81),
    (0xCBC, 0xCBC),
    (0xCCC, 0xCCD),
    (0xCE2, 0xCE3),
    (0xD00, 0xD01),
    (0xD3B, 0xD3C),
    (0xD41, 0xD44),
    (0xD4D, 0xD4D),
    (0xD62, 0xD63),
    (0xD81, 0xD81),
    (0xDCA, 0xDCA),
    (0xDD2, 0xDD4),
    (0xDD6, 0xDD6),
    (0xE31, 0xE31),
    (0xE34, 0xE3A),
    (0xE47, 0xE4E),
    (0xEB1, 0xEB1),
    (0xEB4, 0xEBC),
    (0xEC8, 0xECE),
    (0xF18, 0xF19),
    (0xF35, 0xF35),
    (0xF37, 0xF37),
    (0xF39, 0xF39),
    (0xF71, 0xF7E),
    (0xF80, 0xF84),
    (0xF86, 0xF87),
    (0xF8D, 0xF97),
    (0xF99, 0xFBC),
    (0xFC6, 0xFC6),
    (0x102D, 0x1030),
    (0x1032, 0x1037),
    (0x1039, 0x103A),
    (0x103D, 0x103E),
    (0x1058, 0x1059),
    (0x105E, 0x1060),
    (0x1071, 0x1074),
    (0x1082, 0x1082),
    (0x1085, 0x1086),
    (0x108D, 0x108D),
    (0x109D, 0x109D),
    (0x135D, 0x135F),
    (0x1712, 0x1714),
    (0x1732, 0x1733),
    (0x1752, 0x1753),
    (0x1772, 0x1773),
    (0x17B4, 0x17B5),
    (0x17B7, 0x17BD),
    (0x17C6, 0x17C6),
    (0x17C9, 0x17D3),
    (0x17DD, 0x17DD),
    (0x180B, 0x180D),
    (0x180F, 0x180F),
    (0x1885, 0x1886),
    (0x18A9, 0x18A9),
    (0x1920, 0x1922),
    (0x1927, 0x1928),
    (0x1932, 0x1932),
    (0x1939, 0x193B),
    (0x1A17, 0x1A18),
    (0x1A1B, 0x1A1B),
    (0x1A56, 0x1A56),
    (0x1A58, 0x1A5E),
    (0x1A60, 0x1A60),
    (0x1A62, 0x1A62),
    (0x1A65, 0x1A6C),
    (0x1A73, 0x1A7C),
    (0x1A7F, 0x1A7F),
    (0x1AB0, 0x1ACE),
    (0x1B00, 0x1B03),
    (0x1B34, 0x1B34),
    (0x1B36, 0x1B3A),
    (0x1B3C, 0x1B3C),
    (0x1B42, 0x1B42),
    (0x1B6B, 0x1B73),
    (0x1B80, 0x1B81),
    (0x1BA2, 0x1BA5),
    (0x1BA8, 0x1BA9),
    (0x1BAB, 0x1BAD),
    (0x1BE6, 0x1BE6),
    (0x1BE8, 0x1BE9),
    (0x1BED, 0x1BED),
    (0x1BEF, 0x1BF1),
    (0x1C2C, 0x1C33),
    (0x1C36, 0x1C37),
    (0x1CD0, 0x1CD2),
    (0x1CD4, 0x1CE0),
    (0x1CE2, 0x1CE8),
    (0x1CED, 0x1CED),
    (0x1CF4, 0x1CF4),
    (0x1CF8, 0x1CF9),
    (0x1DC0, 0x1DFF),
    (0x20D0, 0x20F0),
    (0x2CEF, 0x2CF1),
    (0x2D7F, 0x2D7F),
    (0x2DE0, 0x2DFF),
    (0x302A, 0x302D),
    (0x3099, 0x309A),
    (0xA66F, 0xA672),
    (0xA674, 0xA67D),
    (0xA69E, 0xA69F),
    (0xA6F0, 0xA6F1),
    (0xA802, 0xA802),
    (0xA806, 0xA806),
    (0xA80B, 0xA80B),
    (0xA825, 0xA826),
    (0xA82C, 0xA82C),
    (0xA8C4, 0xA8C5),
    (0xA8E0, 0xA8F1),
    (0xA8FF, 0xA8FF),
    (0xA926, 0xA92D),
    (0xA947, 0xA951),
    (0xA980, 0xA982),
    (0xA9B3, 0xA9B3),
    (0xA9B6, 0xA9B9),
    (0xA9BC, 0xA9BD),
    (0xA9E5, 0xA9E5),
    (0xAA29, 0xAA2E),
    (0xAA31, 0xAA32),
    (0xAA35, 0xAA36),
    (0xAA43, 0xAA43),
    (0xAA4C, 0xAA4C),
    (0xAA7C, 0xAA7C),
    (0xAAB0, 0xAAB0),
    (0xAAB2, 0xAAB4),
    (0xAAB7, 0xAAB8),
    (0xAABE, 0xAABF),
    (0xAAC1, 0xAAC1),
    (0xAAEC, 0xAAED),
    (0xAAF6, 0xAAF6),
    (0xABE5, 0xABE5),
    (0xABE8, 0xABE8),
    (0xABED, 0xABED),
    (0xFB1E, 0xFB1E),
    (0xFE00, 0xFE0F),
    (0xFE20, 0xFE2F),
    (0x101FD, 0x101FD),
    (0x102E0, 0x102E0),
    (0x10376, 0x1037A),
    (0x10A01, 0x10A03),
    (0x10A05, 0x10A06),
    (0x10A0C, 0x10A0F),
    (0x10A38, 0x10A3A),
    (0x10A3F, 0x10A3F),
    (0x10AE5, 0x10AE6),
    (0x10D24, 0x10D27),
    (0x10D69, 0x10D6D),
    (0x10EAB, 0x10EAC),
    (0x10EFC, 0x10EFF),
    (0x10F46, 0x10F50),
    (0x10F82, 0x10F85),
    (0x11001, 0x11001),
    (0x11038, 0x11046),
    (0x11070, 0x11070),
    (0x11073, 0x11074),
    (0x1107F, 0x11081),
    (0x110B3, 0x110B6),
    (0x110B9, 0x110BA),
    (0x110C2, 0x110C2),
    (0x11100, 0x11102),
    (0x11127, 0x1112B),
    (0x1112D, 0x11134),
    (0x11173, 0x11173),
    (0x11180, 0x11181),
    (0x111B6, 0x111BE),
    (0x111C9, 0x111CC),
    (0x111CF, 0x111CF),
    (0x1122F, 0x11231),
    (0x11234, 0x11234),
    (0x11236, 0x11237),
    (0x1123E, 0x1123E),
    (0x11241, 0x11241),
    (0x112DF, 0x112DF),
    (0x112E3, 0x112EA),
    (0x11300, 0x11301),
    (0x1133B, 0x1133C),
    (0x11340, 0x11340),
    (0x11366, 0x1136C),
    (0x11370, 0x11374),
    (0x113BB, 0x113C0),
    (0x113CE, 0x113CE),
    (0x113D0, 0x113D0),
    (0x113D2, 0x113D2),
    (0x113E1, 0x113E2),
    (0x11438, 0x1143F),
    (0x11442, 0x11444),
    (0x11446, 0x11446),
    (0x1145E, 0x1145E),
    (0x114B3, 0x114B8),
    (0x114BA, 0x114BA),
    (0x114BF, 0x114C0),
    (0x114C2, 0x114C3),
    (0x115B2, 0x115B5),
    (0x115BC, 0x115BD),
    (0x115BF, 0x115C0),
    (0x115DC, 0x115DD),
    (0x11633, 0x1163A),
    (0x1163D, 0x1163D),
    (0x1163F, 0x11640),
    (0x116AB, 0x116AB),
    (0x116AD, 0x116AD),
    (0x116B0, 0x116B5),
    (0x116B7, 0x116B7),
    (0x1171D, 0x1171D),
    (0x1171F, 0x1171F),
    (0x11722, 0x11725),
    (0x11727, 0x1172B),
    (0x1182F, 0x11837),
    (0x11839, 0x1183A),
    (0x1193B, 0x1193C),
    (0x1193E, 0x1193E),
    (0x11943, 0x11943),
    (0x119D4, 0x119D7),
    (0x119DA, 0x119DB),
    (0x119E0, 0x119E0),
    (0x11A01, 0x11A06),
    (0x11A09, 0x11A0A),
    (0x11A33, 0x11A38),
    (0x11A3B, 0x11A3E),
    (0x11A47, 0x11A47),
    (0x11A51, 0x11A56),
    (0x11A59, 0x11A5B),
    (0x11A8A, 0x11A96),
    (0x11A98, 0x11A99),
    (0x11C30, 0x11C36),
    (0x11C38, 0x11C3D),
    (0x11C92, 0x11CA7),
    (0x11CAA, 0x11CB0),
    (0x11CB2, 0x11CB3),
    (0x11CB5, 0x11CB6),
    (0x11D31, 0x11D36),
    (0x11D3A, 0x11D3A),
    (0x11D3C, 0x11D3D),
    (0x11D3F, 0x11D45),
    (0x11D47, 0x11D47),
    (0x11D90, 0x11D91),
    (0x11D95, 0x11D95),
    (0x11D97, 0x11D97),
    (0x11EF3, 0x11EF4),
    (0x11F00, 0x11F01),
    (0x11F36, 0x11F3A),
    (0x11F40, 0x11F40),
    (0x11F42, 0x11F42),
    (0x11F5A, 0x11F5A),
    (0x13440, 0x13440),
    (0x13447, 0x13455),
    (0x1611E, 0x16129),
    (0x1612D, 0x1612F),
    (0x16AF0, 0x16AF4),
    (0x16B30, 0x16B36),
    (0x16F4F, 0x16F4F),
    (0x16F8F, 0x16F92),
    (0x16FE4, 0x16FE4),
    (0x1BC9D, 0x1BC9E),
    (0x1CF00, 0x1CF2D),
    (0x1CF30, 0x1CF46),
    (0x1D167, 0x1D169),
    (0x1D17B, 0x1D182),
    (0x1D185, 0x1D18B),
    (0x1D1AA, 0x1D1AD),
    (0x1D242, 0x1D244),
    (0x1DA00, 0x1DA36),
    (0x1DA3B, 0x1DA6C),
    (0x1DA75, 0x1DA75),
    (0x1DA84, 0x1DA84),
    (0x1DA9B, 0x1DA9F),
    (0x1DAA1, 0x1DAAF),
    (0x1E000, 0x1E006),
    (0x1E008, 0x1E018),
    (0x1E01B, 0x1E021),
    (0x1E023, 0x1E024),
    (0x1E026, 0x1E02A),
    (0x1E08F, 0x1E08F),
    (0x1E130, 0x1E136),
    (0x1E2AE, 0x1E2AE),
    (0x1E2EC, 0x1E2EF),
    (0x1E4EC, 0x1E4EF),
    (0x1E5EE, 0x1E5EF),
    (0x1E8D0, 0x1E8D6),
    (0x1E944, 0x1E94A),
    (0xE0100, 0xE01EF),
];

#[cfg(any(feature = "vector-font", test))]
/// Strong-L codepoints that are not letters: symbols, digits and
/// punctuation whose Unicode bidi class is L but which the
/// alphabetic fallthrough in bidi_class cannot see (Braille
/// patterns are the familiar case). Generated from UnicodeData.
const L_STRONG_RANGES: &[(u32, u32)] = &[
    (0x482, 0x482),
    (0x55A, 0x55F),
    (0x589, 0x589),
    (0x964, 0x970),
    (0x9E6, 0x9EF),
    (0x9F4, 0x9FA),
    (0x9FD, 0x9FD),
    (0xA66, 0xA6F),
    (0xA76, 0xA76),
    (0xAE6, 0xAF0),
    (0xB66, 0xB70),
    (0xB72, 0xB77),
    (0xBE6, 0xBF2),
    (0xC66, 0xC6F),
    (0xC77, 0xC77),
    (0xC7F, 0xC7F),
    (0xC84, 0xC84),
    (0xCE6, 0xCEF),
    (0xD4F, 0xD4F),
    (0xD58, 0xD5E),
    (0xD66, 0xD79),
    (0xDE6, 0xDEF),
    (0xDF4, 0xDF4),
    (0xE4F, 0xE5B),
    (0xED0, 0xED9),
    (0xF01, 0xF17),
    (0xF1A, 0xF34),
    (0xF36, 0xF36),
    (0xF38, 0xF38),
    (0xF85, 0xF85),
    (0xFBE, 0xFC5),
    (0xFC7, 0xFCC),
    (0xFCE, 0xFDA),
    (0x1040, 0x104F),
    (0x1090, 0x1099),
    (0x109E, 0x109F),
    (0x10FB, 0x10FB),
    (0x1360, 0x137C),
    (0x166D, 0x166E),
    (0x16EB, 0x16F0),
    (0x1735, 0x1736),
    (0x17D4, 0x17D6),
    (0x17D8, 0x17DA),
    (0x17E0, 0x17E9),
    (0x1810, 0x1819),
    (0x1946, 0x194F),
    (0x19D0, 0x19DA),
    (0x1A1E, 0x1A1F),
    (0x1A80, 0x1A89),
    (0x1A90, 0x1A99),
    (0x1AA0, 0x1AA6),
    (0x1AA8, 0x1AAD),
    (0x1B4E, 0x1B6A),
    (0x1B74, 0x1B7F),
    (0x1BB0, 0x1BB9),
    (0x1BFC, 0x1BFF),
    (0x1C3B, 0x1C49),
    (0x1C50, 0x1C59),
    (0x1C7E, 0x1C7F),
    (0x1CC0, 0x1CC7),
    (0x1CD3, 0x1CD3),
    (0x214F, 0x214F),
    (0x2160, 0x2182),
    (0x2185, 0x2188),
    (0x2336, 0x237A),
    (0x2395, 0x2395),
    (0x249C, 0x24E9),
    (0x26AC, 0x26AC),
    (0x2800, 0x28FF),
    (0x2D70, 0x2D70),
    (0x3007, 0x3007),
    (0x3021, 0x3029),
    (0x3038, 0x303A),
    (0x3190, 0x319F),
    (0x3200, 0x321C),
    (0x3220, 0x324F),
    (0x3260, 0x327B),
    (0x327F, 0x32B0),
    (0x32C0, 0x32CB),
    (0x32D0, 0x3376),
    (0x337B, 0x33DD),
    (0x33E0, 0x33FE),
    (0xA4FE, 0xA4FF),
    (0xA620, 0xA629),
    (0xA6E6, 0xA6EF),
    (0xA6F2, 0xA6F7),
    (0xA789, 0xA78A),
    (0xA830, 0xA837),
    (0xA8CE, 0xA8D9),
    (0xA8F8, 0xA8FA),
    (0xA8FC, 0xA8FC),
    (0xA900, 0xA909),
    (0xA92E, 0xA92F),
    (0xA95F, 0xA95F),
    (0xA9C1, 0xA9CD),
    (0xA9D0, 0xA9D9),
    (0xA9DE, 0xA9DF),
    (0xA9F0, 0xA9F9),
    (0xAA50, 0xAA59),
    (0xAA5C, 0xAA5F),
    (0xAA77, 0xAA79),
    (0xAADE, 0xAADF),
    (0xAAF0, 0xAAF1),
    (0xAB5B, 0xAB5B),
    (0xABEB, 0xABEB),
    (0xABF0, 0xABF9),
    (0x10100, 0x10100),
    (0x10102, 0x10102),
    (0x10107, 0x10133),
    (0x10137, 0x1013F),
    (0x1018D, 0x1018E),
    (0x101D0, 0x101FC),
    (0x10320, 0x10323),
    (0x10341, 0x10341),
    (0x1034A, 0x1034A),
    (0x1039F, 0x1039F),
    (0x103D0, 0x103D5),
    (0x104A0, 0x104A9),
    (0x1056F, 0x1056F),
    (0x11047, 0x1104D),
    (0x11066, 0x1106F),
    (0x110BB, 0x110BC),
    (0x110BE, 0x110C1),
    (0x110F0, 0x110F9),
    (0x11136, 0x11143),
    (0x11174, 0x11175),
    (0x111C5, 0x111C8),
    (0x111CD, 0x111CD),
    (0x111D0, 0x111D9),
    (0x111DB, 0x111DB),
    (0x111DD, 0x111DF),
    (0x111E1, 0x111F4),
    (0x11238, 0x1123D),
    (0x112A9, 0x112A9),
    (0x112F0, 0x112F9),
    (0x113D4, 0x113D5),
    (0x113D7, 0x113D8),
    (0x1144B, 0x1145B),
    (0x1145D, 0x1145D),
    (0x114C6, 0x114C6),
    (0x114D0, 0x114D9),
    (0x115C1, 0x115D7),
    (0x11641, 0x11643),
    (0x11650, 0x11659),
    (0x116B9, 0x116B9),
    (0x116C0, 0x116C9),
    (0x116D0, 0x116E3),
    (0x11730, 0x1173F),
    (0x1183B, 0x1183B),
    (0x118E0, 0x118F2),
    (0x11944, 0x11946),
    (0x11950, 0x11959),
    (0x119E2, 0x119E2),
    (0x11A3F, 0x11A46),
    (0x11A9A, 0x11A9C),
    (0x11A9E, 0x11AA2),
    (0x11B00, 0x11B09),
    (0x11BE1, 0x11BE1),
    (0x11BF0, 0x11BF9),
    (0x11C41, 0x11C45),
    (0x11C50, 0x11C6C),
    (0x11C70, 0x11C71),
    (0x11D50, 0x11D59),
    (0x11DA0, 0x11DA9),
    (0x11EF7, 0x11EF8),
    (0x11F43, 0x11F59),
    (0x11FC0, 0x11FD4),
    (0x11FFF, 0x11FFF),
    (0x12400, 0x1246E),
    (0x12470, 0x12474),
    (0x12FF1, 0x12FF2),
    (0x16130, 0x16139),
    (0x16A60, 0x16A69),
    (0x16A6E, 0x16A6F),
    (0x16AC0, 0x16AC9),
    (0x16AF5, 0x16AF5),
    (0x16B37, 0x16B3F),
    (0x16B44, 0x16B45),
    (0x16B50, 0x16B59),
    (0x16B5B, 0x16B61),
    (0x16D6D, 0x16D79),
    (0x16E80, 0x16E9A),
    (0x1BC9C, 0x1BC9C),
    (0x1BC9F, 0x1BC9F),
    (0x1CCD6, 0x1CCEF),
    (0x1CF50, 0x1CFC3),
    (0x1D000, 0x1D0F5),
    (0x1D100, 0x1D126),
    (0x1D129, 0x1D164),
    (0x1D16A, 0x1D16C),
    (0x1D183, 0x1D184),
    (0x1D18C, 0x1D1A9),
    (0x1D1AE, 0x1D1E8),
    (0x1D2C0, 0x1D2D3),
    (0x1D2E0, 0x1D2F3),
    (0x1D360, 0x1D378),
    (0x1D800, 0x1D9FF),
    (0x1DA37, 0x1DA3A),
    (0x1DA6D, 0x1DA74),
    (0x1DA76, 0x1DA83),
    (0x1DA85, 0x1DA8B),
    (0x1E140, 0x1E149),
    (0x1E14F, 0x1E14F),
    (0x1E2F0, 0x1E2F9),
    (0x1E4F0, 0x1E4F9),
    (0x1E5F1, 0x1E5FA),
    (0x1E5FF, 0x1E5FF),
    (0x1F110, 0x1F12E),
    (0x1F130, 0x1F169),
    (0x1F170, 0x1F1AC),
    (0x1F1E6, 0x1F202),
    (0x1F210, 0x1F23B),
    (0x1F240, 0x1F248),
    (0x1F250, 0x1F251),
];

#[cfg(any(feature = "vector-font", test))]
fn bidi_class(ch: char) -> Bidi {
    let cp = ch as u32;
    // Directional marks are strong characters, not neutrals: they
    // set the preceding-strong context for W2/W7 and take implicit
    // levels like any other strong character, even though shaping
    // draws nothing for them.
    if cp == 0x200E {
        return Bidi::L;
    }
    if cp == 0x200F {
        return Bidi::R;
    }
    if cp == 0x061C {
        return Bidi::AL;
    }
    // Paragraph and segment separators never reach the resolver
    // inside a line (lines split first); treat them as BN here so
    // a stray separator cannot join a neutral run.
    if matches!(
        cp,
        0x000A | 0x000B | 0x000D | 0x001C..=0x001F | 0x0085 | 0x2029
    ) {
        return Bidi::BN;
    }
    // Explicit embedding and isolate controls keep BN treatment
    // in this subset (their Unicode classes are LRE/RLE/PDF/LRO/
    // RLO/LRI/RLI/FSI/PDI, none of which the resolver honors).
    if matches!(cp, 0x202A..=0x202E | 0x2066..=0x2069) {
        return Bidi::BN;
    }
    // The weak and strong tables are the UnicodeData bidi classes
    // as contiguous runs (Unicode 16), generated offline. Explicit
    // embedding and isolate controls sit in BN_RANGES: this subset
    // treats them as zero-width format characters (see the module
    // notes), so they never reach glyph resolution either.
    if in_ranges(cp, BN_RANGES) {
        return Bidi::BN;
    }
    if in_ranges(cp, EN_RANGES) {
        return Bidi::EN;
    }
    if in_ranges(cp, AN_RANGES) {
        return Bidi::AN;
    }
    if in_ranges(cp, ES_RANGES) {
        return Bidi::ES;
    }
    if in_ranges(cp, CS_RANGES) {
        return Bidi::CS;
    }
    if in_ranges(cp, ET_RANGES) {
        return Bidi::ET;
    }
    if in_ranges(cp, NSM_RANGES) {
        return Bidi::Nonspacing;
    }
    if in_ranges(cp, R_RANGES) {
        return Bidi::R;
    }
    if in_ranges(cp, AL_RANGES) {
        return Bidi::AL;
    }
    if matches!(
        cp,
        0x0009 | 0x000C | 0x0020 | 0x1680 | 0x2028 | 0x205F | 0x3000
    ) || (0x2000..=0x200A).contains(&cp)
    {
        return Bidi::WS;
    }
    if in_ranges(cp, L_STRONG_RANGES) {
        return Bidi::L;
    }
    if ch.is_alphabetic() {
        Bidi::L
    } else {
        Bidi::ON
    }
}

/// Resolve one paragraph (no line breaks inside) to embedding levels
/// and a visual order: `visual[k]` is the logical index drawn at
/// visual position `k`. The paragraph direction is the first strong
/// character, left to right when there is none.
#[cfg(test)]
pub(crate) fn bidi_visual(chars: &[char]) -> (alloc::vec::Vec<u8>, alloc::vec::Vec<usize>) {
    let mut levels = alloc::vec::Vec::new();
    let mut visual = alloc::vec::Vec::new();
    let mut class = alloc::vec::Vec::new();
    bidi_visual_into(chars, &mut levels, &mut visual, &mut class);
    (levels, visual)
}

/// Buffer-reusing form of the paragraph resolver. All three buffers
/// are replaced in place, keeping their capacity for the next line,
/// so shaping steady text allocates nothing. Gated to the dynamic
/// font build and tests because the standalone `text-layout`
/// feature exposes only grapheme segmentation.
/// Bidi mirroring pairs (Rule L4) from BidiMirroring.txt via
/// FriBidi: at odd embedding levels the pair glyph replaces the
/// source glyph, while the source character stays in clusters.
#[cfg(feature = "vector-font")]
const MIRRORED_PAIRS: &[(char, char)] = &[
    ('\u{28}', '\u{29}'),
    ('\u{29}', '\u{28}'),
    ('\u{3c}', '\u{3e}'),
    ('\u{3e}', '\u{3c}'),
    ('\u{5b}', '\u{5d}'),
    ('\u{5d}', '\u{5b}'),
    ('\u{7b}', '\u{7d}'),
    ('\u{7d}', '\u{7b}'),
    ('\u{ab}', '\u{bb}'),
    ('\u{bb}', '\u{ab}'),
    ('\u{f3a}', '\u{f3b}'),
    ('\u{f3b}', '\u{f3a}'),
    ('\u{f3c}', '\u{f3d}'),
    ('\u{f3d}', '\u{f3c}'),
    ('\u{169b}', '\u{169c}'),
    ('\u{169c}', '\u{169b}'),
    ('\u{2039}', '\u{203a}'),
    ('\u{203a}', '\u{2039}'),
    ('\u{2045}', '\u{2046}'),
    ('\u{2046}', '\u{2045}'),
    ('\u{207d}', '\u{207e}'),
    ('\u{207e}', '\u{207d}'),
    ('\u{208d}', '\u{208e}'),
    ('\u{208e}', '\u{208d}'),
    ('\u{2208}', '\u{220b}'),
    ('\u{2209}', '\u{220c}'),
    ('\u{220a}', '\u{220d}'),
    ('\u{220b}', '\u{2208}'),
    ('\u{220c}', '\u{2209}'),
    ('\u{220d}', '\u{220a}'),
    ('\u{2215}', '\u{29f5}'),
    ('\u{221d}', '\u{1db10}'),
    ('\u{221f}', '\u{2bfe}'),
    ('\u{2220}', '\u{29a3}'),
    ('\u{2221}', '\u{299b}'),
    ('\u{2222}', '\u{29a0}'),
    ('\u{2224}', '\u{2aee}'),
    ('\u{223c}', '\u{223d}'),
    ('\u{223d}', '\u{223c}'),
    ('\u{2243}', '\u{22cd}'),
    ('\u{2245}', '\u{224c}'),
    ('\u{224c}', '\u{2245}'),
    ('\u{2252}', '\u{2253}'),
    ('\u{2253}', '\u{2252}'),
    ('\u{2254}', '\u{2255}'),
    ('\u{2255}', '\u{2254}'),
    ('\u{2264}', '\u{2265}'),
    ('\u{2265}', '\u{2264}'),
    ('\u{2266}', '\u{2267}'),
    ('\u{2267}', '\u{2266}'),
    ('\u{2268}', '\u{2269}'),
    ('\u{2269}', '\u{2268}'),
    ('\u{226a}', '\u{226b}'),
    ('\u{226b}', '\u{226a}'),
    ('\u{226e}', '\u{226f}'),
    ('\u{226f}', '\u{226e}'),
    ('\u{2270}', '\u{2271}'),
    ('\u{2271}', '\u{2270}'),
    ('\u{2272}', '\u{2273}'),
    ('\u{2273}', '\u{2272}'),
    ('\u{2274}', '\u{2275}'),
    ('\u{2275}', '\u{2274}'),
    ('\u{2276}', '\u{2277}'),
    ('\u{2277}', '\u{2276}'),
    ('\u{2278}', '\u{2279}'),
    ('\u{2279}', '\u{2278}'),
    ('\u{227a}', '\u{227b}'),
    ('\u{227b}', '\u{227a}'),
    ('\u{227c}', '\u{227d}'),
    ('\u{227d}', '\u{227c}'),
    ('\u{227e}', '\u{227f}'),
    ('\u{227f}', '\u{227e}'),
    ('\u{2280}', '\u{2281}'),
    ('\u{2281}', '\u{2280}'),
    ('\u{2282}', '\u{2283}'),
    ('\u{2283}', '\u{2282}'),
    ('\u{2284}', '\u{2285}'),
    ('\u{2285}', '\u{2284}'),
    ('\u{2286}', '\u{2287}'),
    ('\u{2287}', '\u{2286}'),
    ('\u{2288}', '\u{2289}'),
    ('\u{2289}', '\u{2288}'),
    ('\u{228a}', '\u{228b}'),
    ('\u{228b}', '\u{228a}'),
    ('\u{228f}', '\u{2290}'),
    ('\u{2290}', '\u{228f}'),
    ('\u{2291}', '\u{2292}'),
    ('\u{2292}', '\u{2291}'),
    ('\u{2298}', '\u{29b8}'),
    ('\u{22a2}', '\u{22a3}'),
    ('\u{22a3}', '\u{22a2}'),
    ('\u{22a6}', '\u{2ade}'),
    ('\u{22a8}', '\u{2ae4}'),
    ('\u{22a9}', '\u{2ae3}'),
    ('\u{22ab}', '\u{2ae5}'),
    ('\u{22b0}', '\u{22b1}'),
    ('\u{22b1}', '\u{22b0}'),
    ('\u{22b2}', '\u{22b3}'),
    ('\u{22b3}', '\u{22b2}'),
    ('\u{22b4}', '\u{22b5}'),
    ('\u{22b5}', '\u{22b4}'),
    ('\u{22b6}', '\u{22b7}'),
    ('\u{22b7}', '\u{22b6}'),
    ('\u{22b8}', '\u{27dc}'),
    ('\u{22c9}', '\u{22ca}'),
    ('\u{22ca}', '\u{22c9}'),
    ('\u{22cb}', '\u{22cc}'),
    ('\u{22cc}', '\u{22cb}'),
    ('\u{22cd}', '\u{2243}'),
    ('\u{22d0}', '\u{22d1}'),
    ('\u{22d1}', '\u{22d0}'),
    ('\u{22d6}', '\u{22d7}'),
    ('\u{22d7}', '\u{22d6}'),
    ('\u{22d8}', '\u{22d9}'),
    ('\u{22d9}', '\u{22d8}'),
    ('\u{22da}', '\u{22db}'),
    ('\u{22db}', '\u{22da}'),
    ('\u{22dc}', '\u{22dd}'),
    ('\u{22dd}', '\u{22dc}'),
    ('\u{22de}', '\u{22df}'),
    ('\u{22df}', '\u{22de}'),
    ('\u{22e0}', '\u{22e1}'),
    ('\u{22e1}', '\u{22e0}'),
    ('\u{22e2}', '\u{22e3}'),
    ('\u{22e3}', '\u{22e2}'),
    ('\u{22e4}', '\u{22e5}'),
    ('\u{22e5}', '\u{22e4}'),
    ('\u{22e6}', '\u{22e7}'),
    ('\u{22e7}', '\u{22e6}'),
    ('\u{22e8}', '\u{22e9}'),
    ('\u{22e9}', '\u{22e8}'),
    ('\u{22ea}', '\u{22eb}'),
    ('\u{22eb}', '\u{22ea}'),
    ('\u{22ec}', '\u{22ed}'),
    ('\u{22ed}', '\u{22ec}'),
    ('\u{22f0}', '\u{22f1}'),
    ('\u{22f1}', '\u{22f0}'),
    ('\u{22f2}', '\u{22fa}'),
    ('\u{22f3}', '\u{22fb}'),
    ('\u{22f4}', '\u{22fc}'),
    ('\u{22f6}', '\u{22fd}'),
    ('\u{22f7}', '\u{22fe}'),
    ('\u{22fa}', '\u{22f2}'),
    ('\u{22fb}', '\u{22f3}'),
    ('\u{22fc}', '\u{22f4}'),
    ('\u{22fd}', '\u{22f6}'),
    ('\u{22fe}', '\u{22f7}'),
    ('\u{2308}', '\u{2309}'),
    ('\u{2309}', '\u{2308}'),
    ('\u{230a}', '\u{230b}'),
    ('\u{230b}', '\u{230a}'),
    ('\u{2329}', '\u{232a}'),
    ('\u{232a}', '\u{2329}'),
    ('\u{2768}', '\u{2769}'),
    ('\u{2769}', '\u{2768}'),
    ('\u{276a}', '\u{276b}'),
    ('\u{276b}', '\u{276a}'),
    ('\u{276c}', '\u{276d}'),
    ('\u{276d}', '\u{276c}'),
    ('\u{276e}', '\u{276f}'),
    ('\u{276f}', '\u{276e}'),
    ('\u{2770}', '\u{2771}'),
    ('\u{2771}', '\u{2770}'),
    ('\u{2772}', '\u{2773}'),
    ('\u{2773}', '\u{2772}'),
    ('\u{2774}', '\u{2775}'),
    ('\u{2775}', '\u{2774}'),
    ('\u{27c3}', '\u{27c4}'),
    ('\u{27c4}', '\u{27c3}'),
    ('\u{27c5}', '\u{27c6}'),
    ('\u{27c6}', '\u{27c5}'),
    ('\u{27c8}', '\u{27c9}'),
    ('\u{27c9}', '\u{27c8}'),
    ('\u{27cb}', '\u{27cd}'),
    ('\u{27cd}', '\u{27cb}'),
    ('\u{27d5}', '\u{27d6}'),
    ('\u{27d6}', '\u{27d5}'),
    ('\u{27dc}', '\u{22b8}'),
    ('\u{27dd}', '\u{27de}'),
    ('\u{27de}', '\u{27dd}'),
    ('\u{27e2}', '\u{27e3}'),
    ('\u{27e3}', '\u{27e2}'),
    ('\u{27e4}', '\u{27e5}'),
    ('\u{27e5}', '\u{27e4}'),
    ('\u{27e6}', '\u{27e7}'),
    ('\u{27e7}', '\u{27e6}'),
    ('\u{27e8}', '\u{27e9}'),
    ('\u{27e9}', '\u{27e8}'),
    ('\u{27ea}', '\u{27eb}'),
    ('\u{27eb}', '\u{27ea}'),
    ('\u{27ec}', '\u{27ed}'),
    ('\u{27ed}', '\u{27ec}'),
    ('\u{27ee}', '\u{27ef}'),
    ('\u{27ef}', '\u{27ee}'),
    ('\u{2983}', '\u{2984}'),
    ('\u{2984}', '\u{2983}'),
    ('\u{2985}', '\u{2986}'),
    ('\u{2986}', '\u{2985}'),
    ('\u{2987}', '\u{2988}'),
    ('\u{2988}', '\u{2987}'),
    ('\u{2989}', '\u{298a}'),
    ('\u{298a}', '\u{2989}'),
    ('\u{298b}', '\u{298c}'),
    ('\u{298c}', '\u{298b}'),
    ('\u{298d}', '\u{2990}'),
    ('\u{298e}', '\u{298f}'),
    ('\u{298f}', '\u{298e}'),
    ('\u{2990}', '\u{298d}'),
    ('\u{2991}', '\u{2992}'),
    ('\u{2992}', '\u{2991}'),
    ('\u{2993}', '\u{2994}'),
    ('\u{2994}', '\u{2993}'),
    ('\u{2995}', '\u{2996}'),
    ('\u{2996}', '\u{2995}'),
    ('\u{2997}', '\u{2998}'),
    ('\u{2998}', '\u{2997}'),
    ('\u{299b}', '\u{2221}'),
    ('\u{29a0}', '\u{2222}'),
    ('\u{29a3}', '\u{2220}'),
    ('\u{29a4}', '\u{29a5}'),
    ('\u{29a5}', '\u{29a4}'),
    ('\u{29a8}', '\u{29a9}'),
    ('\u{29a9}', '\u{29a8}'),
    ('\u{29aa}', '\u{29ab}'),
    ('\u{29ab}', '\u{29aa}'),
    ('\u{29ac}', '\u{29ad}'),
    ('\u{29ad}', '\u{29ac}'),
    ('\u{29ae}', '\u{29af}'),
    ('\u{29af}', '\u{29ae}'),
    ('\u{29b8}', '\u{2298}'),
    ('\u{29c0}', '\u{29c1}'),
    ('\u{29c1}', '\u{29c0}'),
    ('\u{29c4}', '\u{29c5}'),
    ('\u{29c5}', '\u{29c4}'),
    ('\u{29cf}', '\u{29d0}'),
    ('\u{29d0}', '\u{29cf}'),
    ('\u{29d1}', '\u{29d2}'),
    ('\u{29d2}', '\u{29d1}'),
    ('\u{29d4}', '\u{29d5}'),
    ('\u{29d5}', '\u{29d4}'),
    ('\u{29d8}', '\u{29d9}'),
    ('\u{29d9}', '\u{29d8}'),
    ('\u{29da}', '\u{29db}'),
    ('\u{29db}', '\u{29da}'),
    ('\u{29e8}', '\u{29e9}'),
    ('\u{29e9}', '\u{29e8}'),
    ('\u{29f5}', '\u{2215}'),
    ('\u{29f8}', '\u{29f9}'),
    ('\u{29f9}', '\u{29f8}'),
    ('\u{29fc}', '\u{29fd}'),
    ('\u{29fd}', '\u{29fc}'),
    ('\u{2a2b}', '\u{2a2c}'),
    ('\u{2a2c}', '\u{2a2b}'),
    ('\u{2a2d}', '\u{2a2e}'),
    ('\u{2a2e}', '\u{2a2d}'),
    ('\u{2a34}', '\u{2a35}'),
    ('\u{2a35}', '\u{2a34}'),
    ('\u{2a3c}', '\u{2a3d}'),
    ('\u{2a3d}', '\u{2a3c}'),
    ('\u{2a64}', '\u{2a65}'),
    ('\u{2a65}', '\u{2a64}'),
    ('\u{2a79}', '\u{2a7a}'),
    ('\u{2a7a}', '\u{2a79}'),
    ('\u{2a7b}', '\u{2a7c}'),
    ('\u{2a7c}', '\u{2a7b}'),
    ('\u{2a7d}', '\u{2a7e}'),
    ('\u{2a7e}', '\u{2a7d}'),
    ('\u{2a7f}', '\u{2a80}'),
    ('\u{2a80}', '\u{2a7f}'),
    ('\u{2a81}', '\u{2a82}'),
    ('\u{2a82}', '\u{2a81}'),
    ('\u{2a83}', '\u{2a84}'),
    ('\u{2a84}', '\u{2a83}'),
    ('\u{2a85}', '\u{2a86}'),
    ('\u{2a86}', '\u{2a85}'),
    ('\u{2a87}', '\u{2a88}'),
    ('\u{2a88}', '\u{2a87}'),
    ('\u{2a89}', '\u{2a8a}'),
    ('\u{2a8a}', '\u{2a89}'),
    ('\u{2a8b}', '\u{2a8c}'),
    ('\u{2a8c}', '\u{2a8b}'),
    ('\u{2a8d}', '\u{2a8e}'),
    ('\u{2a8e}', '\u{2a8d}'),
    ('\u{2a8f}', '\u{2a90}'),
    ('\u{2a90}', '\u{2a8f}'),
    ('\u{2a91}', '\u{2a92}'),
    ('\u{2a92}', '\u{2a91}'),
    ('\u{2a93}', '\u{2a94}'),
    ('\u{2a94}', '\u{2a93}'),
    ('\u{2a95}', '\u{2a96}'),
    ('\u{2a96}', '\u{2a95}'),
    ('\u{2a97}', '\u{2a98}'),
    ('\u{2a98}', '\u{2a97}'),
    ('\u{2a99}', '\u{2a9a}'),
    ('\u{2a9a}', '\u{2a99}'),
    ('\u{2a9b}', '\u{2a9c}'),
    ('\u{2a9c}', '\u{2a9b}'),
    ('\u{2a9d}', '\u{2a9e}'),
    ('\u{2a9e}', '\u{2a9d}'),
    ('\u{2a9f}', '\u{2aa0}'),
    ('\u{2aa0}', '\u{2a9f}'),
    ('\u{2aa1}', '\u{2aa2}'),
    ('\u{2aa2}', '\u{2aa1}'),
    ('\u{2aa6}', '\u{2aa7}'),
    ('\u{2aa7}', '\u{2aa6}'),
    ('\u{2aa8}', '\u{2aa9}'),
    ('\u{2aa9}', '\u{2aa8}'),
    ('\u{2aaa}', '\u{2aab}'),
    ('\u{2aab}', '\u{2aaa}'),
    ('\u{2aac}', '\u{2aad}'),
    ('\u{2aad}', '\u{2aac}'),
    ('\u{2aaf}', '\u{2ab0}'),
    ('\u{2ab0}', '\u{2aaf}'),
    ('\u{2ab1}', '\u{2ab2}'),
    ('\u{2ab2}', '\u{2ab1}'),
    ('\u{2ab3}', '\u{2ab4}'),
    ('\u{2ab4}', '\u{2ab3}'),
    ('\u{2ab5}', '\u{2ab6}'),
    ('\u{2ab6}', '\u{2ab5}'),
    ('\u{2ab7}', '\u{2ab8}'),
    ('\u{2ab8}', '\u{2ab7}'),
    ('\u{2ab9}', '\u{2aba}'),
    ('\u{2aba}', '\u{2ab9}'),
    ('\u{2abb}', '\u{2abc}'),
    ('\u{2abc}', '\u{2abb}'),
    ('\u{2abd}', '\u{2abe}'),
    ('\u{2abe}', '\u{2abd}'),
    ('\u{2abf}', '\u{2ac0}'),
    ('\u{2ac0}', '\u{2abf}'),
    ('\u{2ac1}', '\u{2ac2}'),
    ('\u{2ac2}', '\u{2ac1}'),
    ('\u{2ac3}', '\u{2ac4}'),
    ('\u{2ac4}', '\u{2ac3}'),
    ('\u{2ac5}', '\u{2ac6}'),
    ('\u{2ac6}', '\u{2ac5}'),
    ('\u{2ac7}', '\u{2ac8}'),
    ('\u{2ac8}', '\u{2ac7}'),
    ('\u{2ac9}', '\u{2aca}'),
    ('\u{2aca}', '\u{2ac9}'),
    ('\u{2acb}', '\u{2acc}'),
    ('\u{2acc}', '\u{2acb}'),
    ('\u{2acd}', '\u{2ace}'),
    ('\u{2ace}', '\u{2acd}'),
    ('\u{2acf}', '\u{2ad0}'),
    ('\u{2ad0}', '\u{2acf}'),
    ('\u{2ad1}', '\u{2ad2}'),
    ('\u{2ad2}', '\u{2ad1}'),
    ('\u{2ad3}', '\u{2ad4}'),
    ('\u{2ad4}', '\u{2ad3}'),
    ('\u{2ad5}', '\u{2ad6}'),
    ('\u{2ad6}', '\u{2ad5}'),
    ('\u{2ade}', '\u{22a6}'),
    ('\u{2ae3}', '\u{22a9}'),
    ('\u{2ae4}', '\u{22a8}'),
    ('\u{2ae5}', '\u{22ab}'),
    ('\u{2aec}', '\u{2aed}'),
    ('\u{2aed}', '\u{2aec}'),
    ('\u{2aee}', '\u{2224}'),
    ('\u{2af7}', '\u{2af8}'),
    ('\u{2af8}', '\u{2af7}'),
    ('\u{2af9}', '\u{2afa}'),
    ('\u{2afa}', '\u{2af9}'),
    ('\u{2bfe}', '\u{221f}'),
    ('\u{2e02}', '\u{2e03}'),
    ('\u{2e03}', '\u{2e02}'),
    ('\u{2e04}', '\u{2e05}'),
    ('\u{2e05}', '\u{2e04}'),
    ('\u{2e09}', '\u{2e0a}'),
    ('\u{2e0a}', '\u{2e09}'),
    ('\u{2e0c}', '\u{2e0d}'),
    ('\u{2e0d}', '\u{2e0c}'),
    ('\u{2e1c}', '\u{2e1d}'),
    ('\u{2e1d}', '\u{2e1c}'),
    ('\u{2e20}', '\u{2e21}'),
    ('\u{2e21}', '\u{2e20}'),
    ('\u{2e22}', '\u{2e23}'),
    ('\u{2e23}', '\u{2e22}'),
    ('\u{2e24}', '\u{2e25}'),
    ('\u{2e25}', '\u{2e24}'),
    ('\u{2e26}', '\u{2e27}'),
    ('\u{2e27}', '\u{2e26}'),
    ('\u{2e28}', '\u{2e29}'),
    ('\u{2e29}', '\u{2e28}'),
    ('\u{2e55}', '\u{2e56}'),
    ('\u{2e56}', '\u{2e55}'),
    ('\u{2e57}', '\u{2e58}'),
    ('\u{2e58}', '\u{2e57}'),
    ('\u{2e59}', '\u{2e5a}'),
    ('\u{2e5a}', '\u{2e59}'),
    ('\u{2e5b}', '\u{2e5c}'),
    ('\u{2e5c}', '\u{2e5b}'),
    ('\u{3008}', '\u{3009}'),
    ('\u{3009}', '\u{3008}'),
    ('\u{300a}', '\u{300b}'),
    ('\u{300b}', '\u{300a}'),
    ('\u{300c}', '\u{300d}'),
    ('\u{300d}', '\u{300c}'),
    ('\u{300e}', '\u{300f}'),
    ('\u{300f}', '\u{300e}'),
    ('\u{3010}', '\u{3011}'),
    ('\u{3011}', '\u{3010}'),
    ('\u{3014}', '\u{3015}'),
    ('\u{3015}', '\u{3014}'),
    ('\u{3016}', '\u{3017}'),
    ('\u{3017}', '\u{3016}'),
    ('\u{3018}', '\u{3019}'),
    ('\u{3019}', '\u{3018}'),
    ('\u{301a}', '\u{301b}'),
    ('\u{301b}', '\u{301a}'),
    ('\u{fe59}', '\u{fe5a}'),
    ('\u{fe5a}', '\u{fe59}'),
    ('\u{fe5b}', '\u{fe5c}'),
    ('\u{fe5c}', '\u{fe5b}'),
    ('\u{fe5d}', '\u{fe5e}'),
    ('\u{fe5e}', '\u{fe5d}'),
    ('\u{fe64}', '\u{fe65}'),
    ('\u{fe65}', '\u{fe64}'),
    ('\u{ff08}', '\u{ff09}'),
    ('\u{ff09}', '\u{ff08}'),
    ('\u{ff1c}', '\u{ff1e}'),
    ('\u{ff1e}', '\u{ff1c}'),
    ('\u{ff3b}', '\u{ff3d}'),
    ('\u{ff3d}', '\u{ff3b}'),
    ('\u{ff5b}', '\u{ff5d}'),
    ('\u{ff5d}', '\u{ff5b}'),
    ('\u{ff5f}', '\u{ff60}'),
    ('\u{ff60}', '\u{ff5f}'),
    ('\u{ff62}', '\u{ff63}'),
    ('\u{ff63}', '\u{ff62}'),
];

/// The mirrored counterpart of `ch` under Rule L4, when the
/// Unicode tables pair it with a different codepoint.
#[cfg(feature = "vector-font")]
pub(crate) fn mirrored_pair(ch: char) -> Option<char> {
    MIRRORED_PAIRS
        .binary_search_by_key(&ch, |&(from, _)| from)
        .ok()
        .map(|idx| MIRRORED_PAIRS[idx].1)
}

#[cfg(any(feature = "vector-font", test))]
pub(crate) fn bidi_visual_into(
    chars: &[char],
    levels_out: &mut alloc::vec::Vec<u8>,
    visual_out: &mut alloc::vec::Vec<usize>,
    class_scratch: &mut alloc::vec::Vec<Bidi>,
) {
    let n = chars.len();
    class_scratch.clear();
    class_scratch.extend(chars.iter().map(|&c| bidi_class(c)));
    let class: &mut [Bidi] = class_scratch;
    let para: Bidi = class
        .iter()
        .find(|&&c| matches!(c, Bidi::L | Bidi::R | Bidi::AL))
        .copied()
        .unwrap_or(Bidi::L);
    let para_level: u8 = if para == Bidi::L { 0 } else { 1 };
    // W1: nonspacing marks take the preceding class. BN
    // characters are invisible to every weak rule below: they
    // neither supply nor break the adjacency the rules look for,
    // and only regain a level by inheritance at the L1 stage.
    let sos = if para == Bidi::L { Bidi::L } else { Bidi::R };
    let mut last_non_bn = sos;
    for slot in class.iter_mut() {
        let current = *slot;
        if current == Bidi::Nonspacing {
            *slot = last_non_bn;
        } else if current != Bidi::BN {
            last_non_bn = current;
        }
    }
    // W2: European numbers after Arabic letters become Arabic
    // numbers. The preceding strong class carries through the pass
    // so digit-only lines stay linear instead of rescanning prefixes.
    let mut preceding: Option<Bidi> = None;
    for slot in class.iter_mut() {
        let current = *slot;
        if current == Bidi::EN && preceding == Some(Bidi::AL) {
            *slot = Bidi::AN;
        }
        if matches!(current, Bidi::L | Bidi::R | Bidi::AL) {
            preceding = Some(current);
        }
    }
    // W3: Arabic letters become right-to-left strong.
    for c in class.iter_mut() {
        if *c == Bidi::AL {
            *c = Bidi::R;
        }
    }
    // W4: a single separator between two numbers of one kind joins
    // them. Common separators join either numeric type; European
    // separators join only between European numbers, so a hyphen
    // between Arabic numbers stays a neutral (the FriBidi oracle
    // orders it outside the reversed digit run).
    for i in 0..n {
        if !matches!(class[i], Bidi::CS | Bidi::ES) {
            continue;
        }
        let mut prev = None;
        let mut j = i;
        while j > 0 {
            j -= 1;
            if class[j] != Bidi::BN {
                prev = Some(j);
                break;
            }
        }
        let mut next = None;
        let mut k = i + 1;
        while k < n {
            if class[k] != Bidi::BN {
                next = Some(k);
                break;
            }
            k += 1;
        }
        if let (Some(p), Some(q)) = (prev, next)
            && class[p] == class[q]
            && matches!(class[p], Bidi::EN | Bidi::AN)
            && (class[i] == Bidi::CS || (class[i] == Bidi::ES && class[p] == Bidi::EN))
        {
            class[i] = class[p];
        }
    }
    // W5: a run of European terminators adjacent to a European
    // number joins it. Separators do not propagate this way, so a
    // sign before a number stays a neutral (W6) instead of joining.
    let mut run = 0;
    while run < n {
        if class[run] != Bidi::ET {
            run += 1;
            continue;
        }
        let start = run;
        // BN characters do not break a terminator run: the run is
        // every terminator up to the last ET before a non-ET,
        // non-BN character, with BN slots themselves untouched.
        let mut last_et = run;
        while run < n && matches!(class[run], Bidi::ET | Bidi::BN) {
            if class[run] == Bidi::ET {
                last_et = run;
            }
            run += 1;
        }
        let mut before_en = false;
        let mut j = start;
        while j > 0 {
            j -= 1;
            if class[j] != Bidi::BN {
                before_en = class[j] == Bidi::EN;
                break;
            }
        }
        let mut after_en = false;
        let mut k = run;
        while k < n {
            if class[k] != Bidi::BN {
                after_en = class[k] == Bidi::EN;
                break;
            }
            k += 1;
        }
        let adjacent_en = before_en || after_en;
        if adjacent_en {
            for slot in &mut class[start..=last_et] {
                if *slot == Bidi::ET {
                    *slot = Bidi::EN;
                }
            }
        }
    }
    // W6: every remaining separator becomes a neutral.
    for c in class.iter_mut() {
        if matches!(*c, Bidi::ES | Bidi::CS | Bidi::ET) {
            *c = Bidi::ON;
        }
    }
    // W7: European numbers after left-to-right strong become
    // strong, with the start-of-sequence direction standing in
    // when no strong character precedes them.
    let mut preceding = Some(sos);
    for slot in class.iter_mut() {
        let current = *slot;
        if current == Bidi::EN && preceding == Some(Bidi::L) {
            *slot = Bidi::L;
        }
        if matches!(current, Bidi::L | Bidi::R) {
            preceding = Some(current);
        }
    }
    // N1 and N2: neutral runs take the surrounding direction, else
    // the embedding direction. Numbers count as right-to-left here.
    let is_neutral = |c: Bidi| matches!(c, Bidi::ON | Bidi::WS);
    let direction = |c: Bidi| -> Option<Bidi> {
        match c {
            Bidi::L => Some(Bidi::L),
            Bidi::R | Bidi::EN | Bidi::AN => Some(Bidi::R),
            _ => None,
        }
    };
    let mut i = 0;
    while i < n {
        if !is_neutral(class[i]) {
            i += 1;
            continue;
        }
        let start = i;
        // BN characters inside a neutral stretch do not split
        // the run: the run ends at its last neutral character,
        // and only neutral slots take the resolved direction.
        let mut last_neutral = i;
        while i < n && (is_neutral(class[i]) || class[i] == Bidi::BN) {
            if is_neutral(class[i]) {
                last_neutral = i;
            }
            i += 1;
        }
        // A missing side of the paragraph counts as the embedding
        // direction, so edge punctuation stays with the paragraph
        // instead of flipping with the final word.
        let embed = if para == Bidi::L { Bidi::L } else { Bidi::R };
        let mut before = embed;
        let mut j = start;
        while j > 0 {
            j -= 1;
            if class[j] != Bidi::BN {
                before = direction(class[j]).unwrap_or(embed);
                break;
            }
        }
        let mut after = embed;
        let mut k = i;
        while k < n {
            if class[k] != Bidi::BN {
                after = direction(class[k]).unwrap_or(embed);
                break;
            }
            k += 1;
        }
        let resolved = if before == after { before } else { embed };
        for c in &mut class[start..=last_neutral] {
            if is_neutral(*c) {
                *c = resolved;
            }
        }
    }
    // I1 and I2: implicit levels from the embedding level.
    let even = para_level % 2 == 0;
    levels_out.clear();
    levels_out.resize(n, para_level);
    for (level, &c) in levels_out.iter_mut().zip(class.iter()) {
        *level = match (even, c) {
            (true, Bidi::L) => para_level,
            (true, Bidi::R) => para_level + 1,
            (true, Bidi::AN | Bidi::EN) => para_level + 2,
            (false, Bidi::R) => para_level,
            (false, Bidi::L | Bidi::EN | Bidi::AN) => para_level + 1,
            _ => para_level,
        };
    }
    // L1: segment separators, whitespace preceding them, and
    // trailing whitespace all sit at the paragraph level, wherever
    // they occur. Internal tabs therefore separate the runs on
    // each side instead of joining them for reversal.
    let is_ws = |ch: char| {
        matches!(
            ch as u32,
            0x0009 | 0x000C | 0x0020 | 0x1680 | 0x2028 | 0x205F | 0x3000
        ) || (0x2000..=0x200A).contains(&(ch as u32))
    };
    for i in 0..n {
        if chars[i] == '\t' {
            levels_out[i] = para_level;
            let mut j = i;
            while j > 0 {
                j -= 1;
                if class[j] == Bidi::BN {
                    continue;
                }
                if !is_ws(chars[j]) {
                    break;
                }
                levels_out[j] = para_level;
            }
        }
    }
    for i in (0..n).rev() {
        if class[i] == Bidi::BN {
            continue;
        }
        if is_ws(chars[i]) {
            levels_out[i] = para_level;
        } else {
            break;
        }
    }
    // BN inheritance runs last so joiners next to reset separators
    // and trailing whitespace inherit the reset levels.
    // BN characters inherit the nearest preceding level (the first
    // following level when leading), so an invisible joiner inside a
    // number run does not split the run during L2 reversal.
    let mut first_level = para_level;
    for i in 0..n {
        if class[i] != Bidi::BN {
            first_level = levels_out[i];
            break;
        }
    }
    let mut prev_level = first_level;
    for i in 0..n {
        if class[i] == Bidi::BN {
            levels_out[i] = prev_level;
        } else {
            prev_level = levels_out[i];
        }
    }
    // L2: reverse runs from the highest level down to the lowest odd.
    visual_out.clear();
    visual_out.extend(0..n);
    if n == 0 {
        return;
    }
    let max_level = *levels_out.iter().max().unwrap_or(&0);
    let min_odd = levels_out.iter().copied().filter(|l| l % 2 == 1).min();
    if let Some(lowest) = min_odd {
        let mut level = max_level;
        loop {
            let mut i = 0;
            while i < n {
                if levels_out[visual_out[i]] < level {
                    i += 1;
                    continue;
                }
                let start = i;
                while i < n && levels_out[visual_out[i]] >= level {
                    i += 1;
                }
                visual_out[start..i].reverse();
            }
            if level == lowest {
                break;
            }
            level -= 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    fn clusters(text: &str) -> Vec<&str> {
        graphemes(text).map(|r| &text[r]).collect()
    }

    #[test]
    fn tables_are_sorted_and_disjoint() {
        for ranges in [EXTEND, SPACING_MARK, PREPEND, PICTOGRAPHIC] {
            for w in ranges.windows(2) {
                assert!(w[0].0 <= w[0].1 && w[0].1 < w[1].0, "{ranges:?}");
            }
            assert!(ranges.last().is_none_or(|r| r.0 <= r.1));
        }
    }

    #[test]
    fn bidi_classes_match_unicode_data_in_the_covered_blocks() {
        let blocks: &[(u32, u32)] = &[
            (0x00, 0x7F),
            (0xA0, 0xBF),
            (0x590, 0x5FF),
            (0x600, 0x6FF),
            (0x700, 0x74F),
            (0x750, 0x77F),
            (0x780, 0x7BF),
            (0x8A0, 0x8FF),
            (0x2000, 0x206F),
            (0xFB1D, 0xFB4F),
            (0xFB50, 0xFDFF),
            (0xFE00, 0xFE6F),
            (0xFE70, 0xFEFF),
            (0xFF00, 0xFF19),
        ];
        // (lo, hi, expected class) per Unicode 16 for the blocks below,
        // with explicit embedding/isolate controls and paragraph/segment
        // separators mapped to BN as this subset treats them.
        const BIDI_BLOCK_EXPECTED: &[(u32, u32, &str)] = &[
            (0x0, 0x8, "BN"),
            (0x9, 0x9, "WS"),
            (0xA, 0xB, "BN"),
            (0xC, 0xC, "WS"),
            (0xD, 0x1F, "BN"),
            (0x20, 0x20, "WS"),
            (0x21, 0x22, "ON"),
            (0x23, 0x25, "ET"),
            (0x26, 0x2A, "ON"),
            (0x2B, 0x2B, "ES"),
            (0x2C, 0x2C, "CS"),
            (0x2D, 0x2D, "ES"),
            (0x2E, 0x2F, "CS"),
            (0x30, 0x39, "EN"),
            (0x3A, 0x3A, "CS"),
            (0x3B, 0x40, "ON"),
            (0x41, 0x5A, "L"),
            (0x5B, 0x60, "ON"),
            (0x61, 0x7A, "L"),
            (0x7B, 0x7E, "ON"),
            (0x7F, 0x7F, "BN"),
            (0xA0, 0xA0, "CS"),
            (0xA1, 0xA1, "ON"),
            (0xA2, 0xA5, "ET"),
            (0xA6, 0xA9, "ON"),
            (0xAA, 0xAA, "L"),
            (0xAB, 0xAC, "ON"),
            (0xAD, 0xAD, "BN"),
            (0xAE, 0xAF, "ON"),
            (0xB0, 0xB1, "ET"),
            (0xB2, 0xB3, "EN"),
            (0xB4, 0xB4, "ON"),
            (0xB5, 0xB5, "L"),
            (0xB6, 0xB8, "ON"),
            (0xB9, 0xB9, "EN"),
            (0xBA, 0xBA, "L"),
            (0xBB, 0xBF, "ON"),
            (0x591, 0x5BD, "NSM"),
            (0x5BE, 0x5BE, "R"),
            (0x5BF, 0x5BF, "NSM"),
            (0x5C0, 0x5C0, "R"),
            (0x5C1, 0x5C2, "NSM"),
            (0x5C3, 0x5C3, "R"),
            (0x5C4, 0x5C5, "NSM"),
            (0x5C6, 0x5C6, "R"),
            (0x5C7, 0x5C7, "NSM"),
            (0x5D0, 0x5EA, "R"),
            (0x5EF, 0x5F4, "R"),
            (0x600, 0x605, "AN"),
            (0x606, 0x607, "ON"),
            (0x608, 0x608, "AL"),
            (0x609, 0x60A, "ET"),
            (0x60B, 0x60B, "AL"),
            (0x60C, 0x60C, "CS"),
            (0x60D, 0x60D, "AL"),
            (0x60E, 0x60F, "ON"),
            (0x610, 0x61A, "NSM"),
            (0x61B, 0x64A, "AL"),
            (0x64B, 0x65F, "NSM"),
            (0x660, 0x669, "AN"),
            (0x66A, 0x66A, "ET"),
            (0x66B, 0x66C, "AN"),
            (0x66D, 0x66F, "AL"),
            (0x670, 0x670, "NSM"),
            (0x671, 0x6D5, "AL"),
            (0x6D6, 0x6DC, "NSM"),
            (0x6DD, 0x6DD, "AN"),
            (0x6DE, 0x6DE, "ON"),
            (0x6DF, 0x6E4, "NSM"),
            (0x6E5, 0x6E6, "AL"),
            (0x6E7, 0x6E8, "NSM"),
            (0x6E9, 0x6E9, "ON"),
            (0x6EA, 0x6ED, "NSM"),
            (0x6EE, 0x6EF, "AL"),
            (0x6F0, 0x6F9, "EN"),
            (0x6FA, 0x6FF, "AL"),
            (0x700, 0x70D, "AL"),
            (0x70F, 0x710, "AL"),
            (0x711, 0x711, "NSM"),
            (0x712, 0x72F, "AL"),
            (0x730, 0x74A, "NSM"),
            (0x74D, 0x74F, "AL"),
            (0x750, 0x77F, "AL"),
            (0x780, 0x7A5, "AL"),
            (0x7A6, 0x7B0, "NSM"),
            (0x7B1, 0x7B1, "AL"),
            (0x8A0, 0x8C9, "AL"),
            (0x8CA, 0x8E1, "NSM"),
            (0x8E2, 0x8E2, "AN"),
            (0x8E3, 0x8FF, "NSM"),
            (0x2000, 0x200A, "WS"),
            (0x200B, 0x200D, "BN"),
            (0x200E, 0x200E, "L"),
            (0x200F, 0x200F, "R"),
            (0x2010, 0x2027, "ON"),
            (0x2028, 0x2028, "WS"),
            (0x2029, 0x202E, "BN"),
            (0x202F, 0x202F, "CS"),
            (0x2030, 0x2034, "ET"),
            (0x2035, 0x2043, "ON"),
            (0x2044, 0x2044, "CS"),
            (0x2045, 0x205E, "ON"),
            (0x205F, 0x205F, "WS"),
            (0x2060, 0x2064, "BN"),
            (0x2066, 0x206F, "BN"),
            (0xFB1D, 0xFB1D, "R"),
            (0xFB1E, 0xFB1E, "NSM"),
            (0xFB1F, 0xFB28, "R"),
            (0xFB29, 0xFB29, "ES"),
            (0xFB2A, 0xFB36, "R"),
            (0xFB38, 0xFB3C, "R"),
            (0xFB3E, 0xFB3E, "R"),
            (0xFB40, 0xFB41, "R"),
            (0xFB43, 0xFB44, "R"),
            (0xFB46, 0xFB4F, "R"),
            (0xFB50, 0xFBC2, "AL"),
            (0xFBD3, 0xFD3D, "AL"),
            (0xFD3E, 0xFD4F, "ON"),
            (0xFD50, 0xFD8F, "AL"),
            (0xFD92, 0xFDC7, "AL"),
            (0xFDCF, 0xFDCF, "ON"),
            (0xFDF0, 0xFDFC, "AL"),
            (0xFDFD, 0xFDFF, "ON"),
            (0xFE00, 0xFE0F, "NSM"),
            (0xFE10, 0xFE19, "ON"),
            (0xFE20, 0xFE2F, "NSM"),
            (0xFE30, 0xFE4F, "ON"),
            (0xFE50, 0xFE50, "CS"),
            (0xFE51, 0xFE51, "ON"),
            (0xFE52, 0xFE52, "CS"),
            (0xFE54, 0xFE54, "ON"),
            (0xFE55, 0xFE55, "CS"),
            (0xFE56, 0xFE5E, "ON"),
            (0xFE5F, 0xFE5F, "ET"),
            (0xFE60, 0xFE61, "ON"),
            (0xFE62, 0xFE63, "ES"),
            (0xFE64, 0xFE66, "ON"),
            (0xFE68, 0xFE68, "ON"),
            (0xFE69, 0xFE6A, "ET"),
            (0xFE6B, 0xFE6B, "ON"),
            (0xFE70, 0xFE74, "AL"),
            (0xFE76, 0xFEFC, "AL"),
            (0xFEFF, 0xFEFF, "BN"),
            (0xFF01, 0xFF02, "ON"),
            (0xFF03, 0xFF05, "ET"),
            (0xFF06, 0xFF0A, "ON"),
            (0xFF0B, 0xFF0B, "ES"),
            (0xFF0C, 0xFF0C, "CS"),
            (0xFF0D, 0xFF0D, "ES"),
            (0xFF0E, 0xFF0F, "CS"),
            (0xFF10, 0xFF19, "EN"),
        ];
        let name = |ch: char| match bidi_class(ch) {
            Bidi::L => "L",
            Bidi::R => "R",
            Bidi::AL => "AL",
            Bidi::EN => "EN",
            Bidi::AN => "AN",
            Bidi::Nonspacing => "NSM",
            Bidi::BN => "BN",
            Bidi::ES => "ES",
            Bidi::CS => "CS",
            Bidi::ET => "ET",
            Bidi::ON => "ON",
            Bidi::WS => "WS",
        };
        for &(lo, hi) in blocks {
            for cp in lo..=hi {
                let Some(ch) = char::from_u32(cp) else {
                    continue;
                };
                let inside = BIDI_BLOCK_EXPECTED
                    .iter()
                    .find(|&&(a, b, _)| cp >= a && cp <= b);
                match inside {
                    Some(&(_, _, expected)) => assert_eq!(name(ch), expected, "U+{cp:04X} {}", ch),
                    None => assert_eq!(
                        name(ch),
                        if ch.is_alphabetic() { "L" } else { "ON" },
                        "unassigned U+{cp:04X} should fall through"
                    ),
                }
            }
        }
    }

    #[test]
    fn grapheme_boundaries_follow_uax29_cases() {
        assert_eq!(clusters(""), Vec::<&str>::new());
        assert_eq!(clusters("banana"), vec!["b", "a", "n", "a", "n", "a"]);
        // Combining marks stay with their base, including the vowel
        // signs of Indic scripts, which are spacing marks.
        assert_eq!(clusters("e\u{301}"), vec!["e\u{301}"]);
        assert_eq!(clusters("a\u{301}\u{302}b"), vec!["a\u{301}\u{302}", "b"]);
        assert_eq!(clusters("\u{915}\u{93e}"), vec!["\u{915}\u{93e}"]);
        // CRLF is one cluster and control characters stand alone.
        assert_eq!(clusters("a\r\nb"), vec!["a", "\r\n", "b"]);
        // Line and paragraph separators are grapheme Controls:
        // each keeps its own cluster boundary on both sides.
        assert_eq!(clusters("a\u{2028}b"), vec!["a", "\u{2028}", "b"]);
        assert_eq!(clusters("a\u{2029}b"), vec!["a", "\u{2029}", "b"]);
        assert_eq!(clusters("a\rb"), vec!["a", "\r", "b"]);
        assert_eq!(clusters("a\u{0}b"), vec!["a", "\u{0}", "b"]);
        // Regional indicators pair up.
        let flag = "\u{1F1E7}\u{1F1F7}";
        assert_eq!(clusters(flag), vec![flag]);
        assert_eq!(clusters(&format!("{flag}{flag}")), vec![flag, flag]);
        assert_eq!(clusters("\u{1F1E6}\u{1F1E7}\u{1F1E8}").len(), 2);
        // Emoji modifiers, keycaps and ZWJ sequences stay together.
        assert_eq!(clusters("👍🏽"), vec!["👍🏽"]);
        assert_eq!(clusters("1\u{20E3}"), vec!["1\u{20E3}"]);
        let family = "👨\u{200D}👩\u{200D}👧";
        assert_eq!(clusters(family), vec![family]);
        // GB11 allows exactly one joiner directly before the next
        // pictograph: a doubled joiner breaks the sequence, while
        // an Extend between pictograph and joiner keeps it.
        assert_eq!(clusters("\u{2600}\u{200D}\u{200D}\u{2600}").len(), 2);
        assert_eq!(clusters("\u{2600}\u{FE0F}\u{200D}\u{2600}").len(), 1);
        // U+2713 CHECK MARK is not Extended_Pictographic: it keeps
        // its own cluster after a joiner instead of being absorbed.
        assert_eq!(
            clusters("\u{2600}\u{200D}\u{2713}"),
            vec!["\u{2600}\u{200D}", "\u{2713}"]
        );
        assert_eq!(clusters("a\u{200D}b").len(), 2);
        // Hangul jamo sequences and syllables do not split.
        assert_eq!(clusters("\u{1100}\u{1161}\u{11A8}").len(), 1);
        assert_eq!(clusters("\u{AC00}\u{11A8}").len(), 1);
        // Extended-B trailing jamo (U+D7CB..U+D7FB) join the
        // syllable; the unassigned U+D7FC..U+D7FF do not.
        assert_eq!(clusters("\u{AC00}\u{D7CB}").len(), 1);
        assert_eq!(clusters("\u{1100}\u{1161}\u{D7CB}").len(), 1);
        assert_eq!(clusters("\u{AC00}\u{D7FC}").len(), 2);
        assert_eq!(clusters("\u{AC00}\u{1100}").len(), 2);
        // Hebrew punctuation U+05C6 is not a combining mark: it
        // keeps its own cluster boundary on both sides.
        assert_eq!(
            clusters("\u{5D0}\u{05C6}\u{5D1}"),
            vec!["\u{5D0}", "\u{05C6}", "\u{5D1}"]
        );
        // Arabic harakat and Hebrew points attach to their letter.
        assert_eq!(clusters("\u{628}\u{64B}"), vec!["\u{628}\u{64B}"]);
        assert_eq!(clusters("\u{5D0}\u{5B0}"), vec!["\u{5D0}\u{5B0}"]);
        // A Devanagari conjunct with virama stays one cluster.
        let conjunct = "\u{915}\u{94D}\u{937}";
        assert_eq!(clusters(conjunct), vec![conjunct]);
        // ZWJ preserves the conjunct (GB9c), ZWNJ breaks it.
        assert_eq!(clusters("\u{915}\u{94D}\u{200D}\u{937}").len(), 1);
        // Tamil and Kannada viramas are not GB9c linkers: the
        // second consonant keeps its own cluster boundary.
        assert_eq!(
            clusters("\u{B95}\u{BCD}\u{B95}"),
            vec!["\u{B95}\u{BCD}", "\u{B95}"]
        );
        assert_eq!(
            clusters("\u{C95}\u{CCD}\u{C95}"),
            vec!["\u{C95}\u{CCD}", "\u{C95}"]
        );
        // Telugu is a GB9c linker script: its conjunct is one
        // cluster, held together by the consonant ranges.
        assert_eq!(clusters("\u{C15}\u{C4D}\u{C15}").len(), 1);
        // Malayalam independent vowels are not consonants: they
        // keep their own boundary after a linker.
        assert_eq!(
            clusters("\u{D15}\u{D4D}\u{D60}"),
            vec!["\u{D15}\u{D4D}", "\u{D60}"]
        );
        // Invisible format controls are grapheme Controls: a
        // following combining mark never attaches to them.
        assert_eq!(
            clusters("a\u{200B}\u{301}"),
            vec!["a", "\u{200B}", "\u{301}"]
        );
        assert_eq!(
            clusters("a\u{00AD}\u{301}"),
            vec!["a", "\u{00AD}", "\u{301}"]
        );
        assert_eq!(clusters("a\u{61C}\u{301}"), vec!["a", "\u{61C}", "\u{301}"]);
        assert_eq!(
            clusters("\u{915}\u{94D}\u{200C}\u{937}"),
            vec!["\u{915}\u{94D}\u{200C}", "\u{937}"]
        );
        // Tai Tham decimal digits are ordinary characters with
        // their own boundaries, never combining marks.
        assert_eq!(
            clusters("x\u{1A80}\u{1A81}\u{1A95}"),
            vec!["x", "\u{1A80}", "\u{1A81}", "\u{1A95}"]
        );
        // Sinhala vowel signs are spacing marks, still one cluster.
        assert_eq!(clusters("\u{0D9A}\u{0DDA}").len(), 1);
        // Ranges always tile the input exactly.
        for text in [
            "Olá, mundo!",
            "العربية שלום",
            "a👨\u{200D}👩\u{200D}👧b 1\u{20E3}",
        ] {
            let joined: String = graphemes(text).map(|r| &text[r]).collect();
            assert_eq!(joined, text);
        }
    }

    fn visual(text: &str) -> String {
        let chars: Vec<char> = text.chars().collect();
        let (_, order) = bidi_visual(&chars);
        order.iter().map(|&i| chars[i]).collect()
    }

    #[test]
    fn bidi_orders_match_fribidi_on_the_pinned_cases() {
        // Each expectation was read from fribidi on the same input.
        assert_eq!(visual("abc אבג def"), "abc גבא def");
        assert_eq!(visual("abc 123 def"), "abc 123 def");
        assert_eq!(visual("123 abc"), "123 abc");
        assert_eq!(visual("אבג 123 דה"), "הד 123 גבא");
        assert_eq!(visual("abc אבג 123 def"), "abc 123 גבא def");
        let arabic = "\u{627}\u{644}\u{633}\u{644}\u{627}\u{645}";
        let reversed: String = arabic.chars().rev().collect();
        assert_eq!(visual(arabic), reversed);
        // European numbers after Arabic letters stay left to right
        // and sit between the two Arabic runs, as in the oracle:
        // the visual string reads the last Arabic word first.
        let first = "\u{627}\u{644}\u{639}\u{631}\u{628}\u{64A}\u{629}";
        let second = "\u{633}\u{644}\u{627}\u{645}";
        let mixed = format!("{first} 123 {second}");
        let expected = format!(
            "{} 123 {}",
            second.chars().rev().collect::<String>(),
            first.chars().rev().collect::<String>()
        );
        assert_eq!(visual(&mixed), expected);
        // Leading numbers in a right-to-left paragraph move to the end.
        let leading = format!("123 {arabic}");
        assert_eq!(visual(&leading), format!("{reversed} 123"));
        let chars: Vec<char> = mixed.chars().collect();
        let (levels, _) = bidi_visual(&chars);
        assert!(levels.iter().all(|&l| l <= 2));
        // W4 joins a separator between two numbers, W5 joins only
        // terminators next to a number, and a lone sign stays a
        // neutral. Each expectation is the fribidi visual string.
        assert_eq!(visual("אבג 1-2"), "1-2 גבא");
        assert_eq!(visual("אבג 1-2-3"), "1-2-3 גבא");
        assert_eq!(visual("אבג 1-abc"), "abc-1 גבא");
        assert_eq!(visual("abc אבג +12 def"), "abc 12+ גבא def");
        assert_eq!(visual("אבג $12"), "$12 גבא");
        assert_eq!(visual("abc 1,000 def"), "abc 1,000 def");
        // Arabic decimal and thousands separators are AN with
        // their digits, so the whole number keeps its order.
        assert_eq!(
            visual("\u{627} \u{661}\u{662}\u{66B}\u{663}\u{664}"),
            "\u{661}\u{662}\u{66B}\u{663}\u{664} \u{627}"
        );
        assert_eq!(
            visual("\u{627} \u{661}\u{66C}\u{662}\u{663}\u{664}"),
            "\u{661}\u{66C}\u{662}\u{663}\u{664} \u{627}"
        );
        // Extended Arabic-Indic digits are EN (W7 turns them L
        // after Latin strong), not AN, so their order survives.
        assert_eq!(visual("a \u{6F1} \u{6F2}"), "a \u{6F1} \u{6F2}");
        // A European separator between Arabic numbers does not
        // join them; it stays neutral outside the reversed run.
        assert_eq!(visual("\u{627} 1-2"), "2-1 \u{627}");
        // W7 with no preceding strong uses the paragraph direction
        // at the start of the sequence.
        assert_eq!(visual("1 2"), "1 2");
        // A BN joiner inherits its neighbours level without
        // splitting the run around it.
        assert_eq!(visual("a ב\u{200C}ג"), "a ג\u{200C}ב");
        // Directional marks are strong: RLM makes following
        // European numbers stay numbers (W7 sees R, not the Latin
        // before it), and ALM turns them Arabic numbers (W2).
        assert_eq!(visual("abc אבג\tדהו"), "abc גבא\tוהד");
        // A joiner inside neutral punctuation does not split
        // the N1/N2 run around it.
        assert_eq!(visual("a א!\u{200D}?ב"), "a ב?\u{200D}!א");
        // BN inside a terminator run does not split it for W5.
        assert_eq!(
            visual("\u{5D0}\u{5D1}\u{5D2} $\u{200D}$12 abc"),
            "abc $\u{200D}$12 \u{5D2}\u{5D1}\u{5D0}"
        );
        assert_eq!(visual("abc אבג \u{200D}\tדהו"), "abc גבא \u{200D}\tוהד");
        // BN joiners do not break numeric runs for W4/W5.
        assert_eq!(
            visual("\u{5D0}\u{5D1}\u{5D2} 1\u{200D},23 abc"),
            "abc 1\u{200D},23 \u{5D2}\u{5D1}\u{5D0}"
        );
        assert_eq!(
            visual("\u{5D0}\u{5D1}\u{5D2} 12\u{200D}%"),
            "12\u{200D}% \u{5D2}\u{5D1}\u{5D0}"
        );
        // Braille patterns are strong L despite being symbols:
        // their order survives inside an RTL paragraph.
        assert_eq!(
            visual("\u{5D0}\u{5D1}\u{5D2} \u{2801}\u{2803}"),
            "\u{2801}\u{2803} \u{5D2}\u{5D1}\u{5D0}"
        );
        assert_eq!(visual("abc\u{200F} 123"), "abc123 \u{200F}");
        assert_eq!(visual("abc\u{61C}123"), "abc123\u{61C}");
        assert_eq!(
            visual("\u{5D0}\u{5D1}\u{5D2}\u{200E} 123"),
            "\u{200E} 123\u{5D2}\u{5D1}\u{5D0}"
        );
        // Neutral runs at a paragraph edge take the embedding
        // direction on the missing side, not the final word's.
        assert_eq!(visual("אבג 1\u{200D}23"), "1\u{200D}23 גבא");
        assert_eq!(visual("abc אבג!"), "abc גבא!");
        assert_eq!(visual("אבג abc!"), "!abc גבא");
        assert_eq!(visual("אבג!"), "!גבא");
    }
}
