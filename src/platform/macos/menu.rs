use super::*;

fn submenu(main: Id, title: &CStr) -> DrawResult<Owned> {
    let name = string(title);
    let item = Owned::new(send!(alloc(c"NSMenuItem"),c"init";Id))?;
    let menu = Owned::new(send!(alloc(c"NSMenu"),c"initWithTitle:",Id=>name;Id))?;
    send!(item.0,c"setSubmenu:",Id=>menu.0);
    send!(main,c"addItem:",Id=>item.0);
    Ok(menu)
}
fn command(menu: Id, title: &CStr, action: &CStr, key: &CStr) -> Id {
    send!(menu,c"addItemWithTitle:action:keyEquivalent:",Id=>string(title),Sel=>sel(action),Id=>string(key);Id)
}
// A minimized window may have no key responder. The class action belongs
// to the main thread's event loop and never borrows a window across callbacks.
thread_local! {
    static CLOSE: Cell<bool> = const { Cell::new(false) };
}

pub(super) extern "C" fn request_close(_: Id, _: Sel, _: Id) {
    CLOSE.set(true);
}

pub(super) fn take_close() -> bool {
    CLOSE.replace(false)
}

pub(super) const CLOSE_ACTION: &CStr = c"riscoRequestClose:";

pub(super) fn install(app: Id, target: Id) -> DrawResult {
    let existing = send!(app,c"mainMenu";Id);
    if existing != NIL && (yes(app, c"isRunning") || send!(existing,c"numberOfItems";isize) > 0) {
        return Ok(());
    }
    let main = Owned::new(send!(alloc(c"NSMenu"),c"initWithTitle:",Id=>string(c"");Id))?;
    let application = submenu(main.0, c"Application")?;
    let hide = command(application.0, c"Hide", c"hide:", c"h");
    send!(hide,c"setTarget:",Id=>app);
    let quit = command(application.0, c"Quit", CLOSE_ACTION, c"q");
    send!(quit,c"setTarget:",Id=>target);
    #[cfg(feature = "ime")]
    {
        let edit = submenu(main.0, c"Edit")?;
        for (title, action, key) in [
            (c"Cut", c"cut:", c"x"),
            (c"Copy", c"copy:", c"c"),
            (c"Paste", c"paste:", c"v"),
            (c"Select All", c"selectAll:", c"a"),
        ] {
            command(edit.0, title, action, key);
        }
    }
    let window = submenu(main.0, c"Window")?;
    let close = command(window.0, c"Close", CLOSE_ACTION, c"w");
    send!(close,c"setTarget:",Id=>target);
    command(window.0, c"Minimize", c"performMiniaturize:", c"m");
    command(window.0, c"Zoom", c"performZoom:", c"");
    let fullscreen = command(window.0, c"Enter Full Screen", c"toggleFullScreen:", c"f");
    send!(fullscreen,c"setKeyEquivalentModifierMask:",usize=>(1<<20)|(1<<18));
    send!(app,c"setMainMenu:",Id=>main.0);
    send!(app,c"setWindowsMenu:",Id=>window.0);
    Ok(())
}
