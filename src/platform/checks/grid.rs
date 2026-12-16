use super::DRAWS;
use crate::{Batch, Camera, Composition, DrawResult, Event, Layer, with_window};

const SIDE: usize = 128;
const CELLS: usize = SIDE * SIDE;
const EDITS: [usize; 3] = [0, CELLS / 2, CELLS - 1];

#[test]
#[ignore = "requires Wayland and GPU readback"]
fn sparse_grid() -> DrawResult {
    with_window::<64, _>(c"Sparse grid", [320, 240], |window, renderer| {
        for count in [1, 2, 64] {
            let per_batch = CELLS / count;
            let mut batches: Vec<_> = (0..count).map(|_| Batch::default()).collect();
            for (group, batch) in batches.iter_mut().enumerate() {
                batch.reserve_triangles(2 * per_batch)?;
                for i in group * per_batch..(group + 1) * per_batch {
                    batch.rect((i % SIDE) as f32, (i / SIDE) as f32, 1., 1., [255; 4])?;
                }
                batch.retain();
            }

            #[cfg(feature = "vulkan")]
            let mut images = std::collections::BTreeSet::new();
            const FRAMES: u8 = 24;
            for frame in 0..FRAMES {
                let Event::Redraw { size: [w, h], .. } = window.wait()? else {
                    panic!("expected redraw");
                };
                let (w, h) = (w as usize, h as usize);

                let colors = [
                    [frame * 10, 0, 0, 255],
                    [0, frame * 10, 0, 255],
                    [0, 0, frame * 10, 255],
                ];
                for (i, color) in EDITS.into_iter().zip(colors) {
                    let start = i % per_batch * 6;
                    for vertex in batches[i / per_batch].edit(start..start + 6).unwrap() {
                        vertex.color = color;
                    }
                }
                window.request_frame()?;
                let pixels = renderer.gpu.render_pixels(&Composition::<64> {
                    camera: Camera {
                        pitch_degrees: f32::from(frame),
                        ..Camera::default()
                    },
                    clear: [0, 0, 0, 255],
                    layers: std::array::from_fn(|i| {
                        batches.get(i).map_or(Layer::Empty, Layer::Flat)
                    }),
                })?;
                let draws = DRAWS.take();
                #[cfg(feature = "vulkan")]
                {
                    let allocated = super::ALLOCATED.take();
                    let upload = super::take_upload();
                    if frame + 1 == FRAMES {
                        eprintln!(
                            "grid layers={count} image={} uploaded_bytes={upload} recorded_draws={}",
                            renderer.gpu.image_index(),
                            draws.0
                        );
                    }
                    if !images.insert(renderer.gpu.image_index()) {
                        assert_eq!(allocated, 0);
                        assert_eq!(draws, (0, 0));
                        if count > 1 {
                            assert_eq!(upload, EDITS.len() * 6 * size_of::<crate::Vertex>());
                        }
                    } else {
                        assert_eq!(draws, (count, CELLS * 6));
                        assert_eq!(upload, CELLS * 6 * size_of::<crate::Vertex>());
                    }
                }
                #[cfg(not(feature = "vulkan"))]
                assert_eq!(draws, (count, CELLS * 6));
                assert_eq!(pixels.len(), w * h * 4);
                for (n, p) in pixels.as_chunks::<4>().0.iter().enumerate() {
                    let (x, y) = (n % w, h - 1 - n / w);
                    let expected = if x >= SIDE || y >= SIDE {
                        [0, 0, 0, 255]
                    } else {
                        EDITS
                            .iter()
                            .position(|&i| i == y * SIDE + x)
                            .map_or([255; 4], |i| colors[i])
                    };
                    assert!(
                        p[..3]
                            .iter()
                            .zip(expected)
                            .all(|(&a, b)| a.abs_diff(b) <= 1),
                        "N={count} frame={frame} ({x},{y}) got {p:?} wanted {expected:?}"
                    );
                }
            }
            #[cfg(feature = "vulkan")]
            assert!(images.len() < usize::from(FRAMES));
        }
        Ok(())
    })
}
