#[path = "sunward/art.rs"]
mod art;
#[path = "sunward/replay.rs"]
mod replay;
#[path = "sunward/session.rs"]
mod session;
#[path = "sunward/sim.rs"]
mod sim;
#[path = "sunward/ui.rs"]
mod ui;

#[path = "../bench/profile.rs"]
mod profile;

use risco::{DrawResult, with_window};
use session::{LAYERS, Painter, Session};

fn main() -> DrawResult {
    let complete =
        with_window::<LAYERS, _>(c"Sunward | Risco", [1152, 720], |window, renderer| {
            let mut painter = Painter::new()?;
            replay::replay(window, renderer, &mut painter)
        })?;
    if !complete {
        eprintln!("sunward replay incomplete");
        std::process::exit(1);
    }
    Ok(())
}
