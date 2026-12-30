//! Separable blend modes beyond source-over, behind the `blend`
//! feature. Callers who never enable it compile none of this and
//! the source-over paths stay byte and instruction identical.
//!
//! The formulas are the W3C Compositing and Blending separable
//! modes, evaluated per channel in the encoded byte space Risco
//! already blends in (see [`crate::PixelFormat`]): no sRGB decode
//! or encode stage is added, so a mode here matches what the same
//! formula produces on encoded values in a browser's
//! `mix-blend-mode`, not a linear-light result.
//!
//! Alpha compositing stays source-over for every mode. With
//! straight backdrop `Cb` at alpha `ab`, straight source `Cs` at
//! alpha `as` and blend function `B`, the premultiplied result is
//! `as * (1 - ab) * Cs + as * ab * B(Cb, Cs) + (1 - as) * ab * Cb`
//! at alpha `as + ab - as * ab`. A transparent source therefore
//! leaves the backdrop unchanged and an opaque source over an
//! opaque backdrop is exactly `B`.

#[cfg(all(not(feature = "std"), not(test)))]
use crate::float::Float as _;

/// One separable blend function, chosen at compile time.
///
/// Implement this on a zero-sized type to draw with a custom mode
/// through [`crate::Offscreen::draw_batch_with_blend`] or
/// [`crate::SurfaceMut::draw_batch_with_blend`]. The draw is
/// generic over the type, so the function inlines into the scalar
/// rasterizer with no vtable, allocation or per-pixel dispatch,
/// the same mechanism a custom paint would use. [`BlendMode`]
/// implements it too, for callers who hold the mode as a value.
///
/// Both inputs are straight encoded channels in `[0, 1]`, backdrop
/// first. The result is clamped to `[0, 1]` before compositing, so
/// an implementation may return values outside the range; a NaN
/// result composites as zero for that channel.
pub trait Blend {
    /// Blend one straight backdrop channel with one straight
    /// source channel, both in `[0, 1]`.
    fn blend_channel(&self, backdrop: f32, source: f32) -> f32;
}

/// Closed set of standard separable blend modes.
///
/// A batch carries one mode ([`crate::Batch::set_blend_mode`]);
/// [`BlendMode::SourceOver`] is the default and keeps every
/// existing fast path. Any other mode draws flat and backdrop
/// batches on the CPU targets through the scalar rasterizer.
/// CPU world layers reject a non-source-over batch with
/// [`crate::Error::UnsupportedBlend`], because the soft world
/// kernel is source-over only. The Vulkan renderer draws flat,
/// backdrop and world batches in every mode only with the
/// `blend-gpu` feature on a device offering coherent
/// `VK_EXT_blend_operation_advanced` blending with a
/// non-premultiplied source; without that feature or support it
/// rejects the batch the same way instead of silently drawing
/// it source-over, since fixed-function blending cannot express
/// these modes over a translucent backdrop. Textured batches
/// carry no mode and stay source-over.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum BlendMode {
    /// `B = Cs`. The historic Risco blend.
    #[default]
    SourceOver,
    /// `B = Cb * Cs`.
    Multiply,
    /// `B = Cb + Cs - Cb * Cs`.
    Screen,
    /// Multiply below a backdrop of one half, screen above it.
    Overlay,
    /// `B = min(Cb, Cs)`.
    Darken,
    /// `B = max(Cb, Cs)`.
    Lighten,
    /// `B = min(1, Cb / (1 - Cs))`; zero at `Cb = 0`, else one
    /// at `Cs = 1`.
    ColorDodge,
    /// `B = 1 - min(1, (1 - Cb) / Cs)`; one at `Cb = 1`, else
    /// zero at `Cs = 0`.
    ColorBurn,
    /// Multiply below a source of one half, screen above it.
    HardLight,
    /// The W3C soft-light curve.
    SoftLight,
    /// `B = |Cb - Cs|`.
    Difference,
    /// `B = Cb + Cs - 2 * Cb * Cs`.
    Exclusion,
}

impl BlendMode {
    /// Every mode, in declaration order.
    pub const ALL: [Self; 12] = [
        Self::SourceOver,
        Self::Multiply,
        Self::Screen,
        Self::Overlay,
        Self::Darken,
        Self::Lighten,
        Self::ColorDodge,
        Self::ColorBurn,
        Self::HardLight,
        Self::SoftLight,
        Self::Difference,
        Self::Exclusion,
    ];

    /// Whether this is the default source-over mode, the only one
    /// every target and layer kind accepts.
    pub const fn is_source_over(self) -> bool {
        matches!(self, Self::SourceOver)
    }
}

impl Blend for BlendMode {
    #[inline]
    fn blend_channel(&self, backdrop: f32, source: f32) -> f32 {
        let (b, s) = (backdrop, source);
        match self {
            Self::SourceOver => s,
            Self::Multiply => b * s,
            Self::Screen => b + s - b * s,
            Self::Overlay => {
                if b <= 0.5 {
                    2. * b * s
                } else {
                    1. - 2. * (1. - b) * (1. - s)
                }
            }
            Self::Darken => b.min(s),
            Self::Lighten => b.max(s),
            // The backdrop endpoint wins over the source
            // singularity, as the W3C formulas order the tests:
            // dodge keeps a black backdrop black and burn keeps
            // a white backdrop white.
            Self::ColorDodge => {
                if b <= 0. {
                    0.
                } else if s >= 1. {
                    1.
                } else {
                    (b / (1. - s)).min(1.)
                }
            }
            Self::ColorBurn => {
                if b >= 1. {
                    1.
                } else if s <= 0. {
                    0.
                } else {
                    1. - ((1. - b) / s).min(1.)
                }
            }
            Self::HardLight => {
                if s <= 0.5 {
                    2. * b * s
                } else {
                    1. - 2. * (1. - b) * (1. - s)
                }
            }
            Self::SoftLight => {
                if s <= 0.5 {
                    b - (1. - 2. * s) * b * (1. - b)
                } else {
                    let d = if b <= 0.25 {
                        ((16. * b - 12.) * b + 4.) * b
                    } else {
                        b.sqrt()
                    };
                    b + (2. * s - 1.) * (d - b)
                }
            }
            Self::Difference => (b - s).abs(),
            Self::Exclusion => b + s - 2. * b * s,
        }
    }
}

/// Composite one straight source over one straight backdrop with
/// `blend`, returning premultiplied channels in `[0, 1]`.
///
/// Inputs are clamped to `[0, 1]`; pass finite values. This is the
/// exact arithmetic the CPU rasterizer applies per pixel, exposed
/// so callers can predict a pixel or blend their own buffers
/// without drawing.
pub fn composite<B: Blend>(blend: &B, backdrop: [f32; 4], source: [f32; 4]) -> [f32; 4] {
    let backdrop = backdrop.map(|c| c.clamp(0., 1.));
    let source = source.map(|c| c.clamp(0., 1.));
    let (ab, a_s) = (backdrop[3], source[3]);
    let mut out = [0.; 4];
    for channel in 0..3 {
        let (cb, cs) = (backdrop[channel], source[channel]);
        // `clamp` passes NaN through, so replace it with the
        // zero the trait documents before it can poison the
        // channel; infinities still clamp to the endpoints.
        let raw = blend.blend_channel(cb, cs);
        let blended = if raw.is_nan() { 0. } else { raw.clamp(0., 1.) };
        out[channel] =
            (a_s * (1. - ab) * cs + a_s * ab * blended + (1. - a_s) * ab * cb).clamp(0., 1.);
    }
    out[3] = (a_s + ab - a_s * ab).clamp(0., 1.);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Batch, Color, Offscreen};

    fn bytes(premult: [f32; 4]) -> Color {
        premult.map(|c| (c * 255. + 0.5) as u8)
    }

    fn straight(color: Color) -> [f32; 4] {
        color.map(|c| f32::from(c) / 255.)
    }

    // Reference bytes from the W3C formulas evaluated
    // independently of this code, backdrop [200, 100, 50] and
    // source [30, 180, 90], then backdrop [40, 220, 128] and
    // source [240, 20, 200] so both branches of overlay,
    // hard-light and soft-light and both dodge/burn clamps run.
    const OPAQUE: [[Color; 2]; 12] = [
        [[30, 180, 90, 255], [240, 20, 200, 255]],
        [[24, 71, 18, 255], [38, 17, 100, 255]],
        [[206, 209, 122, 255], [242, 223, 228, 255]],
        [[158, 141, 35, 255], [75, 190, 200, 255]],
        [[30, 100, 50, 255], [40, 20, 128, 255]],
        [[200, 180, 90, 255], [240, 220, 200, 255]],
        [[227, 255, 77, 255], [255, 239, 255, 255]],
        [[0, 35, 0, 255], [27, 0, 93, 255]],
        [[47, 164, 35, 255], [230, 35, 200, 255]],
        [[167, 125, 38, 255], [93, 195, 158, 255]],
        [[170, 80, 40, 255], [200, 200, 72, 255]],
        [[183, 139, 105, 255], [205, 205, 127, 255]],
    ];

    #[test]
    fn opaque_reference_values() {
        let pairs = [
            ([200, 100, 50, 255], [30, 180, 90, 255]),
            ([40, 220, 128, 255], [240, 20, 200, 255]),
        ];
        for (mode, expected) in BlendMode::ALL.iter().zip(OPAQUE) {
            for (pair, want) in pairs.iter().zip(expected) {
                let got = bytes(composite(mode, straight(pair.0), straight(pair.1)));
                assert_eq!(got, want, "{mode:?} over {pair:?}");
            }
        }
    }

    #[test]
    fn translucent_reference_values() {
        // Backdrop [200, 100, 50, 128], source [30, 180, 90, 128]:
        // premultiplied result bytes, alpha 192 for every mode.
        const EXPECTED: [Color; 12] = [
            [65, 115, 58, 192],
            [63, 88, 39, 192],
            [110, 123, 66, 192],
            [97, 106, 44, 192],
            [65, 95, 48, 192],
            [108, 115, 58, 192],
            [115, 134, 54, 192],
            [57, 79, 35, 192],
            [69, 111, 44, 192],
            [100, 101, 45, 192],
            [100, 90, 45, 192],
            [104, 105, 61, 192],
        ];
        for (mode, want) in BlendMode::ALL.iter().zip(EXPECTED) {
            let got = bytes(composite(
                mode,
                straight([200, 100, 50, 128]),
                straight([30, 180, 90, 128]),
            ));
            assert_eq!(got, want, "{mode:?}");
        }
    }

    #[test]
    fn transparent_source_and_empty_backdrop() {
        for mode in BlendMode::ALL {
            // Transparent source: premultiplied backdrop unchanged.
            let got = composite(&mode, [0.8, 0.4, 0.2, 0.5], [0.1, 0.9, 0.3, 0.]);
            assert_eq!(got, [0.4, 0.2, 0.1, 0.5], "{mode:?}");
            // Empty backdrop: premultiplied source unchanged,
            // whatever the mode, since there is nothing to blend.
            let got = composite(&mode, [0.8, 0.4, 0.2, 0.], [0.1, 0.9, 0.3, 0.5]);
            assert_eq!(got, [0.05, 0.45, 0.15, 0.5], "{mode:?}");
        }
    }

    #[test]
    fn dodge_and_burn_singularities() {
        // W3C tests the backdrop endpoint first: a black backdrop
        // stays black under dodge and a white backdrop stays
        // white under burn, whatever the source singularity.
        assert_eq!(BlendMode::ColorDodge.blend_channel(0., 1.), 0.);
        assert_eq!(BlendMode::ColorDodge.blend_channel(0., 0.5), 0.);
        assert_eq!(BlendMode::ColorDodge.blend_channel(0.5, 1.), 1.);
        assert_eq!(BlendMode::ColorBurn.blend_channel(1., 0.), 1.);
        assert_eq!(BlendMode::ColorBurn.blend_channel(1., 0.5), 1.);
        assert_eq!(BlendMode::ColorBurn.blend_channel(0.5, 0.), 0.);
    }

    /// A custom blend that returns NaN for every channel.
    struct Nan;

    impl Blend for Nan {
        fn blend_channel(&self, _backdrop: f32, _source: f32) -> f32 {
            f32::NAN
        }
    }

    #[test]
    fn nan_custom_blend_composites_as_zero() {
        // The trait documents NaN as zero before compositing, so
        // only the source-over terms remain: half of the source
        // over an opaque backdrop keeps half the backdrop.
        let got = composite(&Nan, [1., 0.5, 0.25, 1.], [0.5, 0.5, 0.5, 0.5]);
        assert_eq!(got, [0.5, 0.25, 0.125, 1.]);

        let mut target = Offscreen::new(2, 2).unwrap();
        target.clear([255, 128, 64, 255]);
        let mut batch = Batch::default();
        batch.rect(0., 0., 2., 2., [128, 128, 128, 128]).unwrap();
        target.draw_batch_with_blend(&Nan, &batch);
        assert_eq!(target.pixel(0, 0), Some([127, 64, 32, 255]));
    }

    /// A custom compile-time blend: average of the two channels,
    /// deliberately not one of the standard modes.
    struct Average;

    impl Blend for Average {
        fn blend_channel(&self, backdrop: f32, source: f32) -> f32 {
            (backdrop + source) / 2.
        }
    }

    #[test]
    fn custom_blend_composites_and_draws() {
        // Opaque: (200 + 30) / 2 = 115, (100 + 180) / 2 = 140,
        // (50 + 90) / 2 = 70.
        let got = bytes(composite(
            &Average,
            straight([200, 100, 50, 255]),
            straight([30, 180, 90, 255]),
        ));
        assert_eq!(got, [115, 140, 70, 255]);

        let mut target = Offscreen::new(4, 4).unwrap();
        target.clear([200, 100, 50, 255]);
        let mut batch = Batch::default();
        batch.rect(0., 0., 4., 4., [30, 180, 90, 255]).unwrap();
        target.draw_batch_with_blend(&Average, &batch);
        assert_eq!(target.pixel(1, 1), Some([115, 140, 70, 255]));
        assert_eq!(target.pixel(3, 3), Some([115, 140, 70, 255]));
    }

    #[test]
    fn batch_mode_draws_reference_pixels() {
        for (mode, expected) in BlendMode::ALL.iter().zip(OPAQUE) {
            let mut target = Offscreen::new(4, 4).unwrap();
            target.clear([200, 100, 50, 255]);
            let mut batch = Batch::default();
            batch.rect(0., 0., 4., 4., [30, 180, 90, 255]).unwrap();
            batch.set_blend_mode(*mode);
            assert_eq!(batch.blend_mode(), *mode);
            target.draw_batch(&batch);
            assert_eq!(target.pixel(0, 0), Some(expected[0]), "{mode:?}");
            assert_eq!(target.pixel(3, 3), Some(expected[0]), "{mode:?}");
        }
    }

    #[test]
    fn translucent_draw_matches_reference() {
        // Clear stores premultiplied [100, 50, 25, 128], so the
        // recovered backdrop is a hair below [200, 100, 50] and
        // screen lands one step under the exact-straight table.
        for (mode, want) in [
            (BlendMode::Multiply, [63, 88, 39, 192]),
            (BlendMode::Screen, [109, 123, 66, 192]),
        ] {
            let mut target = Offscreen::new(2, 2).unwrap();
            target.clear([200, 100, 50, 128]);
            let mut batch = Batch::default();
            batch.rect(0., 0., 2., 2., [30, 180, 90, 128]).unwrap();
            batch.set_blend_mode(mode);
            target.draw_batch(&batch);
            assert_eq!(target.pixel(0, 0), Some(want), "{mode:?}");
        }
    }

    #[test]
    fn formats_store_the_same_blend() {
        use crate::PixelFormat;
        for (format, want) in [
            (PixelFormat::Rgba8Premultiplied, [24, 71, 18, 255]),
            (PixelFormat::Bgra8Premultiplied, [18, 71, 24, 255]),
            (PixelFormat::Rgba8Straight, [24, 71, 18, 255]),
            (PixelFormat::Bgra8Straight, [18, 71, 24, 255]),
        ] {
            let mut target = Offscreen::new_with_format(2, 2, format).unwrap();
            target.clear([200, 100, 50, 255]);
            let mut batch = Batch::default();
            batch.rect(0., 0., 2., 2., [30, 180, 90, 255]).unwrap();
            batch.set_blend_mode(BlendMode::Multiply);
            target.draw_batch(&batch);
            assert_eq!(target.pixel(1, 1), Some(want), "{format:?}");
        }
        // Over an empty straight target every mode lands the
        // source color itself, even at alpha one: unpremultiplying
        // the float result before rounding keeps the color bytes
        // a premultiplied byte roundtrip would destroy.
        for mode in BlendMode::ALL {
            let mut target = Offscreen::new_with_format(1, 1, PixelFormat::Rgba8Straight).unwrap();
            let mut batch = Batch::default();
            batch.rect(0., 0., 1., 1., [128, 64, 32, 1]).unwrap();
            batch.set_blend_mode(mode);
            target.draw_batch(&batch);
            assert_eq!(target.pixel(0, 0), Some([128, 64, 32, 1]), "{mode:?}");
        }
        let mut target = Offscreen::new_with_format(1, 1, PixelFormat::Bgra8Straight).unwrap();
        let mut batch = Batch::default();
        batch.rect(0., 0., 1., 1., [128, 64, 32, 1]).unwrap();
        batch.set_blend_mode(BlendMode::Multiply);
        target.draw_batch(&batch);
        assert_eq!(target.pixel(0, 0), Some([32, 64, 128, 1]));
        // A transparent source leaves straight bytes untouched,
        // including color bytes under zero alpha.
        let mut target = Offscreen::new_with_format(1, 1, PixelFormat::Rgba8Straight).unwrap();
        target.clear([200, 100, 50, 128]);
        let mut batch = Batch::default();
        batch.rect(0., 0., 1., 1., [30, 180, 90, 0]).unwrap();
        batch.set_blend_mode(BlendMode::Multiply);
        target.draw_batch(&batch);
        assert_eq!(target.pixel(0, 0), Some([200, 100, 50, 128]));
    }

    #[test]
    fn coverage_matches_source_over() {
        // The same gradient triangle under Multiply must cover
        // exactly the pixels it covers source-over: every covered
        // pixel changes from the clear color, no other does.
        let draw = |mode: BlendMode| {
            let mut target = Offscreen::new(16, 16).unwrap();
            target.clear([200, 100, 50, 255]);
            let mut batch = Batch::default();
            batch
                .triangle([
                    crate::Vertex::new([1.5, 2.5, 0.], [30, 180, 90, 255]),
                    crate::Vertex::new([14.5, 4.5, 0.], [240, 20, 200, 255]),
                    crate::Vertex::new([4.5, 13.5, 0.], [10, 60, 220, 255]),
                ])
                .unwrap();
            batch.set_blend_mode(mode);
            target.draw_batch(&batch);
            target
        };
        let over = draw(BlendMode::SourceOver);
        let multiply = draw(BlendMode::Multiply);
        for y in 0..16 {
            for x in 0..16 {
                assert_eq!(
                    over.pixel(x, y) == Some([200, 100, 50, 255]),
                    multiply.pixel(x, y) == Some([200, 100, 50, 255]),
                    "coverage differs at {x},{y}"
                );
            }
        }
    }

    #[test]
    fn composition_flat_and_backdrop_blend() {
        use crate::{Camera, Composition, Layer};
        let mut backdrop = Batch::default();
        backdrop.rect(0., 0., 4., 4., [30, 180, 90, 255]).unwrap();
        backdrop.set_blend_mode(BlendMode::Multiply);
        let scene = Composition {
            clear: [200, 100, 50, 255],
            camera: Camera::default(),
            layers: [Layer::Backdrop(&backdrop)],
        };
        let mut target = Offscreen::new(4, 4).unwrap();
        target.draw_composition(&scene).unwrap();
        assert_eq!(target.pixel(2, 2), Some([24, 71, 18, 255]));
    }

    #[cfg(feature = "soft")]
    #[test]
    fn world_blend_is_rejected_before_clear() {
        use crate::{Camera, Composition, Error, Layer};
        let mut world = Batch::default();
        world.rect(-0.5, -0.5, 1., 1., [30, 180, 90, 255]).unwrap();
        world.set_blend_mode(BlendMode::Multiply);
        let scene = Composition {
            clear: [200, 100, 50, 255],
            camera: Camera::default(),
            layers: [Layer::World(&world)],
        };
        let mut target = Offscreen::new(4, 4).unwrap();
        target.clear([9, 9, 9, 255]);
        assert_eq!(
            target.draw_composition(&scene),
            Err(Error::UnsupportedBlend)
        );
        assert_eq!(target.pixel(0, 0), Some([9, 9, 9, 255]));
    }

    #[test]
    fn default_batch_is_source_over() {
        assert_eq!(Batch::default().blend_mode(), BlendMode::SourceOver);
        assert!(BlendMode::default().is_source_over());
    }

    #[test]
    fn blend_mode_packs_into_the_batch_tail_padding() {
        // The mode byte rides in the padding the vertex cap
        // flag leaves, so a batch is the same size with the
        // feature as without it: 48 bytes bare, 80 with the
        // window upload journal, on 64-bit targets.
        #[cfg(all(
            target_pointer_width = "64",
            not(feature = "mesh3d"),
            not(any(
                feature = "vulkan-host",
                all(any(target_os = "linux", target_os = "windows"), feature = "window")
            ))
        ))]
        assert_eq!(size_of::<Batch>(), 48);
        #[cfg(all(
            target_pointer_width = "64",
            not(feature = "mesh3d"),
            any(
                feature = "vulkan-host",
                all(any(target_os = "linux", target_os = "windows"), feature = "window")
            )
        ))]
        assert_eq!(size_of::<Batch>(), 80);
    }
}
