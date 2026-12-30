//! A bounded cross-platform smoke test. Run only on an isolated desktop.
//! The clipboard check replaces that desktop's current selection.
use risco::{DrawResult, Image, with_cpu_window};

fn main() -> DrawResult {
    if std::env::var_os("RISCO_ISOLATED_DESKTOP").is_none() {
        eprintln!("Set RISCO_ISOLATED_DESKTOP on a disposable desktop.");
        std::process::exit(2);
    }
    with_cpu_window(c"Desktop integration", [320, 200], |window| {
        window.poll()?;
        let text = "Ação, pão e coração 🦀";
        window.set_clipboard_text(text)?;
        let mut copy = String::new();
        assert!(window.clipboard_text(&mut copy)?);
        assert_eq!(copy, text);
        let image = Image::new(
            2,
            2,
            &[
                1, 2, 3, 255, 31, 11, 223, 255, 12, 29, 255, 255, 99, 1, 0, 255,
            ],
        )?;
        window.set_clipboard_image(&image)?;
        let read = window.clipboard_image()?.expect("image selection");
        assert_eq!([read.width(), read.height()], [2, 2]);
        assert_eq!(read.pixels(), image.pixels());
        println!("clipboard text and image round trip passed");
        Ok(())
    })
}
