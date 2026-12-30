use crate::{Control, DrawResult, Frame, Pacing, Scene, WindowOptions};
use std::{ffi::CStr, time::Instant};

pub(super) fn run(
    title: &CStr,
    size: [u16; 2],
    mut paint: impl FnMut(Frame<'_>, &mut Scene) -> DrawResult<Control>,
) -> DrawResult {
    let Some(count) = std::env::var("RISCO_SMOKE_FRAMES")
        .ok()
        .and_then(|s| s.parse::<u32>().ok())
        .filter(|n| *n > 0)
    else {
        return super::run_with_options(WindowOptions::new(title, size), paint);
    };
    #[cfg(all(
        risco_smoke,
        target_os = "macos",
        feature = "metal",
        all(feature = "soft", feature = "mesh3d", feature = "font-atlas")
    ))]
    if std::env::var_os("RISCO_COMPARE_PIXELS").is_some() {
        super::check_pixels::verify()?;
    }
    #[cfg(all(
        target_os = "macos",
        feature = "ime",
        any(not(feature = "metal"), feature = "soft-present")
    ))]
    if std::env::var_os("RISCO_VERIFY_WINDOW").is_some() {
        super::macos::check_window::verify()?;
    }
    let mut options = WindowOptions::new(title, size);
    if std::env::var_os("RISCO_UNLOCKED").is_some() {
        options.pacing = Pacing::Unlocked;
    }
    let start = Instant::now();
    let mut first = None;
    let mut presented = 0;
    let mut report = None;
    super::run_with_options(options, |frame, scene| {
        let first = first.get_or_insert_with(Instant::now);
        if presented == count {
            report = Some(format!(
                "smoke ok frames={presented} renderer={:?} pixels={:?} startup_ms={:.2} fps={:.2}",
                frame.renderer,
                frame.size,
                first.duration_since(start).as_secs_f64() * 1000.,
                f64::from(count) / first.elapsed().as_secs_f64()
            ));
            return Ok(Control::Exit);
        }
        paint(frame, scene)?;
        presented += 1;
        Ok(Control::Animate)
    })?;
    let message = report.ok_or(crate::Error::Disconnected)?;
    println!("{message}");
    Ok(())
}
