use super::*;
use crate::platform::ime::utf16_byte;
use std::{
    ffi::c_char,
    rc::{Rc, Weak},
};

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(super) struct Range {
    start: usize,
    len: usize,
}
const NONE: Range = Range {
    start: isize::MAX as usize,
    len: 0,
};

#[derive(Default)]
pub(super) struct Client {
    pub input: RefCell<InputTracker>,
    marked: Cell<Range>,
    marked_text: RefCell<Option<Owned>>,
    selection: Cell<Range>,
}

thread_local! {
    // AppKit may hold a view past the window callback. Never give that
    // view a pointer to stack state or keep the connection alive for it.
    static CLIENTS:RefCell<Vec<(Id,Weak<Client>)>>=const {RefCell::new(Vec::new())};
}

pub(super) fn attach(view: Id, client: &Rc<Client>) {
    CLIENTS.with_borrow_mut(|all| all.push((view, Rc::downgrade(client))));
}
pub(super) fn detach(view: Id) {
    CLIENTS.with_borrow_mut(|all| all.retain(|(id, _)| *id != view));
}
fn client(view: Id) -> Option<Rc<Client>> {
    CLIENTS
        .try_with(|all| {
            all.try_borrow()
                .ok()?
                .iter()
                .find(|(id, _)| *id == view)?
                .1
                .upgrade()
        })
        .ok()
        .flatten()
}

extern "C" fn accepts(_: Id, _: Sel) -> ObjBool {
    YES
}
extern "C" fn has_marked(view: Id, _: Sel) -> ObjBool {
    objc_bool(client(view).is_some_and(|c| c.marked.get().len != 0))
}
extern "C" fn marked(view: Id, _: Sel) -> Range {
    client(view)
        .map(|c| c.marked.get())
        .filter(|r| r.len != 0)
        .unwrap_or(NONE)
}
extern "C" fn selection(view: Id, _: Sel) -> Range {
    client(view).map_or(NONE, |c| c.selection.get())
}
extern "C" fn attributes(_: Id, _: Sel) -> Id {
    send!(get(c"NSArray"),c"array";Id)
}
extern "C" fn character(_: Id, _: Sel, _: Point) -> usize {
    NONE.start
}
extern "C" fn substring(view: Id, _: Sel, requested: Range, actual: *mut Range) -> Id {
    let Some(c) = client(view) else { return NIL };
    let Ok(held) = c.marked_text.try_borrow() else {
        return NIL;
    };
    let Some(text) = held.as_ref() else {
        return NIL;
    };
    let count = c.marked.get().len;
    if requested.start >= count {
        return NIL;
    }
    let range = Range {
        start: requested.start,
        len: requested.len.min(count - requested.start),
    };
    let sub = send!(text.0,c"substringWithRange:",Range=>range;Id);
    if sub == NIL {
        return NIL;
    }
    if !actual.is_null() {
        // SAFETY: AppKit supplies optional writable NSRange storage.
        unsafe { actual.write(range) }
    }
    let result = send!(alloc(c"NSAttributedString"),c"initWithString:",Id=>sub;Id);
    send!(result,c"autorelease";Id)
}
extern "C" fn edit(view: Id, action: Sel, _: Id) {
    use crate::EditCommand;
    if let Some(c) = client(view)
        && let Ok(mut input) = c.input.try_borrow_mut()
        && input.ime.is_some()
    {
        let command = if action == sel(c"copy:") {
            EditCommand::Copy
        } else if action == sel(c"cut:") {
            EditCommand::Cut
        } else if action == sel(c"paste:") {
            EditCommand::Paste
        } else {
            EditCommand::SelectAll
        };
        input.queue(InputEvent::Edit(command));
    }
}
extern "C" fn command(_: Id, _: Sel, _: Sel) {}
extern "C" fn unmark(view: Id, _: Sel) {
    if let Some(c) = client(view)
        && c.marked.take().len != 0
    {
        c.selection.set(Range::default());
        c.marked_text.take();
        if let Ok(mut input) = c.input.try_borrow_mut() {
            input.preedit("", None);
        }
    }
}
fn plain(value: Id) -> Id {
    if responds(value, c"string") {
        send!(value,c"string";Id)
    } else {
        value
    }
}
extern "C" fn insert(view: Id, selector: Sel, value: Id, _: Range) {
    unmark(view, selector);
    if let Some(c) = client(view)
        && let Ok(mut input) = c.input.try_borrow_mut()
    {
        with_text(plain(value), |s| input.commit_text(s));
    }
}
extern "C" fn set_marked(view: Id, _: Sel, value: Id, selected: Range, _: Range) {
    if let Some(c) = client(view)
        && let Ok(mut input) = c.input.try_borrow_mut()
    {
        let value = plain(value);
        c.marked_text
            .replace(Owned::new(send!(value,c"copy";Id)).ok());
        with_text(value, |text| {
            let range = utf16_byte(text, selected.start).zip(
                selected
                    .start
                    .checked_add(selected.len)
                    .and_then(|end| utf16_byte(text, end)),
            );
            c.marked.set(Range {
                start: 0,
                len: text.encode_utf16().count(),
            });
            c.selection.set(selected);
            input.preedit(text, range.map(|(a, b)| [a, b]));
        });
    }
}
extern "C" fn first_rect(view: Id, _: Sel, range: Range, actual: *mut Range) -> Rect {
    let Some(c) = client(view) else {
        return Rect::default();
    };
    let Some([x, y, w, h]) = c.input.try_borrow().ok().and_then(|i| i.ime) else {
        return Rect::default();
    };
    if !actual.is_null() {
        // SAFETY: NSTextInputClient supplies optional writable range storage.
        unsafe { actual.write(range) }
    }
    let window = send!(view,c"window";Id);
    if window == NIL {
        return Rect::default();
    }
    let scale = if responds(window, c"backingScaleFactor") {
        send!(window,c"backingScaleFactor";f64).max(1.)
    } else {
        1.
    };
    let point = Point {
        x: f64::from(x) / scale,
        y: rect(view, c"bounds").size.height - f64::from(y + h) / scale,
    };
    let r = Rect {
        origin: point,
        size: Size {
            width: f64::from(w) / scale,
            height: f64::from(h) / scale,
        },
    };
    screen_rect(window, r)
}

pub(super) fn view_class() -> DrawResult<Id> {
    let name = c"RiscoInputView";
    let known = get(name);
    if known != NIL {
        return Ok(known);
    }
    // SAFETY: AppKit windows are created on the main thread. Every IMP
    // is an extern C function with the encoded 64-bit AppKit signature.
    unsafe {
        let cls = objc_allocateClassPair(class(c"NSImageView"), name.as_ptr(), 0);
        if cls.0.is_null() {
            return Err(Error::InvalidWindow);
        }
        for (selector, imp, encoding) in [
            (
                c"acceptsFirstResponder",
                accepts as *const (),
                bool_signature(),
            ),
            (
                c"insertText:replacementRange:",
                insert as *const (),
                c"v@:@{_NSRange=QQ}",
            ),
            (
                c"setMarkedText:selectedRange:replacementRange:",
                set_marked as *const (),
                c"v@:@{_NSRange=QQ}{_NSRange=QQ}",
            ),
            (c"unmarkText", unmark as *const (), c"v@:"),
            (c"hasMarkedText", has_marked as *const (), bool_signature()),
            (c"markedRange", marked as *const (), c"{_NSRange=QQ}@:"),
            (c"selectedRange", selection as *const (), c"{_NSRange=QQ}@:"),
            (
                c"validAttributesForMarkedText",
                attributes as *const (),
                c"@@:",
            ),
            (
                c"characterIndexForPoint:",
                character as *const (),
                c"Q@:{CGPoint=dd}",
            ),
            (
                c"attributedSubstringForProposedRange:actualRange:",
                substring as *const (),
                c"@@:{_NSRange=QQ}^{_NSRange=QQ}",
            ),
            (
                c"firstRectForCharacterRange:actualRange:",
                first_rect as *const (),
                c"{CGRect={CGPoint=dd}{CGSize=dd}}@:{_NSRange=QQ}^{_NSRange=QQ}",
            ),
            (c"doCommandBySelector:", command as *const (), c"v@::"),
            (c"cut:", edit as *const (), c"v@:@"),
            (c"copy:", edit as *const (), c"v@:@"),
            (c"paste:", edit as *const (), c"v@:@"),
            (c"selectAll:", edit as *const (), c"v@:@"),
        ] {
            if class_addMethod(cls, sel(selector), imp.cast(), encoding.as_ptr()) == NO {
                return Err(Error::InvalidWindow);
            }
        }
        unsafe extern "C" {
            fn objc_getProtocol(name: *const c_char) -> Id;
            fn class_addProtocol(cls: Class, protocol: Id) -> ObjBool;
        }
        let protocol = objc_getProtocol(c"NSTextInputClient".as_ptr());
        if protocol != NIL {
            class_addProtocol(cls, protocol);
        }
        objc_registerClassPair(cls);
        Ok(Id(cls.0))
    }
}
impl Connection {
    pub fn set_ime_cursor(&self, rect: Option<[i32; 4]>) -> DrawResult {
        let _pool = Pool::new();
        let view = self.view.0;
        if self.state.input.borrow().ime == rect {
            return Ok(());
        }
        if rect.is_none() {
            unmark(view, sel(c"unmarkText"));
        }
        self.state.input.borrow_mut().ime = rect;
        if rect.is_some() {
            send!(self.window.0,c"makeFirstResponder:",Id=>view;ObjBool);
        }
        let ctx = send!(view,c"inputContext";Id);
        if rect.is_some() {
            send!(ctx, c"invalidateCharacterCoordinates");
        } else {
            send!(ctx, c"discardMarkedText");
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn portuguese_mark_and_commit_use_the_same_client() {
        let _pool = Pool::new();
        let view = Owned::new(send!(alloc(c"NSObject"),c"init";Id)).unwrap();
        let client = Rc::new(Client::default());
        client.input.borrow_mut().ime = Some([0, 0, 1, 16]);
        attach(view.0, &client);
        set_marked(
            view.0,
            sel(c"setMarkedText:selectedRange:replacementRange:"),
            string(c"ã"),
            Range { start: 0, len: 1 },
            NONE,
        );
        insert(
            view.0,
            sel(c"insertText:replacementRange:"),
            string(c"ação"),
            NONE,
        );
        detach(view.0);
        let mut out = [InputEvent::Reset; 5];
        let n = client.input.borrow_mut().drain_into(&mut out);
        assert_eq!(n, 3);
        assert!(matches!(
            out[0],
            InputEvent::TextPreedit {
                selection: Some([0, 2]),
                ..
            }
        ));
        assert!(matches!(out[1],InputEvent::TextPreedit{text,..} if text.as_str().is_empty()));
        assert!(matches!(out[2],InputEvent::TextCommit{text} if text.as_str()=="ação"));
    }
}
