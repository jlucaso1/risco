//! Inline, scalar-aligned chunks keep the event queue allocation-free.
use super::input::{InputEvent, InputTracker};

/// An editing request for the focused text field. The caller owns the
/// selection, validates clipboard reads and decides when a cut is safe.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditCommand {
    /// Copy the selection and remove it after a successful transfer.
    Cut,
    /// Copy the selection.
    Copy,
    /// Insert the current clipboard contents.
    Paste,
    /// Select the full editable range.
    SelectAll,
}

/// Part of an input method update. Concatenate until [Self::more] is false.
/// A reset discards any incomplete update.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextChunk {
    bytes: [u8; 24],
    len: u8,
    more: bool,
}
impl TextChunk {
    /// The complete UTF-8 scalars in this part.
    pub fn as_str(&self) -> &str {
        std::str::from_utf8(&self.bytes[..usize::from(self.len)]).unwrap()
    }
    /// Another chunk follows in the same update.
    pub fn more(&self) -> bool {
        self.more
    }
    fn count(mut text: &str) -> usize {
        let mut count = 1;
        while text.len() > 24 {
            text = &text[text.floor_char_boundary(24)..];
            count += 1;
            if count > super::INPUT_QUEUE_CAPACITY {
                break;
            }
        }
        count
    }
    fn take(text: &mut &str) -> Self {
        let mut bytes = [0; 24];
        let n = text.floor_char_boundary(bytes.len());
        bytes[..n].copy_from_slice(&text.as_bytes()[..n]);
        *text = &text[n..];
        Self {
            bytes,
            len: n as u8,
            more: !text.is_empty(),
        }
    }
}

impl InputTracker {
    pub(super) fn commit_text(&mut self, mut text: &str) {
        if text.is_empty() {
            return;
        }
        if self.ime.is_none() {
            for ch in text.chars() {
                self.queue_text(ch);
            }
            return;
        }
        if !self.admit_text(TextChunk::count(text)) {
            return;
        }
        while !text.is_empty() {
            let text = TextChunk::take(&mut text);
            if !self.queue(InputEvent::TextCommit { text }) {
                break;
            }
        }
    }

    pub(super) fn preedit(&mut self, mut text: &str, selection: Option<[usize; 2]>) {
        if self.ime.is_none() {
            return;
        }
        if !self.admit_text(TextChunk::count(text)) {
            return;
        }
        let selection = selection
            .filter(|offsets| offsets.iter().all(|&i| text.is_char_boundary(i)))
            .and_then(|[a, b]| Some([u32::try_from(a).ok()?, u32::try_from(b).ok()?]));
        loop {
            let text = TextChunk::take(&mut text);
            if !self.queue(InputEvent::TextPreedit { text, selection }) || !text.more() {
                break;
            }
        }
    }
}
#[cfg(any(windows, target_os = "macos", test))]
pub(super) fn utf16_byte(text: &str, units: usize) -> Option<usize> {
    let mut left = units;
    for (at, ch) in text.char_indices() {
        if left == 0 {
            return Some(at);
        }
        left = left.checked_sub(ch.len_utf16())?;
    }
    (left == 0).then_some(text.len())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn empty_commit_never_consumes_queue_capacity() {
        let mut input = InputTracker::default();
        input.ime = Some([0, 0, 1, 16]);
        for _ in 0..super::super::INPUT_QUEUE_CAPACITY {
            input.queue(InputEvent::KeyboardEnter);
        }
        input.commit_text("");
        assert_eq!(input.dropped(), 0);
        input.drain_into(&mut [InputEvent::Reset; super::super::INPUT_QUEUE_CAPACITY]);
        input.preedit("", None);
        let mut out = [InputEvent::Reset];
        assert_eq!(input.drain_into(&mut out), 1);
        assert!(matches!(out[0], InputEvent::TextPreedit { text, .. } if text.as_str().is_empty()));
    }

    #[test]
    fn pressure_never_exposes_a_partial_commit() {
        let mut input = InputTracker::default();
        input.ime = Some([0, 0, 1, 1]);
        for _ in 1..super::super::INPUT_QUEUE_CAPACITY {
            input.queue(InputEvent::KeyboardEnter);
        }
        input.commit_text("ã".repeat(24).as_str());
        let mut out = [InputEvent::Reset; super::super::INPUT_QUEUE_CAPACITY];
        let n = input.drain_into(&mut out);
        assert_eq!(input.dropped(), 1);
        assert_eq!(n, out.len() - 1);
        assert!(
            out[..n]
                .iter()
                .all(|e| matches!(e, InputEvent::KeyboardEnter))
        );
    }
    #[test]
    fn portuguese_composition_keeps_utf8_boundaries_and_selection() {
        let mut input = InputTracker::default();
        input.ime = Some([0, 0, 1, 1]);
        input.preedit("ação", Some([0, 4]));
        let value = "ação 🇧🇷, pão, coração, São Luís";
        input.commit_text(value);
        let mut queue = [InputEvent::Reset; 8];
        let n = input.drain_into(&mut queue);
        let events = &queue[..n];
        assert!(matches!(
            events[0],
            InputEvent::TextPreedit {
                selection: Some([0, 4]),
                ..
            }
        ));
        let mut joined = String::new();
        for (i, event) in events[1..].iter().enumerate() {
            let InputEvent::TextCommit { text } = event else {
                panic!()
            };
            assert_eq!(text.more(), i + 2 != events.len());
            joined.push_str(text.as_str());
        }
        assert_eq!(joined, value);
        assert_eq!(utf16_byte("á🦀", 2), None);
        assert_eq!(utf16_byte("á🦀", 3), Some(6));
    }
}
