#![cfg_attr(windows, windows_subsystem = "windows")]

mod editor;
mod file;
mod layout;
mod model;
mod render;
mod ui;

use editor::Editor;
use model::{Document, Kind, Node, Sides, Vec2, Xform, demo_document};
use render::{LAYERS, Painter};
use risco::{
    BitmapFont, DrawResult, Error, Event, Glyph, INPUT_QUEUE_CAPACITY, Image, InputEvent, Texture,
    Window, with_window,
};

/// Buffer pixels per logical unit, sanitized: a non-finite or
/// non-positive report means scale 1, never a collapsed layout.
fn sane_scale(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0. {
        scale
    } else {
        1.
    }
}

/// Convert one platform event from buffer pixels to the logical
/// units the editor lays out and hit-tests in. Pointer positions
/// and scroll deltas arrive in buffer pixels; dividing by the
/// same scale the renderer multiplies vertices by keeps the
/// pointer over the pixel it visually covers at any DPI.
fn logical_event(event: InputEvent, scale: f32) -> InputEvent {
    match event {
        InputEvent::PointerEnter { position } => InputEvent::PointerEnter {
            position: [position[0] / scale, position[1] / scale],
        },
        InputEvent::PointerMotion { position } => InputEvent::PointerMotion {
            position: [position[0] / scale, position[1] / scale],
        },
        InputEvent::PointerAxis { axis, value } => InputEvent::PointerAxis {
            axis,
            value: value / scale,
        },
        other => other,
    }
}
#[cfg(all(feature = "soft", feature = "soft-present"))]
use risco::{Offscreen, SoftState, SurfaceMut, with_cpu_window};

const PPM: &[u8] = include_bytes!("../vkcube-lunarg.ppm");
const USAGE: &str = "Usage: atelier [--soft] [--stress <count>] [--frames <count>] [--width <px>] [--height <px>] [--export-svg <path>] [file]\n\
                     \n\
                     Opens the vector editor demo, or the given .atelier document. Ctrl+S saves, Ctrl+O\n\
                     reopens, Ctrl+E exports SVG next to the document. --soft presents through the CPU\n\
                     rasterizer when built with the soft and soft-present features. --stress replaces the\n\
                     demo with a deterministic grid of shapes. --frames exits after that many presented\n\
                     frames and prints frame stats. --export-svg writes the document as SVG and exits.";

#[derive(Clone, Debug, PartialEq)]
struct Options {
    size: [u16; 2],
    soft: bool,
    stress: Option<usize>,
    frames: Option<u32>,
    file: Option<std::path::PathBuf>,
    export_svg: Option<std::path::PathBuf>,
}

fn parse_args(args: impl Iterator<Item = String>) -> Result<Options, String> {
    let mut options = Options {
        size: [1280, 800],
        soft: false,
        stress: None,
        frames: None,
        file: None,
        export_svg: None,
    };
    let mut args = args;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--soft" => options.soft = true,
            "--export-svg" => {
                let text = args.next().ok_or_else(|| USAGE.to_string())?;
                options.export_svg = Some(std::path::PathBuf::from(text));
            }
            "--stress" | "--frames" | "--width" | "--height" => {
                let text = args.next().ok_or_else(|| USAGE.to_string())?;
                let parsed: u32 = text.parse().map_err(|_| USAGE.to_string())?;
                match arg.as_str() {
                    "--stress" => options.stress = Some(parsed as usize),
                    "--frames" => options.frames = Some(parsed),
                    "--width" => {
                        options.size[0] = u16::try_from(parsed).map_err(|_| USAGE.to_string())?
                    }
                    _ => options.size[1] = u16::try_from(parsed).map_err(|_| USAGE.to_string())?,
                }
            }
            _ if !arg.starts_with('-') && options.file.is_none() => {
                options.file = Some(std::path::PathBuf::from(arg));
            }
            _ => return Err(USAGE.to_string()),
        }
    }
    if options.size[0] == 0 || options.size[1] == 0 {
        return Err(USAGE.to_string());
    }
    Ok(options)
}

/// Parse the embedded P6 PPM the same way vkcube loads its texture. No
/// other image decoder ships with the example.
fn lunarg_image() -> DrawResult<Image> {
    let bad = || Error::InvalidImage;
    let mut rest = PPM.strip_prefix(b"P6").ok_or_else(bad)?;
    let number = |rest: &mut &[u8]| -> Result<u32, Error> {
        let start = rest
            .iter()
            .position(|b| !b.is_ascii_whitespace())
            .ok_or_else(bad)?;
        *rest = &rest[start..];
        let end = rest
            .iter()
            .position(|b| b.is_ascii_whitespace())
            .unwrap_or(rest.len());
        let text = std::str::from_utf8(&rest[..end]).map_err(|_| bad())?;
        let value: u32 = text.parse().map_err(|_| bad())?;
        *rest = &rest[end..];
        Ok(value)
    };
    let width = number(&mut rest)?;
    let height = number(&mut rest)?;
    if number(&mut rest)? != 255 {
        return Err(bad());
    }
    let raster = match rest.first() {
        Some(b) if b.is_ascii_whitespace() => &rest[1..],
        _ => return Err(bad()),
    };
    let texels = (width as usize)
        .checked_mul(height as usize)
        .ok_or_else(bad)?;
    let bytes = texels.checked_mul(3).ok_or_else(bad)?;
    if raster.len() < bytes {
        return Err(bad());
    }
    let mut pixels = Vec::with_capacity(texels.checked_mul(4).ok_or_else(bad)?);
    for texel in raster[..bytes].as_chunks::<3>().0 {
        pixels.extend_from_slice(texel);
        pixels.push(255);
    }
    Image::from_vec(width, height, pixels)
}

fn stress_document(count: usize) -> Document {
    let mut doc = Document::empty("stress");
    doc.nodes.reserve(count);
    let side = (count as f32).sqrt().ceil().max(1.) as usize;
    let mut state = 0x2545_f491_4f6c_dd1du64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for i in 0..count {
        let col = (i % side) as f32;
        let row = (i / side) as f32;
        let jitter_x = (next() % 40) as f32;
        let jitter_y = (next() % 40) as f32;
        let size = 24. + (next() % 56) as f32;
        let kind = match i % 3 {
            0 => Kind::Rect,
            1 => Kind::Ellipse,
            _ => Kind::Polygon {
                sides: Sides::new(6),
            },
        };
        let id = doc.mint().expect("stress ids fit u32");
        let mut node = Node::new(
            id,
            "stress",
            kind,
            Xform::new(
                Vec2::new(col * 100. + jitter_x, row * 100. + jitter_y),
                Vec2::new(size, size * 0.8),
            ),
        );
        node.fill = Some(editor::PALETTE[(next() % 6) as usize]);
        doc.nodes.push(node);
    }
    doc.touch();
    doc
}

fn initial_document(options: &Options) -> Result<Document, String> {
    if let Some(count) = options.stress {
        return Ok(stress_document(count));
    }
    match &options.file {
        Some(path) => {
            let text = std::fs::read_to_string(path)
                .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
            file::parse(&text).map_err(|error| format!("{}: {error}", path.display()))
        }
        None => Ok(demo_document()),
    }
}

fn initial_editor(options: &Options) -> Result<Editor, String> {
    let mut editor = Editor::new(initial_document(options)?);
    editor.doc_path = options.file.clone();
    Ok(editor)
}

/// Shared play loop for both presentation routes. The presenter owns
/// the route specific texture slot, so one painter and one editor feed
/// Vulkan and the CPU rasterizer with the same batches.
fn play<P>(
    window: &mut Window<'_>,
    mut present: P,
    mut editor: Editor,
    font: BitmapFont<'static>,
    options: Options,
) -> DrawResult<()>
where
    P: FnMut(
        &mut Window<'_>,
        &mut Painter,
        &mut Editor,
        [f32; 2],
        f32,
        BitmapFont<'static>,
    ) -> DrawResult<()>,
{
    // Escape cancels drags and text editing in the editor; the
    // native close-on-Escape policy must not preempt it on either
    // presentation route.
    window.set_close_on_escape(false);
    let mut painter = Painter::new(lunarg_image()?);
    let mut events = [InputEvent::Reset; INPUT_QUEUE_CAPACITY];
    let mut presented = 0u32;
    let mut last_cursor = risco::CursorShape::Default;
    while let Event::Redraw { size, .. } = window.wait()? {
        // The platform reports buffer pixels and delivers pointer
        // input in buffer pixels. The editor works in logical
        // units, so divide once here and let the renderer scale
        // vertices back up; at scale 1 both are the same numbers.
        let scale = sane_scale(window.buffer_scale());
        let size = size.map(|d| d as f32 / scale);
        if !editor.fitted {
            editor.fit_all(size);
        }
        let drained = window.drain_input(&mut events);
        for &event in drained {
            editor.input(logical_event(event, scale), size);
        }
        let shape = editor.hover_cursor(size);
        if shape != last_cursor {
            window.set_cursor(shape);
            last_cursor = shape;
        }
        if editor.quit {
            break;
        }
        // Event::Redraw means present one frame. Native damage can
        // arrive in the same wait cycle as pointer motion, and the
        // platform gives no separate damage signal to tell that
        // apart from input-only redraws, so skipping on an unchanged
        // visual key would leave damaged pixels stale with no
        // second repaint coming. Present every redraw; the visual
        // key still decides frame-request pacing below.
        let frame_limit_pending = options
            .frames
            .is_some_and(|limit| limit > 0 && presented < limit);
        let dirty = editor.visual_dirty(size);
        if dirty && editor.is_dragging() || frame_limit_pending {
            // Paced by the compositor. The request precedes
            // presentation so its callback completes on this
            // surface commit. The next redraw drains the latest
            // motion, and an unchanged frame blocks again.
            window.request_frame()?;
        }
        present(window, &mut painter, &mut editor, size, scale, font)?;
        editor.mark_presented(size);
        if frame_limit_pending {
            // Benchmark runs pan across the scene so culling and
            // hit structures see a moving viewport, not one
            // static frame repeated.
            editor.camera.origin.x += 1.5 / editor.camera.zoom;
            editor.camera.clamp_zoom();
        }
        presented = presented.saturating_add(1);
        if options
            .frames
            .is_some_and(|limit| limit > 0 && presented >= limit)
        {
            break;
        }
    }
    eprintln!(
        "atelier frames={presented} visible={} culled={} triangles={}",
        painter.stats.visible, painter.stats.culled, painter.stats.triangles
    );
    Ok(())
}

fn run_vulkan(options: Options) -> DrawResult<()> {
    let font = BitmapFont::new(&GLYPHS, Some('?'))?;
    let editor = match initial_editor(&options) {
        Ok(editor) => editor,
        Err(message) => {
            eprintln!("{message}");
            std::process::exit(2);
        }
    };
    with_window::<LAYERS, _>(c"Atelier | Risco", options.size, |window, renderer| {
        let mut texture: Option<Texture> = None;
        let result = play(
            window,
            |_window, painter, editor, size, scale, font| {
                let slot = match texture {
                    Some(slot) => slot,
                    None => {
                        let slot = renderer.create_texture(painter.image())?;
                        texture = Some(slot);
                        slot
                    }
                };
                let frame = painter.render(editor, size, scale, Some(slot), font)?;
                renderer.present(&frame)
            },
            editor,
            font,
            options,
        );
        if let Some(slot) = texture {
            let _ = renderer.destroy_texture(slot);
        }
        result
    })
}

#[cfg(all(feature = "soft", feature = "soft-present"))]
fn run_soft(options: Options) -> DrawResult<()> {
    let font = BitmapFont::new(&GLYPHS, Some('?'))?;
    let mut editor = match initial_editor(&options) {
        Ok(editor) => editor,
        Err(message) => {
            eprintln!("{message}");
            std::process::exit(2);
        }
    };
    editor.route = "Soft";
    with_cpu_window(c"Atelier | Risco (soft)", options.size, |window| {
        #[cfg(feature = "std")]
        let threads = std::thread::available_parallelism().map_or(1, |count| count.get().min(16));
        let mut state = SoftState::new();
        #[cfg(feature = "std")]
        state.set_threads(threads);
        let mut state_texture: Option<Texture> = None;
        let mut target: Option<Offscreen> = None;
        let mut target_texture: Option<Texture> = None;
        play(
            window,
            |window, painter, editor, size, scale, font| {
                // The CPU surface is buffer pixels; the editor
                // size is logical, so scale back up for the target.
                let (width, height) = (
                    (size[0] * scale).round().max(1.) as u32,
                    (size[1] * scale).round().max(1.) as u32,
                );
                match window.begin_cpu_frame(width, height)? {
                    Some(mut cpu) => {
                        let slot = match state_texture {
                            Some(slot) => slot,
                            None => {
                                let slot = state.create_texture(painter.image())?;
                                state_texture = Some(slot);
                                slot
                            }
                        };
                        let frame = painter.render(editor, size, scale, Some(slot), font)?;
                        {
                            let stride = cpu.stride();
                            let mut surface = SurfaceMut::new_with_state(
                                &mut state,
                                cpu.pixels(),
                                width,
                                height,
                                stride,
                            )?;
                            surface.draw_composition(&frame)?;
                        }
                        cpu.present()
                    }
                    None => {
                        let target = match target.as_mut() {
                            Some(target) => target,
                            None => {
                                #[cfg(feature = "std")]
                                {
                                    let mut created = Offscreen::new(width, height)?;
                                    created.set_threads(threads);
                                    target.insert(created)
                                }
                                #[cfg(not(feature = "std"))]
                                target.insert(Offscreen::new(width, height)?)
                            }
                        };
                        if target.width() != width || target.height() != height {
                            // Resize preserves the texture store, so the
                            // existing handle stays valid. Dropping it
                            // would retain another image copy per resize.
                            target.resize(width, height)?;
                        }
                        let slot = match target_texture {
                            Some(slot) => slot,
                            None => {
                                let slot = target.create_texture(painter.image())?;
                                target_texture = Some(slot);
                                slot
                            }
                        };
                        let frame = painter.render(editor, size, scale, Some(slot), font)?;
                        target.draw_composition(&frame)?;
                        window.present_premultiplied(target.pixels(), width, height)
                    }
                }
            },
            editor,
            font,
            options,
        )
    })
}

fn main() -> DrawResult {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        println!("{USAGE}");
        return Ok(());
    }
    let options = match parse_args(args.into_iter()) {
        Ok(options) => options,
        Err(message) => {
            eprintln!("{message}");
            std::process::exit(2);
        }
    };
    if let Some(path) = &options.export_svg {
        let document = match initial_document(&options) {
            Ok(document) => document,
            Err(message) => {
                eprintln!("{message}");
                std::process::exit(2);
            }
        };
        if let Err(error) = editor::write_atomic(path, &file::export_svg(&document)) {
            eprintln!("cannot write {}: {error}", path.display());
            std::process::exit(2);
        }
        eprintln!(
            "atelier exported {} nodes to {}",
            document.nodes.len(),
            path.display()
        );
        return Ok(());
    }
    if options.soft {
        #[cfg(all(feature = "soft", feature = "soft-present"))]
        return run_soft(options);
        #[cfg(not(all(feature = "soft", feature = "soft-present")))]
        {
            eprintln!(
                "--soft needs the soft and soft-present features (build with --features soft,soft-present)"
            );
            std::process::exit(2);
        }
    }
    run_vulkan(options)
}

include!("../shared/glyphs.rs");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn args_parse_defaults_and_flags() {
        let plain = parse_args([].into_iter()).unwrap();
        assert_eq!(plain.size, [1280, 800]);
        assert!(!plain.soft);
        let loaded = parse_args(
            [
                "--soft", "--stress", "10000", "--frames", "60", "--width", "800",
            ]
            .into_iter()
            .map(str::to_string),
        )
        .unwrap();
        assert!(loaded.soft);
        assert_eq!(loaded.stress, Some(10000));
        assert_eq!(loaded.frames, Some(60));
        assert_eq!(loaded.size, [800, 800]);
        for bad in ["--bogus", "--stress", "--stress=-1", "--width", "--width=0"] {
            assert!(parse_args([bad.to_string()].into_iter()).is_err(), "{bad}");
        }
    }

    #[test]
    fn stress_document_is_deterministic() {
        let first = stress_document(500);
        let second = stress_document(500);
        assert_eq!(first.nodes.len(), 500);
        assert_eq!(first.nodes, second.nodes);
    }

    #[test]
    fn embedded_ppm_decodes() {
        let image = lunarg_image().unwrap();
        assert!(image.width() > 0 && image.height() > 0);
        assert_eq!(
            image.pixels().len(),
            (image.width() as usize) * (image.height() as usize) * 4
        );
    }

    #[test]
    fn input_simulation_selects_drags_wheels_and_types_at_every_scale() {
        use risco::{Key, PointerAxis, PointerButton};
        // The platform delivers buffer pixels; the same physical
        // gesture at scale 1, 1.5 and 2 must select, drag, pan
        // and type identically in logical units.
        for scale in [1., 1.5, 2.] {
            let size = [1280., 800.];
            let mut editor = Editor::new(demo_document());
            editor.fit_all(size);
            editor.snap_enabled = false;
            let hero = editor
                .doc
                .nodes
                .iter()
                .find(|node| node.name == "Hero")
                .unwrap();
            let (hero_id, hero_origin) = (hero.id, hero.xform.origin);
            let point = editor.to_screen(hero.xform.center());
            let feed = |editor: &mut Editor, event: InputEvent| {
                editor.input(logical_event(event, scale), size);
            };
            let buffer = |logical: [f32; 2]| [logical[0] * scale, logical[1] * scale];
            feed(
                &mut editor,
                InputEvent::PointerEnter {
                    position: buffer([point.x, point.y]),
                },
            );
            feed(
                &mut editor,
                InputEvent::PointerButton {
                    button: PointerButton::LEFT,
                    pressed: true,
                },
            );
            assert_eq!(
                editor.selection,
                [hero_id],
                "press selects at scale {scale}"
            );
            feed(
                &mut editor,
                InputEvent::PointerMotion {
                    position: buffer([point.x + 40., point.y + 10.]),
                },
            );
            feed(
                &mut editor,
                InputEvent::PointerButton {
                    button: PointerButton::LEFT,
                    pressed: false,
                },
            );
            let moved = editor.doc.get(hero_id).unwrap().xform.origin - hero_origin;
            let zoom = editor.camera.zoom;
            assert!(
                (moved.x - 40. / zoom).abs() < 2. / zoom
                    && (moved.y - 10. / zoom).abs() < 2. / zoom,
                "drag moves by the logical delta at scale {scale}: {moved:?}"
            );
            // Wheel pans by logical pixels at every scale.
            let before = editor.camera.origin;
            feed(
                &mut editor,
                InputEvent::PointerAxis {
                    axis: PointerAxis::VERTICAL,
                    value: 30. * scale,
                },
            );
            assert!(
                (editor.camera.origin.y - before.y - 30. / zoom).abs() < 0.01,
                "wheel pans logically at scale {scale}"
            );
            // Inspector field: click W, type a replacement
            // (select-all on focus), Enter commits it.
            let rect = layout::compute(size)
                .inspector_field_rect(editor::FieldId::W)
                .expect("W field visible at 1280x800");
            let center = [
                rect.origin.x + rect.size.width / 2.,
                rect.origin.y + rect.size.height / 2.,
            ];
            feed(
                &mut editor,
                InputEvent::PointerMotion {
                    position: buffer(center),
                },
            );
            feed(
                &mut editor,
                InputEvent::PointerButton {
                    button: PointerButton::LEFT,
                    pressed: true,
                },
            );
            feed(
                &mut editor,
                InputEvent::PointerButton {
                    button: PointerButton::LEFT,
                    pressed: false,
                },
            );
            assert_eq!(
                editor.focus,
                editor::Focus::Field(editor::FieldId::W),
                "field click focuses at scale {scale}"
            );
            // Clicking only places the caret. Selecting the whole
            // value is explicit now: Ctrl+A, then type over it.
            feed(
                &mut editor,
                InputEvent::Key {
                    key: Key::LEFT_CONTROL,
                    pressed: true,
                },
            );
            feed(
                &mut editor,
                InputEvent::Key {
                    key: Key::A,
                    pressed: true,
                },
            );
            feed(
                &mut editor,
                InputEvent::Key {
                    key: Key::A,
                    pressed: false,
                },
            );
            feed(
                &mut editor,
                InputEvent::Key {
                    key: Key::LEFT_CONTROL,
                    pressed: false,
                },
            );
            for ch in "321".chars() {
                feed(&mut editor, InputEvent::Text(ch));
            }
            assert_eq!(
                editor.edit_buffer, "321",
                "typing replaces at scale {scale}"
            );
            feed(
                &mut editor,
                InputEvent::Key {
                    key: Key::ENTER,
                    pressed: true,
                },
            );
            assert_eq!(
                editor.doc.get(hero_id).unwrap().xform.size.x,
                321.,
                "Enter commits the field at scale {scale}"
            );
            // Keyboard tool switch and text tool typing.
            feed(
                &mut editor,
                InputEvent::Key {
                    key: Key::T,
                    pressed: true,
                },
            );
            feed(
                &mut editor,
                InputEvent::Key {
                    key: Key::T,
                    pressed: false,
                },
            );
            assert_eq!(editor.tool, editor::Tool::Text, "key T at scale {scale}");
            feed(
                &mut editor,
                InputEvent::PointerMotion {
                    position: buffer([700., 500.]),
                },
            );
            feed(
                &mut editor,
                InputEvent::PointerButton {
                    button: PointerButton::LEFT,
                    pressed: true,
                },
            );
            feed(
                &mut editor,
                InputEvent::PointerButton {
                    button: PointerButton::LEFT,
                    pressed: false,
                },
            );
            feed(&mut editor, InputEvent::Text('O'));
            feed(&mut editor, InputEvent::Text('i'));
            feed(
                &mut editor,
                InputEvent::Key {
                    key: Key::ESCAPE,
                    pressed: true,
                },
            );
            assert!(
                editor.doc.nodes.iter().any(|node| matches!(
                    &node.kind,
                    Kind::Text { content, .. } if content == "Oi"
                )),
                "typed text lands at scale {scale}"
            );
        }
        assert_eq!(sane_scale(0.), 1.);
        assert_eq!(sane_scale(f32::NAN), 1.);
        assert_eq!(sane_scale(1.5), 1.5);
    }
}
