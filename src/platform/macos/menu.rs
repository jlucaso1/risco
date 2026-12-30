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

// Scoped window sessions unwind in reverse order. The class action stores
// only native identities, never references to a caller's stack.
thread_local! {
    static WINDOWS: RefCell<Vec<(Id, bool)>> = const { RefCell::new(Vec::new()) };
}

pub(super) struct Window(usize);

impl Window {
    pub fn attach(window: Id) -> DrawResult<Self> {
        WINDOWS.with_borrow_mut(|windows| {
            windows.try_reserve(1).map_err(|_| Error::OutOfMemory)?;
            let slot = Self(windows.len());
            windows.push((window, false));
            Ok(slot)
        })
    }

    pub fn take_close(&self) -> bool {
        WINDOWS.with_borrow_mut(|windows| std::mem::take(&mut windows[self.0].1))
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        WINDOWS.with_borrow_mut(|windows| {
            windows.pop();
            debug_assert_eq!(windows.len(), self.0);
        });
    }
}

pub(super) extern "C" fn request_close(_: Id, _: Sel, _: Id) {
    let app = send!(get(c"NSApplication"),c"sharedApplication";Id);
    let key = send!(app,c"keyWindow";Id);
    WINDOWS.with_borrow_mut(|windows| {
        let target = if key == NIL {
            // A minimized application can have no key window.
            windows.last_mut()
        } else {
            windows.iter_mut().rev().find(|(id, _)| *id == key)
        };
        if let Some((_, pending)) = target {
            *pending = true;
        }
    });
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
