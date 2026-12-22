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
    regional: u32,
    indic: Indic,
    // 0 none, 1 pictograph seen, 2 pictograph Extend* ZWJ seen.
    emoji_zwj: u8,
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
        regional: 0,
        indic: Indic::None,
        emoji_zwj: 0,
    }
}

fn in_ranges(cp: u32, ranges: &[(u32, u32)]) -> bool {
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
    (0x0300, 0x036F),
    (0x0483, 0x0489),
    (0x0591, 0x05BD),
    (0x05BF, 0x05BF),
    (0x05C1, 0x05C2),
    (0x05C4, 0x05C7),
    (0x0610, 0x061A),
    (0x064B, 0x065F),
    (0x0670, 0x0670),
    (0x06D6, 0x06DC),
    (0x06DF, 0x06E4),
    (0x06E7, 0x06E8),
    (0x06EA, 0x06ED),
    (0x0711, 0x0711),
    (0x0730, 0x074A),
    (0x07A6, 0x07B0),
    (0x07EB, 0x07F3),
    (0x0816, 0x0819),
    (0x081B, 0x0823),
    (0x0825, 0x0827),
    (0x0829, 0x082D),
    (0x0859, 0x085B),
    (0x08D3, 0x08E1),
    (0x08E3, 0x0902),
    (0x093A, 0x093A),
    (0x093C, 0x093C),
    (0x0941, 0x0948),
    (0x094D, 0x094D),
    (0x0951, 0x0957),
    (0x0962, 0x0963),
    (0x0981, 0x0981),
    (0x09BC, 0x09BC),
    (0x09C1, 0x09C4),
    (0x09CD, 0x09CD),
    (0x09E2, 0x09E3),
    (0x0A01, 0x0A02),
    (0x0A3C, 0x0A3C),
    (0x0A41, 0x0A42),
    (0x0A47, 0x0A48),
    (0x0A4B, 0x0A4D),
    (0x0A51, 0x0A51),
    (0x0A70, 0x0A71),
    (0x0A75, 0x0A75),
    (0x0A81, 0x0A82),
    (0x0ABC, 0x0ABC),
    (0x0AC1, 0x0AC5),
    (0x0AC7, 0x0AC8),
    (0x0ACD, 0x0ACD),
    (0x0AE2, 0x0AE3),
    (0x0B01, 0x0B01),
    (0x0B3C, 0x0B3C),
    (0x0B3F, 0x0B3F),
    (0x0B41, 0x0B44),
    (0x0B4D, 0x0B4D),
    (0x0B56, 0x0B56),
    (0x0B82, 0x0B82),
    (0x0BC0, 0x0BC0),
    (0x0BCD, 0x0BCD),
    (0x0C3E, 0x0C40),
    (0x0C46, 0x0C48),
    (0x0C4A, 0x0C4D),
    (0x0C55, 0x0C56),
    (0x0C62, 0x0C63),
    (0x0C81, 0x0C81),
    (0x0CBC, 0x0CBC),
    (0x0CC6, 0x0CC6),
    (0x0CCC, 0x0CCD),
    (0x0CE2, 0x0CE3),
    (0x0D01, 0x0D01),
    (0x0D41, 0x0D44),
    (0x0D4D, 0x0D4D),
    (0x0D62, 0x0D63),
    (0x0DCA, 0x0DCA),
    (0x0DD2, 0x0DD3),
    (0x0E31, 0x0E31),
    (0x0E34, 0x0E3A),
    (0x0E47, 0x0E4E),
    (0x0EB1, 0x0EB1),
    (0x0EB4, 0x0EB9),
    (0x0EBB, 0x0EBC),
    (0x0EC8, 0x0ECD),
    (0x0F18, 0x0F19),
    (0x0F35, 0x0F35),
    (0x0F37, 0x0F37),
    (0x0F39, 0x0F39),
    (0x0F71, 0x0F7E),
    (0x0F80, 0x0F84),
    (0x0F86, 0x0F87),
    (0x0F8D, 0x0F97),
    (0x0F99, 0x0FBC),
    (0x0FC6, 0x0FC6),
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
    (0x180B, 0x180E),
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
    (0x1A65, 0x1A65),
    (0x1A6B, 0x1A6C),
    (0x1AB0, 0x1ABE),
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
    (0x1DC0, 0x1DF5),
    (0x1DFC, 0x1DFF),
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
    (0xA8C4, 0xA8C4),
    (0xA8E0, 0xA8F1),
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
    (0x11001, 0x11001),
    (0x11038, 0x11046),
    (0x1107F, 0x11081),
    (0x110B3, 0x110B6),
    (0x110B9, 0x110BA),
    (0x11100, 0x11102),
    (0x11127, 0x1112B),
    (0x1112D, 0x11134),
    (0x11173, 0x11173),
    (0x11180, 0x11181),
    (0x111B6, 0x111BE),
    (0x111CA, 0x111CC),
    (0x1122F, 0x11231),
    (0x11234, 0x11234),
    (0x11236, 0x11237),
    (0x112DF, 0x112DF),
    (0x112E3, 0x112EA),
    (0x11300, 0x11301),
    (0x1133C, 0x1133C),
    (0x11340, 0x11340),
    (0x11366, 0x1136C),
    (0x11370, 0x11374),
    (0x11438, 0x1143F),
    (0x11442, 0x11444),
    (0x11446, 0x11446),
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
    (0x11C30, 0x11C36),
    (0x11C38, 0x11C3D),
    (0x11C3F, 0x11C3F),
    (0x11C92, 0x11CA7),
    (0x11CAA, 0x11CB0),
    (0x11CB2, 0x11CB3),
    (0x11CB5, 0x11CB6),
    (0x16AF0, 0x16AF4),
    (0x16B30, 0x16B36),
    (0x16F8F, 0x16F92),
    (0x1BC9D, 0x1BC9E),
    (0x1BCA0, 0x1BCA3),
    (0x1D167, 0x1D169),
    (0x1D173, 0x1D182),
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
    (0x1E130, 0x1E136),
    (0x1E2AE, 0x1E2AE),
    (0x1E2EC, 0x1E2EF),
    (0x1E8D0, 0x1E8D6),
    (0x1E944, 0x1E94A),
];

const SPACING_MARK: &[(u32, u32)] = &[
    (0x0903, 0x0903),
    (0x093B, 0x093B),
    (0x093E, 0x0940),
    (0x0983, 0x0983),
    (0x09BE, 0x09C0),
    (0x09C7, 0x09C8),
    (0x09CB, 0x09CC),
    (0x0A03, 0x0A03),
    (0x0A3E, 0x0A40),
    (0x0A83, 0x0A83),
    (0x0ABE, 0x0AC0),
    (0x0AC9, 0x0AC9),
    (0x0B03, 0x0B03),
    (0x0B3E, 0x0B3E),
    (0x0B40, 0x0B40),
    (0x0B47, 0x0B48),
    (0x0B4B, 0x0B4C),
    (0x0BBE, 0x0BBF),
    (0x0BC1, 0x0BC2),
    (0x0BC6, 0x0BC8),
    (0x0BCA, 0x0BCC),
    (0x0BD7, 0x0BD7),
    (0x0C03, 0x0C03),
    (0x0C41, 0x0C44),
    (0x0C81, 0x0C81),
    (0x0CBE, 0x0CBE),
    (0x0CC0, 0x0CC4),
    (0x0CC7, 0x0CC8),
    (0x0CCA, 0x0CCB),
    (0x0CD5, 0x0CD6),
    (0x0D03, 0x0D03),
    (0x0D3E, 0x0D40),
    (0x0D46, 0x0D48),
    (0x0D4A, 0x0D4C),
    (0x0D57, 0x0D57),
    (0x0D82, 0x0D82),
    (0x0DD8, 0x0DDF),
    (0x102B, 0x102C),
    (0x1031, 0x1031),
    (0x1038, 0x1038),
    (0x103B, 0x103C),
    (0x1056, 0x1057),
    (0x1062, 0x1064),
    (0x1067, 0x106D),
    (0x1084, 0x1084),
    (0x1087, 0x108C),
    (0x109D, 0x109D),
    (0x1734, 0x1734),
    (0x17B6, 0x17B6),
    (0x17BE, 0x17C4),
    (0x17C7, 0x17C7),
    (0x1A63, 0x1A64),
    (0x1A6D, 0x1A72),
    (0x1B04, 0x1B04),
    (0x1B35, 0x1B35),
    (0x1B3B, 0x1B3B),
    (0x1B3D, 0x1B3D),
    (0x1B40, 0x1B40),
    (0x1B82, 0x1B82),
    (0x1BA1, 0x1BA1),
    (0x1BA6, 0x1BA7),
    (0x1BE7, 0x1BE7),
    (0x1BEA, 0x1BEC),
    (0x1BF2, 0x1BF3),
    (0x1C24, 0x1C2B),
    (0x1C34, 0x1C35),
    (0x1CD1, 0x1CD1),
    (0x1CD3, 0x1CD3),
    (0x1CDA, 0x1CDB),
    (0x1CDC, 0x1CDC),
    (0xAA43, 0xAA43),
    (0xAA7B, 0xAA7B),
    (0xAA7D, 0xAA7D),
    (0xABE6, 0xABE7),
    (0x11002, 0x11002),
    (0x11070, 0x11070),
    (0x110B0, 0x110B2),
    (0x110B7, 0x110B8),
    (0x11103, 0x11103),
    (0x1112A, 0x1112A),
    (0x11173, 0x11173),
    (0x11182, 0x11182),
    (0x111B3, 0x111B4),
    (0x111C5, 0x111C5),
    (0x1122C, 0x1122E),
    (0x11232, 0x11233),
    (0x11235, 0x11235),
    (0x112E9, 0x112EA),
    (0x11303, 0x11303),
    (0x1133E, 0x1133E),
    (0x11340, 0x11340),
    (0x11366, 0x1136C),
    (0x11370, 0x11374),
    (0x11438, 0x1143F),
    (0x11442, 0x11444),
    (0x11446, 0x11446),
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
    (0x1171E, 0x1171E),
    (0x11720, 0x11721),
    (0x11726, 0x11726),
    (0x11C30, 0x11C36),
    (0x11C38, 0x11C3D),
    (0x11C3F, 0x11C3F),
    (0x11C92, 0x11CA7),
    (0x11CAA, 0x11CB0),
    (0x11CB2, 0x11CB3),
    (0x11CB5, 0x11CB6),
    (0x16AF0, 0x16AF4),
    (0x16B30, 0x16B36),
    (0x16F8F, 0x16F92),
];

const PREPEND: &[(u32, u32)] = &[
    (0x0600, 0x0605),
    (0x06DD, 0x06DD),
    (0x070F, 0x070F),
    (0x0890, 0x0891),
    (0x08E2, 0x08E2),
    (0x0D4E, 0x0D4E),
    (0x110BD, 0x110BD),
    (0x110CD, 0x110CD),
    (0x111C2, 0x111C3),
    (0x111C5, 0x111C5),
    (0x111C9, 0x111C9),
];

const PICTOGRAPHIC: &[(u32, u32)] = &[
    (0x00A9, 0x00A9),
    (0x00AE, 0x00AE),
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
    (0x2600, 0x27BF),
    (0x2934, 0x2935),
    (0x2B00, 0x2BFF),
    (0x3030, 0x3030),
    (0x303D, 0x303D),
    (0x3297, 0x3297),
    (0x3299, 0x3299),
    (0x1F000, 0x1FAFF),
];

pub(crate) fn is_pictographic(ch: char) -> bool {
    in_ranges(ch as u32, PICTOGRAPHIC)
}

fn is_linker(ch: char) -> bool {
    matches!(
        ch as u32,
        0x094D
            | 0x09CD
            | 0x0ACD
            | 0x0B4D
            | 0x0BCD
            | 0x0C4D
            | 0x0CCD
            | 0x0D4D
            | 0x0DCA
            | 0x17D1
            | 0x17D3
            | 0x1B45
    )
}

fn is_indic_consonant(ch: char) -> bool {
    let cp = ch as u32;
    in_ranges(
        cp,
        &[
            (0x0915, 0x0939),
            (0x0958, 0x095F),
            (0x0995, 0x09B9),
            (0x09CE, 0x09CE),
            (0x09DC, 0x09DD),
            (0x0A15, 0x0A28),
            (0x0A2A, 0x0A30),
            (0x0A32, 0x0A33),
            (0x0A35, 0x0A36),
            (0x0A38, 0x0A39),
            (0x0A95, 0x0AB9),
            (0x0B15, 0x0B39),
            (0x0B5C, 0x0B5D),
            (0x0B5F, 0x0B61),
            (0x0B95, 0x0B99),
            (0x0B9C, 0x0B9C),
            (0x0B9E, 0x0B9E),
            (0x0BA3, 0x0BA4),
            (0x0BA8, 0x0BAA),
            (0x0BAE, 0x0BB9),
            (0x0BD0, 0x0BD0),
            (0x0C95, 0x0CB9),
            (0x0CDE, 0x0CDE),
            (0x0D15, 0x0D3A),
            (0x0D5C, 0x0D5F),
            (0x0D60, 0x0D61),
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
        || cp == 0x200E
        || cp == 0x200F
        || (0x202A..=0x202E).contains(&cp)
        || cp == 0x2060
        || (0x2066..=0x206F).contains(&cp)
        || cp == 0xFEFF
        || cp == 0x2028
        || cp == 0x2029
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
            self.regional += 1;
        }
        if is_pictographic(ch) {
            self.emoji_zwj = 1;
        } else if class_of(ch) == Class::Zwj {
            // GB11 allows exactly one joiner directly before the
            // next pictograph; a second joiner voids the prefix.
            self.emoji_zwj = if self.emoji_zwj == 1 { 2 } else { 0 };
        } else if is_extend(ch) {
            if self.emoji_zwj == 2 {
                self.emoji_zwj = 0;
            }
        } else {
            self.emoji_zwj = 0;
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
        if p == Class::Zwj && self.emoji_zwj == 2 && is_pictographic(cur) {
            return false;
        }
        if p == Class::Regional && c == Class::Regional && self.regional % 2 == 1 {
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
        self.regional = 0;
        self.indic = Indic::None;
        self.emoji_zwj = 0;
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

/// Digit blocks whose Unicode bidi class is L, not EN.
#[cfg(any(feature = "vector-font", test))]
const L_DIGITS: &[(u32, u32)] = &[
    (0x0966, 0x096F),
    (0x09E6, 0x09EF),
    (0x0A66, 0x0A6F),
    (0x0AE6, 0x0AEF),
    (0x0B66, 0x0B6F),
    (0x0BE6, 0x0BEF),
    (0x0C66, 0x0C6F),
    (0x0CE6, 0x0CEF),
    (0x0D66, 0x0D6F),
    (0x0DE6, 0x0DEF),
    (0x0E50, 0x0E59),
    (0x0ED0, 0x0ED9),
    (0x0F20, 0x0F29),
    (0x1040, 0x1049),
    (0x17E0, 0x17E9),
    (0x1810, 0x1819),
    (0x1946, 0x194F),
    (0x19D0, 0x19D9),
    (0x1A80, 0x1A89),
    (0x1A90, 0x1A99),
    (0x1B50, 0x1B59),
    (0x1BB0, 0x1BB9),
    (0x1C40, 0x1C49),
    (0x1C50, 0x1C59),
    (0xA620, 0xA629),
    (0xA8D0, 0xA8D9),
    (0xA900, 0xA909),
    (0xA9D0, 0xA9D9),
    (0xA9F0, 0xA9F9),
    (0xAA50, 0xAA59),
    (0xABF0, 0xABF9),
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
    if matches!(cp, 0x200C | 0x200D | 0x00AD | 0xFEFF)
        || (0x202A..=0x202E).contains(&cp)
        || (0x2060..=0x2064).contains(&cp)
        || (0x2066..=0x206F).contains(&cp)
        || cp < 0x20 && cp != 0x09
    {
        return Bidi::BN;
    }
    // Digit classes per UnicodeData: Arabic-Indic digits are AN,
    // extended Arabic-Indic and fullwidth digits are EN, and the
    // remaining listed digit blocks (Devanagari and friends) are L.
    if ch.is_ascii_digit() || (0xFF10..=0xFF19).contains(&cp) || (0x06F0..=0x06F9).contains(&cp) {
        return Bidi::EN;
    }
    // Arabic decimal and thousands separators carry the AN class
    // with their digits, so they join the number run instead of
    // splitting it as neutrals.
    if (0x0660..=0x0669).contains(&cp) || cp == 0x066B || cp == 0x066C {
        return Bidi::AN;
    }
    if in_ranges(cp, L_DIGITS) {
        return Bidi::L;
    }
    if (0x0590..=0x05FF).contains(&cp) || (0xFB1D..=0xFB4F).contains(&cp) {
        return if is_extend(ch) {
            Bidi::Nonspacing
        } else {
            Bidi::R
        };
    }
    if (0x07C0..=0x07FF).contains(&cp) {
        return if is_extend(ch) {
            Bidi::Nonspacing
        } else {
            Bidi::R
        };
    }
    if (0x0600..=0x06FF).contains(&cp)
        || (0x0750..=0x077F).contains(&cp)
        || (0x08A0..=0x08FF).contains(&cp)
        || (0xFB50..=0xFDFF).contains(&cp)
        || (0xFE70..=0xFEFF).contains(&cp)
    {
        if is_extend(ch) {
            return Bidi::Nonspacing;
        }
        let letter = (0x0620..=0x064A).contains(&cp)
            || (0x066E..=0x06D3).contains(&cp)
            || (0x06FA..=0x06FC).contains(&cp)
            || cp == 0x06FF
            || (0x0750..=0x077F).contains(&cp)
            || (0x08A0..=0x08FF).contains(&cp)
            || (0xFB50..=0xFDFF).contains(&cp)
            || (0xFE70..=0xFEFC).contains(&cp);
        return if letter { Bidi::AL } else { Bidi::ON };
    }
    match ch {
        '+' | '-' => return Bidi::ES,
        ',' | '.' | '/' | ':' => return Bidi::CS,
        '$' | '¢' | '£' | '¤' | '¥' => return Bidi::ET,
        ' ' | '\t' => return Bidi::WS,
        _ => {}
    }
    if is_extend(ch) {
        Bidi::Nonspacing
    } else if in_ranges(cp, SPACING_MARK) || ch.is_alphabetic() {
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
    // W1: nonspacing marks take the preceding class.
    for i in 0..n {
        if class[i] == Bidi::Nonspacing {
            class[i] = if i > 0 {
                class[i - 1]
            } else if para == Bidi::L {
                Bidi::L
            } else {
                Bidi::R
            };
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
    for i in 1..n.saturating_sub(1) {
        if class[i - 1] == class[i + 1]
            && matches!(class[i - 1], Bidi::EN | Bidi::AN)
            && (class[i] == Bidi::CS || (class[i] == Bidi::ES && class[i - 1] == Bidi::EN))
        {
            class[i] = class[i - 1];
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
        while run < n && class[run] == Bidi::ET {
            run += 1;
        }
        let adjacent_en =
            (start > 0 && class[start - 1] == Bidi::EN) || (run < n && class[run] == Bidi::EN);
        if adjacent_en {
            class[start..run].fill(Bidi::EN);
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
    let sos = if para == Bidi::L { Bidi::L } else { Bidi::R };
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
        while i < n && is_neutral(class[i]) {
            i += 1;
        }
        // A missing side of the paragraph counts as the embedding
        // direction, so edge punctuation stays with the paragraph
        // instead of flipping with the final word.
        let embed = if para == Bidi::L { Bidi::L } else { Bidi::R };
        let before = if start > 0 {
            direction(class[start - 1])
        } else {
            None
        }
        .unwrap_or(embed);
        let after = if i < n { direction(class[i]) } else { None }.unwrap_or(embed);
        let resolved = if before == after { before } else { embed };
        for c in &mut class[start..i] {
            *c = resolved;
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
    // L1: trailing whitespace and separators sit at the paragraph level.
    for i in (0..n).rev() {
        if chars[i] == ' ' || chars[i] == '\t' {
            levels_out[i] = para_level;
        } else {
            break;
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
        // Arabic harakat and Hebrew points attach to their letter.
        assert_eq!(clusters("\u{628}\u{64B}"), vec!["\u{628}\u{64B}"]);
        assert_eq!(clusters("\u{5D0}\u{5B0}"), vec!["\u{5D0}\u{5B0}"]);
        // A Devanagari conjunct with virama stays one cluster.
        let conjunct = "\u{915}\u{94D}\u{937}";
        assert_eq!(clusters(conjunct), vec![conjunct]);
        // ZWJ preserves the conjunct (GB9c), ZWNJ breaks it.
        assert_eq!(clusters("\u{915}\u{94D}\u{200D}\u{937}").len(), 1);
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
