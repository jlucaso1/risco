//! Color-space tags, behind the `color-space` feature. Callers who
//! never enable it compile none of this, and enabling it without
//! naming a tag changes no drawing path: the tags are zero-sized
//! types and a tagged color is exactly the four bytes it wraps.
//!
//! A tag names the space a straight RGBA color is expressed in and
//! nothing more. The core performs no color conversion and assumes
//! no primaries, transfer curve or white point for any tag, not
//! even [`Srgb`]: storage, interpolation and blending keep the
//! encoded-space behavior [`crate::PixelFormat`] documents, and a
//! batch still carries plain [`Color`] bytes. Converting between
//! spaces is the consumer's work, supplied as a [`ConvertColor`]
//! implementation or a closure and applied where the consumer
//! chooses: `ConvertedPaint` (with `paint`) converts a paint's samples before
//! they land in a batch, `ConvertedBlend` (with `blend`) evaluates a blend
//! function on consumer-decoded channels, and
//! `composite_converted` converts whole colors around
//! `crate::composite`. Spaces the closed [`ColorSpaceTag`] enum
//! does not name, such as Lab or CMYK, are consumer types
//! implementing [`ColorSpace`]; the core never learns their names.
//!
//! ```compile_fail
//! use risco::{Linear, Srgb, TaggedColor};
//!
//! let encoded: TaggedColor<Srgb> = TaggedColor::new([200, 100, 50, 255]);
//! // A tag is not a conversion: this needs a consumer converter.
//! let linear: TaggedColor<Linear> = encoded;
//! ```

use crate::Color;
use core::marker::PhantomData;

/// A color space named at compile time.
///
/// Implement this on a zero-sized consumer type for a space the
/// built-in tags do not cover. The trait carries no conversion
/// math: it only lets [`TaggedColor`] and [`ConvertColor`] keep
/// spaces apart in the type system. [`ColorSpace::TAG`] is the
/// runtime name of the space when the closed [`ColorSpaceTag`]
/// enum has one, and `None` for consumer spaces.
pub trait ColorSpace {
    /// The closed-enum name of this space, if it has one.
    const TAG: Option<ColorSpaceTag> = None;
}

/// The sRGB space, as a tag only. The core applies no sRGB decode
/// or encode stage; see the module documentation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Srgb;

/// A linear-light space, as a tag only. Which primaries the linear
/// values use is part of the consumer's conversion, not the tag.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Linear;

/// The Display P3 space, as a tag only. The core applies no P3
/// conversion stage; see the module documentation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct DisplayP3;

impl ColorSpace for Srgb {
    const TAG: Option<ColorSpaceTag> = Some(ColorSpaceTag::Srgb);
}

impl ColorSpace for Linear {
    const TAG: Option<ColorSpaceTag> = Some(ColorSpaceTag::Linear);
}

impl ColorSpace for DisplayP3 {
    const TAG: Option<ColorSpaceTag> = Some(ColorSpaceTag::DisplayP3);
}

/// Closed set of color spaces the core can name at runtime.
///
/// This is a name for metadata the consumer carries beside a
/// color, such as an image's declared space. It selects no
/// conversion in the core. Consumer spaces outside this set exist
/// only as [`ColorSpace`] types and have no variant here.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum ColorSpaceTag {
    /// [`Srgb`].
    #[default]
    Srgb,
    /// [`Linear`].
    Linear,
    /// [`DisplayP3`].
    DisplayP3,
}

impl ColorSpaceTag {
    /// Every tag, in declaration order.
    pub const ALL: [Self; 3] = [Self::Srgb, Self::Linear, Self::DisplayP3];

    /// Tag `color` with this space at runtime.
    pub const fn tag_color(self, color: Color) -> AnyTaggedColor {
        AnyTaggedColor { color, tag: self }
    }
}

/// A consumer conversion from one tagged space to another.
///
/// Implement this on a consumer type, or pass a closure
/// `Fn(Color) -> Color`, which implements it directly. The input
/// and output are straight RGBA bytes in the `From` and `To`
/// spaces. Alpha is not part of a color space: the adapters in
/// this module restore the input alpha after conversion, so an
/// implementation may leave the alpha byte untouched or not.
pub trait ConvertColor<From: ColorSpace, To: ColorSpace> {
    /// Convert one straight color from `From` to `To`.
    fn convert_color(&self, color: Color) -> Color;
}

impl<From: ColorSpace, To: ColorSpace, F: Fn(Color) -> Color> ConvertColor<From, To> for F {
    #[inline]
    fn convert_color(&self, color: Color) -> Color {
        self(color)
    }
}

/// The conversion that changes nothing, for a space to itself.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Identity;

impl<S: ColorSpace> ConvertColor<S, S> for Identity {
    #[inline]
    fn convert_color(&self, color: Color) -> Color {
        color
    }
}

fn converted<From: ColorSpace, To: ColorSpace, C: ConvertColor<From, To>>(
    converter: &C,
    color: Color,
) -> Color {
    let mut out = converter.convert_color(color);
    out[3] = color[3];
    out
}

/// A straight RGBA color whose space `S` is known at compile time.
///
/// The tag is a zero-sized phantom, so this is four bytes with the
/// alignment of [`Color`] and converts to and from it for free.
/// Two tagged colors of different spaces are different types and
/// cannot be mixed without a consumer conversion through
/// [`TaggedColor::convert`].
pub struct TaggedColor<S: ColorSpace> {
    color: Color,
    space: PhantomData<fn() -> S>,
}

// Manual impls: the space marker sits in a phantom, so none of
// these traits may demand anything of `S` beyond `ColorSpace`;
// a consumer marker with no derives still gets a `Copy` color.
impl<S: ColorSpace> Clone for TaggedColor<S> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<S: ColorSpace> Copy for TaggedColor<S> {}
impl<S: ColorSpace> Default for TaggedColor<S> {
    fn default() -> Self {
        Self::new(Color::default())
    }
}
impl<S: ColorSpace> PartialEq for TaggedColor<S> {
    fn eq(&self, other: &Self) -> bool {
        self.color == other.color
    }
}
impl<S: ColorSpace> Eq for TaggedColor<S> {}
impl<S: ColorSpace> core::hash::Hash for TaggedColor<S> {
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        self.color.hash(state);
    }
}
impl<S: ColorSpace> core::fmt::Debug for TaggedColor<S> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("TaggedColor")
            .field("color", &self.color)
            .finish()
    }
}

impl<S: ColorSpace> TaggedColor<S> {
    /// Tag `color` as expressed in `S`. This asserts the space; it
    /// converts nothing.
    pub const fn new(color: Color) -> Self {
        Self {
            color,
            space: PhantomData,
        }
    }

    /// The straight RGBA bytes, in `S`.
    pub const fn color(self) -> Color {
        self.color
    }

    /// Drop the tag, keeping the bytes. The caller takes over
    /// remembering which space they are in.
    pub const fn into_color(self) -> Color {
        self.color
    }

    /// The runtime name of `S`, when the closed enum has one.
    pub const fn tag(self) -> Option<ColorSpaceTag> {
        S::TAG
    }

    /// The runtime-tagged form, when `S` has a closed-enum name.
    /// Consumer spaces return `None` here and stay compile-time
    /// only.
    pub const fn to_any(self) -> Option<AnyTaggedColor> {
        match S::TAG {
            Some(tag) => Some(AnyTaggedColor {
                color: self.color,
                tag,
            }),
            None => None,
        }
    }

    /// The same color at a different alpha. Alpha is not part of
    /// the space, so the tag carries over.
    pub const fn with_alpha(mut self, alpha: u8) -> Self {
        self.color[3] = alpha;
        self
    }

    /// Map the bytes within `S`, for adjustments that stay in the
    /// same space. The result keeps the input alpha.
    pub fn map(self, f: impl FnOnce(Color) -> Color) -> Self {
        let mut color = f(self.color);
        color[3] = self.color[3];
        Self::new(color)
    }

    /// Convert to `To` with the consumer's converter. The result
    /// keeps the input alpha.
    pub fn convert<To: ColorSpace, C: ConvertColor<S, To>>(self, converter: &C) -> TaggedColor<To> {
        TaggedColor::new(converted(converter, self.color))
    }
}

/// A straight RGBA color whose space is a runtime
/// [`ColorSpaceTag`], for metadata that arrives as a value.
///
/// This is the color plus the one-byte tag. It converts to a
/// compile-time [`TaggedColor`] only when the tag matches, and
/// between tags only through a consumer converter.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct AnyTaggedColor {
    color: Color,
    tag: ColorSpaceTag,
}

impl AnyTaggedColor {
    /// Tag `color` with `tag`. This asserts the space; it converts
    /// nothing.
    pub const fn new(color: Color, tag: ColorSpaceTag) -> Self {
        Self { color, tag }
    }

    /// The straight RGBA bytes, in [`AnyTaggedColor::tag`].
    pub const fn color(self) -> Color {
        self.color
    }

    /// The space the bytes are expressed in.
    pub const fn tag(self) -> ColorSpaceTag {
        self.tag
    }

    /// Drop the tag, keeping the bytes.
    pub const fn into_color(self) -> Color {
        self.color
    }

    /// The compile-time-tagged form, when the runtime tag is the
    /// name of `S`. On a mismatch the color comes back unchanged
    /// in `Err`.
    pub fn try_into_tagged<S: ColorSpace>(self) -> Result<TaggedColor<S>, Self> {
        if S::TAG == Some(self.tag) {
            Ok(TaggedColor::new(self.color))
        } else {
            Err(self)
        }
    }

    /// Convert to the `to` space with the consumer's converter,
    /// which receives the bytes in the current space. The result
    /// keeps the input alpha.
    pub fn convert(self, to: ColorSpaceTag, converter: impl FnOnce(Color) -> Color) -> Self {
        let mut color = converter(self.color);
        color[3] = self.color[3];
        Self { color, tag: to }
    }
}

/// A paint whose samples are converted from `From` to `To` by the
/// consumer's converter before they land in a batch.
///
/// The wrapped paint samples straight colors in `From`; each
/// sample is converted at the emitted vertex, exactly where
/// [`crate::Paint`] sampling already happens, and the batch then
/// carries plain bytes in `To` for every renderer to interpolate
/// as usual. The space markers are zero-sized and dropped, so the
/// adapter is the size of the paint plus the converter. Alpha is
/// restored after conversion.
#[cfg(feature = "paint")]
pub struct ConvertedPaint<P, From: ColorSpace, To: ColorSpace, C> {
    paint: P,
    converter: C,
    spaces: PhantomData<fn() -> (From, To)>,
}

// Manual impls, as on `TaggedColor`: bounds fall on the stored
// paint and converter only, never on the space markers.
#[cfg(feature = "paint")]
impl<P: Clone, From: ColorSpace, To: ColorSpace, C: Clone> Clone
    for ConvertedPaint<P, From, To, C>
{
    fn clone(&self) -> Self {
        Self {
            paint: self.paint.clone(),
            converter: self.converter.clone(),
            spaces: PhantomData,
        }
    }
}
#[cfg(feature = "paint")]
impl<P: Copy, From: ColorSpace, To: ColorSpace, C: Copy> Copy for ConvertedPaint<P, From, To, C> {}
#[cfg(feature = "paint")]
impl<P: PartialEq, From: ColorSpace, To: ColorSpace, C: PartialEq> PartialEq
    for ConvertedPaint<P, From, To, C>
{
    fn eq(&self, other: &Self) -> bool {
        self.paint == other.paint && self.converter == other.converter
    }
}
#[cfg(feature = "paint")]
impl<P: Eq, From: ColorSpace, To: ColorSpace, C: Eq> Eq for ConvertedPaint<P, From, To, C> {}
#[cfg(feature = "paint")]
impl<P: core::hash::Hash, From: ColorSpace, To: ColorSpace, C: core::hash::Hash> core::hash::Hash
    for ConvertedPaint<P, From, To, C>
{
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        self.paint.hash(state);
        self.converter.hash(state);
    }
}
#[cfg(feature = "paint")]
impl<P: core::fmt::Debug, From: ColorSpace, To: ColorSpace, C: core::fmt::Debug> core::fmt::Debug
    for ConvertedPaint<P, From, To, C>
{
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ConvertedPaint")
            .field("paint", &self.paint)
            .field("converter", &self.converter)
            .finish()
    }
}

#[cfg(feature = "paint")]
impl<P, From: ColorSpace, To: ColorSpace, C: ConvertColor<From, To>>
    ConvertedPaint<P, From, To, C>
{
    /// Wrap `paint`, whose samples are in `From`, converting each
    /// sample to `To` with `converter`. The markers name the
    /// spaces and are not stored.
    pub fn new(paint: P, _from: From, _to: To, converter: C) -> Self {
        Self {
            paint,
            converter,
            spaces: PhantomData,
        }
    }

    /// The wrapped paint.
    pub fn paint(&self) -> &P {
        &self.paint
    }

    /// The consumer converter.
    pub fn converter(&self) -> &C {
        &self.converter
    }
}

#[cfg(feature = "paint")]
impl<P: crate::Paint, From: ColorSpace, To: ColorSpace, C: ConvertColor<From, To>> crate::Paint
    for ConvertedPaint<P, From, To, C>
{
    #[inline]
    fn sample(&self, point: crate::Point) -> Color {
        converted(&self.converter, self.paint.sample(point))
    }
}

/// A blend whose function is evaluated on consumer-decoded
/// channels: `decode` maps an encoded channel into the working
/// space, the wrapped [`crate::Blend`] runs there, and `encode`
/// maps the blended channel back.
///
/// This is the per-channel form, for conversions that act on each
/// channel independently, such as a transfer curve. It wraps a
/// custom mode for
/// [`Offscreen::draw_batch_with_blend`](crate::Offscreen::draw_batch_with_blend)
/// with no vtable or allocation, and is the size of its parts.
/// Only the blend function moves to the working space: the
/// source-over alpha compositing around it, including the
/// unblended source and backdrop terms, stays in the encoded
/// space the rasterizer blends in. For a whole-color conversion
/// around the full compositing formula, use
/// [`composite_converted`] on the consumer's own pixels.
#[cfg(feature = "blend")]
pub struct ConvertedBlend<B, From: ColorSpace, Working: ColorSpace, D, E> {
    blend: B,
    decode: D,
    encode: E,
    spaces: PhantomData<fn() -> (From, Working)>,
}

// Manual impls, as on `TaggedColor`: bounds fall on the stored
// blend and channel functions only, never on the space markers.
#[cfg(feature = "blend")]
impl<B: Clone, From: ColorSpace, Working: ColorSpace, D: Clone, E: Clone> Clone
    for ConvertedBlend<B, From, Working, D, E>
{
    fn clone(&self) -> Self {
        Self {
            blend: self.blend.clone(),
            decode: self.decode.clone(),
            encode: self.encode.clone(),
            spaces: PhantomData,
        }
    }
}
#[cfg(feature = "blend")]
impl<B: Copy, From: ColorSpace, Working: ColorSpace, D: Copy, E: Copy> Copy
    for ConvertedBlend<B, From, Working, D, E>
{
}
#[cfg(feature = "blend")]
impl<B: PartialEq, From: ColorSpace, Working: ColorSpace, D: PartialEq, E: PartialEq> PartialEq
    for ConvertedBlend<B, From, Working, D, E>
{
    fn eq(&self, other: &Self) -> bool {
        self.blend == other.blend && self.decode == other.decode && self.encode == other.encode
    }
}
#[cfg(feature = "blend")]
impl<B: Eq, From: ColorSpace, Working: ColorSpace, D: Eq, E: Eq> Eq
    for ConvertedBlend<B, From, Working, D, E>
{
}
#[cfg(feature = "blend")]
impl<
    B: core::hash::Hash,
    From: ColorSpace,
    Working: ColorSpace,
    D: core::hash::Hash,
    E: core::hash::Hash,
> core::hash::Hash for ConvertedBlend<B, From, Working, D, E>
{
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        self.blend.hash(state);
        self.decode.hash(state);
        self.encode.hash(state);
    }
}
#[cfg(feature = "blend")]
impl<
    B: core::fmt::Debug,
    From: ColorSpace,
    Working: ColorSpace,
    D: core::fmt::Debug,
    E: core::fmt::Debug,
> core::fmt::Debug for ConvertedBlend<B, From, Working, D, E>
{
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ConvertedBlend")
            .field("blend", &self.blend)
            .field("decode", &self.decode)
            .field("encode", &self.encode)
            .finish()
    }
}

#[cfg(feature = "blend")]
impl<B, From: ColorSpace, Working: ColorSpace, D: Fn(f32) -> f32, E: Fn(f32) -> f32>
    ConvertedBlend<B, From, Working, D, E>
{
    /// Wrap `blend` so its function runs in `Working` on channels
    /// decoded from `From` by `decode` and encoded back by
    /// `encode`. The markers name the spaces and are not stored.
    pub fn new(blend: B, _from: From, _working: Working, decode: D, encode: E) -> Self {
        Self {
            blend,
            decode,
            encode,
            spaces: PhantomData,
        }
    }
}

#[cfg(feature = "blend")]
impl<B: crate::Blend, From: ColorSpace, Working: ColorSpace, D: Fn(f32) -> f32, E: Fn(f32) -> f32>
    crate::Blend for ConvertedBlend<B, From, Working, D, E>
{
    #[inline]
    fn blend_channel(&self, backdrop: f32, source: f32) -> f32 {
        (self.encode)(
            self.blend
                .blend_channel((self.decode)(backdrop), (self.decode)(source)),
        )
    }
}

/// Composite `source` over `backdrop` with `blend` in a working
/// space, converting whole colors with the consumer's converters.
///
/// Both colors arrive in `From`, are converted to `Working` as
/// straight bytes, composited with [`crate::composite`] there,
/// and the premultiplied result is converted back and returned as
/// premultiplied channels in `[0, 1]` in `From`, matching
/// [`crate::composite`]'s output form. Conversion happens at the
/// byte boundary the converters define, so a lossy round trip
/// moves even a transparent source's backdrop by whatever the
/// converters lose; alpha is restored after each conversion and
/// the returned alpha is the exact composited alpha. This is for
/// pixels the consumer owns: drawing a batch still blends in the
/// encoded space, with [`ConvertedBlend`] as the per-channel form
/// there.
#[cfg(feature = "blend")]
pub fn composite_converted<From: ColorSpace, Working: ColorSpace, B, ToWorking, FromWorking>(
    blend: &B,
    backdrop: TaggedColor<From>,
    source: TaggedColor<From>,
    to_working: &ToWorking,
    from_working: &FromWorking,
) -> [f32; 4]
where
    B: crate::Blend,
    ToWorking: ConvertColor<From, Working>,
    FromWorking: ConvertColor<Working, From>,
{
    let straight = |color: Color| color.map(|c| f32::from(c) / 255.);
    let premult = crate::composite(
        blend,
        straight(converted(to_working, backdrop.color())),
        straight(converted(to_working, source.color())),
    );
    let alpha = premult[3].clamp(0., 1.);
    if alpha <= 0. {
        return [0.; 4];
    }
    // Back to straight bytes in the working space, the form the
    // consumer's converter speaks, then premultiply in `From`.
    let working = [
        ((premult[0] / alpha).clamp(0., 1.) * 255. + 0.5) as u8,
        ((premult[1] / alpha).clamp(0., 1.) * 255. + 0.5) as u8,
        ((premult[2] / alpha).clamp(0., 1.) * 255. + 0.5) as u8,
        (alpha * 255. + 0.5) as u8,
    ];
    let back = converted(from_working, working);
    [
        f32::from(back[0]) / 255. * alpha,
        f32::from(back[1]) / 255. * alpha,
        f32::from(back[2]) / 255. * alpha,
        alpha,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::mem::{align_of, size_of};

    /// A consumer space outside the closed enum.
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
    struct Acme;

    impl ColorSpace for Acme {}

    /// A fake consumer converter: swap red and blue, and mangle
    /// alpha to prove the adapters restore it.
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
    struct SwapRb;

    impl<From: ColorSpace, To: ColorSpace> ConvertColor<From, To> for SwapRb {
        fn convert_color(&self, color: Color) -> Color {
            [color[2], color[1], color[0], 0]
        }
    }

    fn bytes(premult: [f32; 4]) -> Color {
        premult.map(|c| (c * 255. + 0.5) as u8)
    }

    #[test]
    fn tags_are_zero_sized_and_a_tagged_color_is_four_bytes() {
        assert_eq!(size_of::<Srgb>(), 0);
        assert_eq!(size_of::<Linear>(), 0);
        assert_eq!(size_of::<DisplayP3>(), 0);
        assert_eq!(size_of::<Acme>(), 0);
        assert_eq!(size_of::<Identity>(), 0);
        assert_eq!(size_of::<TaggedColor<Srgb>>(), size_of::<Color>());
        assert_eq!(size_of::<TaggedColor<Acme>>(), 4);
        assert_eq!(align_of::<TaggedColor<DisplayP3>>(), align_of::<Color>());
        // The runtime form is the color plus the one-byte tag.
        assert_eq!(size_of::<AnyTaggedColor>(), 5);
        assert_eq!(size_of::<ColorSpaceTag>(), 1);
    }

    /// A consumer space marker with no derives at all: the
    /// tagged color must still be `Copy` and `Debug`, because
    /// the marker lives only in a phantom.
    struct Bare;

    impl ColorSpace for Bare {}

    #[test]
    fn a_bare_marker_still_gets_a_copy_debug_tagged_color() {
        let tagged: TaggedColor<Bare> = TaggedColor::new([200, 100, 50, 128]);
        assert_eq!(tagged.color(), [200, 100, 50, 128]);
        assert_eq!(tagged.color(), [200, 100, 50, 128], "Copy, not consumed");
        assert_eq!(tagged, TaggedColor::new([200, 100, 50, 128]));
        assert_eq!(TaggedColor::<Bare>::default().color(), [0, 0, 0, 0]);
        let shown = alloc::format!("{tagged:?}");
        assert!(shown.contains("200"), "{shown}");
    }

    #[test]
    fn closed_enum_names_only_the_built_in_spaces() {
        assert_eq!(
            ColorSpaceTag::ALL,
            [
                ColorSpaceTag::Srgb,
                ColorSpaceTag::Linear,
                ColorSpaceTag::DisplayP3
            ]
        );
        assert_eq!(
            TaggedColor::<Srgb>::new([1, 2, 3, 4]).tag(),
            Some(ColorSpaceTag::Srgb)
        );
        assert_eq!(
            TaggedColor::<Linear>::new([1, 2, 3, 4]).tag(),
            Some(ColorSpaceTag::Linear)
        );
        assert_eq!(
            TaggedColor::<DisplayP3>::new([1, 2, 3, 4]).tag(),
            Some(ColorSpaceTag::DisplayP3)
        );
        assert_eq!(TaggedColor::<Acme>::new([1, 2, 3, 4]).tag(), None);
        assert_eq!(TaggedColor::<Acme>::new([1, 2, 3, 4]).to_any(), None);
    }

    #[test]
    fn runtime_tag_round_trips_only_on_a_match() {
        let any = ColorSpaceTag::DisplayP3.tag_color([200, 100, 50, 128]);
        assert_eq!(any.color(), [200, 100, 50, 128]);
        assert_eq!(any.tag(), ColorSpaceTag::DisplayP3);
        let typed: TaggedColor<DisplayP3> = any.try_into_tagged().unwrap();
        assert_eq!(typed.to_any(), Some(any));
        assert_eq!(any.try_into_tagged::<Srgb>(), Err(any));
        assert_eq!(any.try_into_tagged::<Acme>(), Err(any));
        let converted = any.convert(ColorSpaceTag::Srgb, |c| [c[2], c[1], c[0], 0]);
        assert_eq!(
            converted,
            AnyTaggedColor::new([50, 100, 200, 128], ColorSpaceTag::Srgb)
        );
    }

    #[test]
    fn consumer_conversion_moves_between_typed_spaces_and_keeps_alpha() {
        let acme: TaggedColor<Acme> = TaggedColor::new([200, 100, 50, 128]);
        let srgb: TaggedColor<Srgb> = acme.convert(&SwapRb);
        assert_eq!(srgb.color(), [50, 100, 200, 128]);
        // A closure is a converter too, and identity changes nothing.
        let linear: TaggedColor<Linear> = srgb.convert(&|c: Color| [255 - c[0], c[1], c[2], 0]);
        assert_eq!(linear.color(), [205, 100, 200, 128]);
        assert_eq!(linear.convert(&Identity), linear);
        assert_eq!(linear.with_alpha(255).color(), [205, 100, 200, 255]);
        assert_eq!(
            linear.map(|c| [c[0] / 2, c[1], c[2], 0]).color(),
            [102, 100, 200, 128]
        );
        assert_eq!(linear.into_color(), [205, 100, 200, 128]);
    }

    #[cfg(feature = "paint")]
    #[test]
    fn converted_paint_samples_in_the_target_space() {
        use crate::{Batch, Offscreen, Paint, Point, Rect, Solid};

        let paint = ConvertedPaint::new(Solid([200, 100, 50, 128]), DisplayP3, Srgb, SwapRb);
        // Solid plus a zero-sized converter: the adapter adds nothing.
        assert_eq!(size_of_val(&paint), 4);
        assert_eq!(paint.sample(Point { x: 0., y: 0. }), [50, 100, 200, 128]);

        let mut batch = Batch::default();
        batch
            .canvas()
            .rect_paint(Rect::new(0., 0., 4., 4.), &paint)
            .unwrap();
        let mut target = Offscreen::new(4, 4).unwrap();
        target.clear([0, 0, 0, 255]);
        target.draw_batch(&batch);
        // Half-alpha [50, 100, 200] over black, premultiplied bytes.
        assert_eq!(target.pixel(1, 1), Some([25, 50, 100, 255]));
    }

    #[cfg(feature = "blend")]
    #[test]
    fn converted_blend_evaluates_the_function_on_decoded_channels() {
        use crate::{Blend, BlendMode, composite};

        // Identity decode/encode is the wrapped mode unchanged, and
        // the adapter over zero-sized parts is zero-sized.
        let plain = ConvertedBlend::new(BlendMode::Multiply, Srgb, Linear, |c| c, |c| c);
        assert_eq!(size_of_val(&plain), 1);
        assert_eq!(plain.blend_channel(0.8, 0.5), 0.8 * 0.5);

        // A fake transfer curve: square to decode, root to encode.
        // Screen in the working space then differs from screen on
        // the encoded channels: sqrt(0.64^2 + 0.25^2 - 0.64^2 *
        // 0.25^2) is about 0.668, not 0.73.
        let curved = ConvertedBlend::new(
            BlendMode::Screen,
            Srgb,
            Linear,
            |c: f32| c * c,
            |c: f32| c.sqrt(),
        );
        let blended = curved.blend_channel(0.64, 0.25);
        assert!((blended - 0.668).abs() < 1e-3, "blended {blended}");
        let out = composite(&curved, [0.64, 0.64, 0.64, 1.], [0.25, 0.25, 0.25, 1.]);
        assert_eq!(bytes(out), [170, 170, 170, 255]);
    }

    #[cfg(feature = "blend")]
    #[test]
    fn composite_converted_converts_whole_colors_around_the_blend() {
        use crate::BlendMode;

        // A fake working space: inverted channels. Multiply there
        // and invert back, computed by hand from the W3C formula:
        // backdrop [51, 153, 204] and source [204, 51, 153] in the
        // working space multiply to [40.8, 30.6, 122.4], which
        // inverts to [214.2, 224.4, 132.6].
        let invert = |c: Color| [255 - c[0], 255 - c[1], 255 - c[2], 0];
        let out = composite_converted::<Srgb, Acme, _, _, _>(
            &BlendMode::Multiply,
            TaggedColor::new([204, 102, 51, 255]),
            TaggedColor::new([51, 204, 102, 255]),
            &invert,
            &invert,
        );
        assert_eq!(bytes(out), [214, 224, 133, 255]);

        // A transparent source leaves the backdrop standing through
        // the round trip, and alpha survives the mangling converter.
        let out = composite_converted::<Srgb, Acme, _, _, _>(
            &BlendMode::Multiply,
            TaggedColor::new([204, 102, 51, 128]),
            TaggedColor::new([51, 204, 102, 0]),
            &invert,
            &invert,
        );
        assert_eq!(bytes(out), [102, 51, 26, 128]);

        // Identity conversion is plain composite on the same bytes.
        let out = composite_converted::<Srgb, Srgb, _, _, _>(
            &BlendMode::Multiply,
            TaggedColor::new([200, 100, 50, 255]),
            TaggedColor::new([30, 180, 90, 255]),
            &Identity,
            &Identity,
        );
        assert_eq!(bytes(out), [24, 71, 18, 255]);
    }
}
