use super::*;

const TIMEOUT: Duration = Duration::from_secs(3);

pub fn verify() -> DrawResult {
    // Hide last. Restoring a window need not bring the process to the foreground.
    for (key, decorations, minimize) in [
        ("w", Decorations::ServerSide, true),
        ("q", Decorations::ServerSide, true),
        ("q", Decorations::ServerSide, false),
        ("w", Decorations::ClientSide, false),
    ] {
        let mut options = WindowOptions::new(c"AppKit checks", [160, 100]);
        options.decorations = decorations;
        Connection::with_window_options(&options, |window| {
            wait_for_focus(window)?;
            let now = Instant::now();
            window.request_frame()?;
            let due = window.next.get().unwrap();
            assert!(due > now);
            assert!(matches!(window.wait_until(due)?, Event::Redraw { .. }));
            if minimize {
                window.minimize()?;
                wait_for(window, "minimization", || {
                    yes(window.window.0, c"isMiniaturized") && window.status.get().is_suspended()
                })?;
                invoke(window.app, key);
                assert!(matches!(window.poll()?, Event::Close));
                return Ok(());
            }
            #[cfg(feature = "metal")]
            check_deferred_submission(window)?;
            window.set_ime_cursor(Some([12, 12, 1, 16]))?;
            assert!(
                send!(window.window.0,c"firstResponder";Id) == window.view.0,
                "the IME view did not become first responder"
            );
            invoke(window.app, "a");
            let mut events = [InputEvent::Reset; 32];
            assert!(
                window
                    .drain_input(&mut events)
                    .iter()
                    .any(|event| matches!(event, InputEvent::Edit(crate::EditCommand::SelectAll)))
            );
            if decorations == Decorations::ClientSide {
                check_restore(window)?;
            }
            check_scaling(window)?;
            if decorations == Decorations::ServerSide {
                check_nested_window(window)?;
                window.set_decorations(Decorations::ClientSide)?;
            }
            invoke(window.app, key);
            assert!(matches!(window.poll()?, Event::Close));
            Ok(())
        })?;
    }
    println!("AppKit scaling, visibility and menu checks passed");
    Ok(())
}

fn wait_for_focus(window: &Connection) -> DrawResult {
    wait_for(window, "initial focus", || {
        window.status.get().is_activated() && send!(window.app,c"keyWindow";Id) == window.window.0
    })
}

fn check_nested_window(outer: &Connection) -> DrawResult {
    let options = WindowOptions::new(c"Nested window", [160, 100]);
    let closed = Connection::with_window_options(&options, |inner| {
        wait_for_focus(inner)?;
        assert!(outer.route(inner.window.0, |owner| std::ptr::eq(owner, inner)));
        assert!(inner.route(outer.window.0, |owner| std::ptr::eq(owner, outer)));
        assert!(!outer.route(NIL, |_| panic!("windowless event reached a session")));
        invoke(inner.app, "w");
        assert!(!matches!(outer.poll()?, Event::Close));
        assert!(matches!(inner.poll()?, Event::Close));
        Ok(inner.window.0)
    })?;
    assert!(!outer.route(closed, |_| panic!("closed session retained")));
    Ok(())
}

fn check_restore(window: &Connection) -> DrawResult {
    invoke(window.app, "h");
    wait_for(window, "application hiding", || {
        yes(window.app, c"isHidden") && window.status.get().is_suspended()
    })?;
    assert!(
        matches!(window.poll()?, Event::Idle),
        "hidden window did not stay idle"
    );

    // Run the restore while the event pump is waiting, with no input to wake it.
    send!(window.app,c"performSelector:withObject:afterDelay:",
        Sel=>sel(c"unhideWithoutActivation"),Id=>NIL,f64=>0.);
    let event = window.wait_until(Instant::now() + TIMEOUT)?;
    assert!(
        matches!(event, Event::Redraw { size, .. } if size == window.size()),
        "expected redraw after restore, got {event:?}, hidden={}, visible={}, minimized={}, suspended={}",
        yes(window.app, c"isHidden"),
        yes(window.window.0, c"isVisible"),
        yes(window.window.0, c"isMiniaturized"),
        window.status.get().is_suspended()
    );
    assert!(!yes(window.app, c"isHidden"));
    assert!(yes(window.window.0, c"isVisible"));
    assert!(!window.status.get().is_suspended());
    Ok(())
}

// AppKit can finish activation after makeKeyAndOrderFront: returns.
// Dispatch events until the requested state is observable on this window.
fn wait_for(window: &Connection, state: &str, ready: impl Fn() -> bool) -> DrawResult {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        window.refresh()?;
        assert!(!window.state.close.get(), "window closed during {state}");
        if ready() {
            return Ok(());
        }
        assert!(Instant::now() < deadline, "timed out waiting for {state}");
        window.wait_until(deadline)?;
    }
}

fn invoke(app: Id, key: &str) {
    let main = send!(app,c"mainMenu";Id);
    for i in 0..send!(main,c"numberOfItems";isize) {
        let item = send!(main,c"itemAtIndex:",isize=>i;Id);
        let menu = send!(item,c"submenu";Id);
        for j in 0..send!(menu,c"numberOfItems";isize) {
            let entry = send!(menu,c"itemAtIndex:",isize=>j;Id);
            if send!(entry,c"keyEquivalentModifierMask";usize) == 1 << 20
                && with_text(send!(entry,c"keyEquivalent";Id), |s| s == key) == Some(true)
            {
                let action = send!(entry,c"action";Sel);
                let target = send!(entry,c"target";Id);
                assert!(
                    send!(app,c"sendAction:to:from:",Sel=>action,Id=>target,Id=>entry;ObjBool)
                        != NO,
                    "AppKit rejected Command+{key}, active={}, key window={}, explicit target={}",
                    yes(app, c"isActive"),
                    send!(app,c"keyWindow";Id) != NIL,
                    target != NIL
                );
                return;
            }
        }
    }
    let menu = send!(main,c"description";Id);
    with_text(menu, |description| eprintln!("{description}"));
    panic!("missing Command+{key}");
}

fn check_scaling(window: &Connection) -> DrawResult {
    let [w, h] = window.logical_size().map(|n| n as u32 * 2);
    let mut bitmap = Bitmap::new([w, h])?;
    // A centered crop loses both white margins on a 1x or 2x screen.
    for row in bitmap.bytes()?.chunks_exact_mut(w as usize * 4) {
        for (x, pixel) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let white = x < w as usize / 4 || x >= w as usize * 3 / 4;
            *pixel = if white { [255; 4] } else { [0, 0, 0, 255] };
        }
    }
    window.display(&bitmap);
    let view = window.view.0;
    let bounds = rect(view, c"bounds");
    let rep = send!(view,c"bitmapImageRepForCachingDisplayInRect:",Rect=>bounds;Id);
    assert!(rep != NIL);
    send!(view,c"cacheDisplayInRect:toBitmapImageRep:",Rect=>bounds,Id=>rep);
    let width = send!(rep,c"pixelsWide";isize);
    let y = send!(rep,c"pixelsHigh";isize) / 2;
    let space = send!(get(c"NSColorSpace"),c"sRGBColorSpace";Id);
    for (x, white) in [(width / 8, true), (width / 2, false), (width * 7 / 8, true)] {
        let color = send!(rep,c"colorAtX:y:",isize=>x,isize=>y;Id);
        let rgb = send!(color,c"colorUsingColorSpace:",Id=>space;Id);
        assert!(rgb != NIL);
        assert_eq!(send!(rgb,c"redComponent";f64) > 0.5, white, "pixel {x}");
    }
    Ok(())
}

#[cfg(feature = "metal")]
fn check_deferred_submission(window: &Connection) -> DrawResult {
    let mut attempts = 0;
    window.state.space.set(true);
    assert!(window.submit_scene(|| {
        attempts += 1;
        Ok(if attempts < 3 {
            window.defer_frame()
        } else {
            Submission::Submitted
        })
    })?);
    assert_eq!(attempts, 3);
    assert!(matches!(
        window.poll()?,
        Event::Redraw {
            space_pressed: true,
            ..
        }
    ));
    Ok(())
}
