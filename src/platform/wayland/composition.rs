//! text-input-v3 double-buffers commit and preedit until the done event.
//! Reuse both strings. Each protocol string is limited to 4000 bytes.
use super::InputTracker;

#[derive(Default)]
pub(super) struct Pending {
    commit: String,
    preview: String,
    selection: Option<[usize; 2]>,
    composing: bool,
}
impl Pending {
    pub fn preview(&mut self, text: &str, selection: Option<[usize; 2]>) {
        self.preview.clear();
        if text.len() <= 4000 {
            self.preview.push_str(text);
        }
        self.selection = selection;
    }
    pub fn commit(&mut self, text: &str) {
        self.commit.clear();
        if text.len() <= 4000 {
            self.commit.push_str(text);
        }
    }
    pub fn done(&mut self, input: &mut InputTracker) {
        if self.composing {
            input.preedit("", None);
        }
        input.commit_text(&self.commit);
        self.composing = !self.preview.is_empty();
        if self.composing {
            input.preedit(&self.preview, self.selection);
        }
        self.preview.clear();
        self.commit.clear();
        self.selection = None;
    }
    pub fn cancel(&mut self, input: &mut InputTracker) {
        self.commit.clear();
        self.preview.clear();
        self.done(input);
    }
    pub fn active(&self) -> bool {
        self.composing || !self.preview.is_empty()
    }
}
