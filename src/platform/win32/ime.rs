use super::*;
use std::ffi::c_void;
use std::mem::size_of_val;

#[repr(C)]
struct Form {
    style: u32,
    point: Point,
    area: Rect,
}
#[repr(C)]
struct Candidate {
    index: u32,
    form: Form,
}

#[link(name = "imm32", kind = "raw-dylib")]
unsafe extern "system" {
    fn ImmGetContext(window: Hwnd) -> *mut c_void;
    fn ImmReleaseContext(window: Hwnd, ctx: *mut c_void) -> i32;
    fn ImmGetCompositionStringW(ctx: *mut c_void, index: u32, buf: *mut c_void, len: u32) -> i32;
    fn ImmSetCompositionWindow(ctx: *mut c_void, form: *const Form) -> i32;
    fn ImmSetCandidateWindow(ctx: *mut c_void, form: *const Candidate) -> i32;
}

impl Connection {
    pub fn set_ime_cursor(&self, rect: Option<[i32; 4]>) -> DrawResult {
        let old = self.state.input.borrow().ime;
        if old != rect {
            if old.is_some() && rect.is_none() {
                self.state.input.borrow_mut().preedit("", None);
            }
            self.state.input.borrow_mut().ime = rect;
            apply(self.hwnd, rect);
        }
        Ok(())
    }
}
pub(super) fn apply(hwnd: Hwnd, rect: Option<[i32; 4]>) {
    let Some([x, y, w, h]) = rect else { return };
    // SAFETY: IMM borrows both forms synchronously. No RefCell borrow
    // crosses a call that can reenter the window procedure.
    unsafe {
        let ctx = ImmGetContext(hwnd);
        if ctx.is_null() {
            return;
        }
        let form = Form {
            style: 2,
            point: Point { x, y },
            area: Rect::default(),
        };
        ImmSetCompositionWindow(ctx, &form);
        let candidate = Candidate {
            index: 0,
            form: Form {
                style: 0x80,
                point: Point { x, y: y + h },
                area: Rect {
                    left: x,
                    top: y,
                    right: x + w,
                    bottom: y + h,
                },
            },
        };
        ImmSetCandidateWindow(ctx, &candidate);
        ImmReleaseContext(hwnd, ctx);
    }
}
// GCS_* occupies bits 0..=5 and 7..=12. CS_* alone carries no composition.
pub(super) fn cancelled(flags: isize) -> bool {
    flags & 0x1fbf == 0
}

#[test]
fn cancellation_excludes_results_and_cursor_changes() {
    assert!(cancelled(0));
    assert!(cancelled(0x2000));
    for flags in [8, 0x80, 0x800, 0x1000] {
        assert!(!cancelled(flags));
    }
}

pub(super) fn composition(hwnd: Hwnd, state: &State) {
    let mut units = [0u16; 2048];
    // SAFETY: IMM counts bytes for GCS_COMPSTR and UTF-16 code units for
    // GCS_CURSORPOS. The returned byte count is checked before decoding.
    let (length, cursor) = unsafe {
        let ctx = ImmGetContext(hwnd);
        if ctx.is_null() {
            return;
        }
        let length = ImmGetCompositionStringW(
            ctx,
            8,
            units.as_mut_ptr().cast(),
            size_of_val(&units) as u32,
        );
        let cursor = ImmGetCompositionStringW(ctx, 0x80, null_mut(), 0);
        ImmReleaseContext(hwnd, ctx);
        (length, cursor)
    };
    let mut input = state.input.borrow_mut();
    if length < 0 || length % 2 != 0 || length as usize > size_of_val(&units) {
        input.queue_reset();
        return;
    }
    let mut bytes = [0; 6144];
    let mut len = 0;
    for value in char::decode_utf16(units[..length as usize / 2].iter().copied()) {
        let Ok(ch) = value else {
            input.queue_reset();
            return;
        };
        len += ch.encode_utf8(&mut bytes[len..]).len();
    }
    let text = std::str::from_utf8(&bytes[..len]).unwrap();
    let caret = usize::try_from(cursor)
        .ok()
        .and_then(|units| super::super::ime::utf16_byte(text, units));
    input.preedit(text, caret.map(|at| [at; 2]));
}
