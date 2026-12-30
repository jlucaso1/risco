//! A bounded cross-platform smoke test. Run only on an isolated desktop.
//! The clipboard check replaces that desktop's current selection.
use risco::{Decorations, DrawResult, Image, WindowOptions, with_cpu_window_options};

fn main() -> DrawResult {
    if std::env::var_os("RISCO_ISOLATED_DESKTOP").is_none() {
        eprintln!("Set RISCO_ISOLATED_DESKTOP on a disposable desktop.");
        std::process::exit(2);
    }
    let mut options = WindowOptions::new(c"Desktop integration", [320, 200]);
    options.decorations = Decorations::ClientSide;
    options.resizable = false;
    with_cpu_window_options(options, |window| {
        window.poll()?;
        window.set_title(c"Desktop checks")?;
        #[cfg(feature = "ime")]
        {
            window.set_ime_cursor(Some([12, 12, 1, 18]))?;
            window.set_ime_cursor(None)?;
        }
        #[cfg(feature = "wake")]
        {
            let signal = window.redraw_handle()?;
            std::thread::spawn(move || signal.request_redraw())
                .join()
                .unwrap()?;
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
            assert!(matches!(
                window.wait_until(deadline)?,
                risco::Event::Redraw { .. }
            ));
        }
        window.present_pixels(&[0; 4], 1, 1)?;
        let [width, height] = window.size().map(|v| v as u32);
        window.present_pixels(
            &vec![255; width as usize * height as usize * 4],
            width,
            height,
        )?;
        if let Some(mut frame) = window.begin_cpu_frame(width, height)? {
            assert_eq!(frame.stride(), width as usize * 4);
            frame.pixels().fill(0);
            assert!(window.begin_cpu_frame(width, height).is_err());
            drop(frame);
            let mut replacement = window.begin_cpu_frame(width, height)?.unwrap();
            replacement.pixels().fill(255);
            replacement.present()?;
        }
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
