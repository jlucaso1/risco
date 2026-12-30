# Risco

![Budgets](https://img.shields.io/endpoint?url=https%3A%2F%2Fraw.githubusercontent.com%2Fjlucaso1%2Frisco%2Fmain%2Fbench%2Fbudget-badge.json)

Risco is a portable Rust library for 2D and 3D drawing. Build a scene from
triangle batches, draw into memory or present it in a native window. The
crate has no third-party Rust dependencies.

## Start with a window

Use the [pinned Rust toolchain](rust-toolchain.toml). From this checkout,
run `cargo run --release --example panel` to open a small interactive window.

```rust,no_run
use risco::{Control, DrawResult, Rect, run};

fn main() -> DrawResult {
    run(c"Rectangle", [420, 240], |frame, scene| {
        let [w, h] = frame.size;
        scene.clear = [9, 16, 33, 255];
        let bounds = Rect::new(w / 2. - 40., h / 2. - 20., 80., 40.);
        scene.canvas().rect(bounds, [87, 248, 206, 255])?;
        Ok(Control::Wait)
    })
}
```

Coordinates are backing pixels, with the origin at the top left. Colors
are straight RGBA bytes. Return `Control::Animate` to request another
frame, `Wait` to sleep until something changes, `Skip` to keep the last
frame or `Exit` to close.

## Choose a target

| Target | Default window | Useful options |
|---|---|---|
| Linux | Wayland and Vulkan | `soft-present` for CPU pixels |
| Windows | Win32 and Vulkan | `soft-present` for CPU pixels |
| macOS 12+ | AppKit and a CPU bitmap | `metal` for GPU drawing, `soft` for CPU depth and textures |
| Headless | Disable default features | `drawing` for geometry or `cpu` for software rendering |

The default features are `std` and `window`. Linux and Windows require
the system Vulkan loader for windowed builds. On macOS, open the window
on the main thread. The [platform guide](docs/platforms.md) covers native
libraries, feature presets, external hosts and packaging.

## Examples

| Task | Source | Extra features |
|---|---|---|
| Handle pointer and keyboard input | [Editor](examples/editor.rs) | `input` |
| Edit text with a composition preview | [Composition](examples/composition.rs) | `ime,clipboard` |
| Animate a retained 3D scene | [Prism](examples/prism.rs) | On macOS, `metal` or `soft` |
| Draw into caller-owned memory | [Surface](examples/surface.rs) | None |
| Use the clipboard and wake a window | [External](examples/external.rs) | `clipboard,wake` |
| Build a game | [Sunward](docs/sunward.md) | `app` and a suitable renderer |

## Guides

- [Drawing, images, layers and CPU memory](docs/drawing.md)
- [Window control, events, IME, gestures and clipboard](docs/windows.md)
- [Text, font providers and atlases](docs/text.md)
- [Testing, benchmarks and size budgets](docs/testing.md)

[MIT license](./LICENSE)
