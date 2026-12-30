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
pub(super) fn install(app: Id) -> DrawResult {
    if send!(app,c"mainMenu";Id) != NIL {
        return Ok(());
    }
    let main = Owned::new(send!(alloc(c"NSMenu"),c"initWithTitle:",Id=>string(c"");Id))?;
    let application = submenu(main.0, c"Application")?;
    // Return control to the window owner instead of terminating the process
    // from inside AppKit and skipping Rust destructors.
    command(application.0, c"Quit", c"performClose:", c"q");
    #[cfg(feature = "clipboard")]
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
    command(window.0, c"Close", c"performClose:", c"w");
    command(window.0, c"Minimize", c"performMiniaturize:", c"m");
    command(window.0, c"Zoom", c"performZoom:", c"");
    let fullscreen = command(window.0, c"Enter Full Screen", c"toggleFullScreen:", c"f");
    send!(fullscreen,c"setKeyEquivalentModifierMask:",usize=>(1<<20)|(1<<18));
    send!(app,c"setWindowsMenu:",Id=>window.0);
    send!(app,c"setMainMenu:",Id=>main.0);
    Ok(())
}
