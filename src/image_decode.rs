//! Generic image probing and decoding behind the `image-decode`
//! feature.
//!
//! [`probe_image`] sniffs dimensions from a header alone: it never
//! allocates, never reads past the header fields it validates, and
//! returns `None` for truncated or hostile headers instead of
//! panicking. [`decode_image`] decodes the two formats this crate
//! can expand with zero dependencies and no compression codec, BMP
//! and binary PPM/PGM, into straight RGBA [`Image`] pixels.
//! Compressed formats (PNG, JPEG, WebP, GIF) are deliberately not
//! decoded here: a consumer plugs its own codec, for example an
//! FFmpeg-backed decoder in another crate, through
//! [`ImageDecoder`] and [`decode_image_with`], which enforces
//! [`DecodeLimits`] from the probed header before the consumer
//! decoder runs and validates what it returns.
//!
//! Error policy is uniform: malformed or unsupported image data is
//! [`Error::InvalidImage`], a well-formed image that exceeds the
//! caller's [`DecodeLimits`] or whose RGBA size cannot be
//! represented is [`Error::CapacityOverflow`], and a failed output
//! allocation is [`Error::OutOfMemory`]. Sizes are always validated
//! before allocation, and the output buffer is reserved exactly
//! once, with no intermediate copy of the pixels.

use crate::{DrawResult, Error, Image, checked_rgba_bytes, try_vec_filled};
use alloc::vec::Vec;

/// An image container format recognized by [`probe_image`].
///
/// Recognition is header-only: a format being listed here does not
/// mean [`decode_image`] can expand its pixels. BMP and PPM decode
/// natively; PNG, JPEG, WebP and GIF need a consumer
/// [`ImageDecoder`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ImageFormat {
    /// Portable Network Graphics. Probed from the IHDR chunk.
    Png,
    /// JPEG (JFIF/EXIF and friends). Probed by walking markers to
    /// the first start-of-frame segment.
    Jpeg,
    /// WebP. Probed from the VP8, VP8L or VP8X chunk header.
    WebP,
    /// GIF87a or GIF89a. Probed from the logical screen descriptor.
    Gif,
    /// Windows/OS2 bitmap. Probed from the DIB header; uncompressed
    /// 24/32 bpp also decodes natively.
    Bmp,
    /// Binary Netpbm: P6 (RGB) and P5 (grayscale) share this
    /// variant. Both decode natively at `maxval` 255.
    Ppm,
}

/// The format and pixel dimensions of an image, as sniffed by
/// [`probe_image`] without decoding any pixels.
///
/// Both dimensions are nonzero in every value `probe_image`
/// returns. [`ImageInfo::new`] stores what it is given without
/// validation, so a hand-built value can still carry a zero
/// dimension; [`DecodeLimits::check`] rejects those.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ImageInfo {
    /// The container format the dimensions were read from.
    pub format: ImageFormat,
    /// Image width in pixels.
    pub width: u32,
    /// Image height in pixels.
    pub height: u32,
}

impl ImageInfo {
    /// Store a format and dimensions. No validation happens here;
    /// [`DecodeLimits::check`] is the validating call.
    pub const fn new(format: ImageFormat, width: u32, height: u32) -> Self {
        Self {
            format,
            width,
            height,
        }
    }

    /// Total pixel count. Two `u32` dimensions always fit a `u64`,
    /// so this cannot overflow.
    pub const fn pixel_count(self) -> u64 {
        self.width as u64 * self.height as u64
    }
}

/// Caller-set ceilings a decoded image must fit, checked from the
/// probed header before any decoder runs or any output is
/// allocated.
///
/// The default allows 16384 pixels per side, the common GPU
/// texture-dimension ceiling, and 64M pixels total. That covers an
/// 8K backdrop or photo (7680x4320 is 33.2M pixels) with headroom
/// while bounding the worst-case RGBA allocation at 256 MiB, so a
/// hostile header cannot turn a small file into an unbounded
/// allocation. Callers decoding thumbnails should lower the limits;
/// callers with a known larger source raise them explicitly.
///
/// Exceeding a limit is [`Error::CapacityOverflow`], not
/// [`Error::InvalidImage`]: the image may be perfectly well formed,
/// it just does not fit this caller's policy, and raising the limit
/// and retrying is the recovery.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DecodeLimits {
    /// Maximum accepted width in pixels.
    pub max_width: u32,
    /// Maximum accepted height in pixels.
    pub max_height: u32,
    /// Maximum accepted total pixel count, `width * height`.
    pub max_pixels: u64,
}

impl DecodeLimits {
    /// Store explicit limits. A zero limit rejects every image,
    /// which is a usable "decode nothing" policy.
    pub const fn new(max_width: u32, max_height: u32, max_pixels: u64) -> Self {
        Self {
            max_width,
            max_height,
            max_pixels,
        }
    }

    /// Replace the width ceiling, keeping the other limits.
    pub const fn with_max_width(self, max_width: u32) -> Self {
        Self { max_width, ..self }
    }

    /// Replace the height ceiling, keeping the other limits.
    pub const fn with_max_height(self, max_height: u32) -> Self {
        Self { max_height, ..self }
    }

    /// Replace the total pixel ceiling, keeping the other limits.
    pub const fn with_max_pixels(self, max_pixels: u64) -> Self {
        Self { max_pixels, ..self }
    }

    /// Validate probed dimensions against these limits.
    ///
    /// A zero dimension is [`Error::InvalidImage`]. A dimension or
    /// pixel count past its ceiling, or dimensions whose RGBA byte
    /// size overflows `usize` on this platform, is
    /// [`Error::CapacityOverflow`]. Nothing is allocated either way.
    pub fn check(&self, info: ImageInfo) -> DrawResult {
        self.check_dimensions(info.width, info.height)
    }

    /// Validate bare dimensions against these limits, for a decoder
    /// whose format [`probe_image`] does not recognize. Error
    /// policy matches [`DecodeLimits::check`]. A consumer
    /// [`ImageDecoder`] should call this on the dimensions it read
    /// from its own header before allocating its output.
    pub fn check_dimensions(&self, width: u32, height: u32) -> DrawResult {
        if width == 0 || height == 0 {
            return Err(Error::InvalidImage);
        }
        if width > self.max_width
            || height > self.max_height
            || u64::from(width) * u64::from(height) > self.max_pixels
            || checked_rgba_bytes(width, height).is_none()
        {
            return Err(Error::CapacityOverflow);
        }
        Ok(())
    }
}

impl Default for DecodeLimits {
    fn default() -> Self {
        Self::new(16_384, 16_384, 64 * 1024 * 1024)
    }
}

/// A consumer-supplied image decoder, for formats [`decode_image`]
/// does not expand natively.
///
/// Implement this on a type wrapping whatever codec the consumer
/// already links, or pass a closure
/// `Fn(&[u8], DecodeLimits) -> DrawResult<Image>`, which implements
/// the trait directly. The trait is object-safe, so decoders can be
/// stored and selected as `&dyn ImageDecoder`.
///
/// The contract: `decode` receives the exact limits the caller
/// set and must enforce them on the dimensions from its own header
/// (see [`DecodeLimits::check_dimensions`]) before allocating its
/// output, returning [`Error::CapacityOverflow`] past a ceiling and
/// [`Error::InvalidImage`] for malformed or unsupported data. The
/// returned [`Image`] holds straight RGBA pixels, top row first.
/// [`decode_image_with`] checks the probed header before calling
/// and re-validates the returned dimensions after, but it cannot
/// undo an allocation a decoder already made, so the
/// check-before-allocating duty stays with the implementation.
pub trait ImageDecoder {
    /// Decode `bytes` into straight RGBA pixels within `limits`.
    fn decode(&self, bytes: &[u8], limits: DecodeLimits) -> DrawResult<Image>;
}

impl<F> ImageDecoder for F
where
    F: Fn(&[u8], DecodeLimits) -> DrawResult<Image>,
{
    fn decode(&self, bytes: &[u8], limits: DecodeLimits) -> DrawResult<Image> {
        self(bytes, limits)
    }
}

/// Sniff the format and dimensions of an image from its header.
///
/// This reads only header fields, allocates nothing, and never
/// panics: truncated headers, bad magic, zero or overflowing
/// dimensions and structurally invalid header fields all return
/// `None`. A `Some` result means the header is complete and
/// self-consistent enough to name dimensions; it does not promise
/// the pixel data is present or decodable, so a file cut off right
/// after its header still probes successfully and fails later at
/// decode time.
///
/// Per format: PNG requires the signature and a complete IHDR
/// chunk whose CRC32 verifies, with a legal bit-depth/color-type
/// combination. JPEG walks markers, skipping APPn/DHT/DQT and
/// other length-prefixed segments plus standalone RST/TEM markers,
/// to the first start-of-frame; scan data, end-of-image or a
/// stuffed byte before any frame returns `None`, and the walk is
/// capped at 4096 segments, and a zero-height frame deferring its
/// height to a later DNL segment returns `None`. WebP reads the
/// VP8, VP8L or VP8X dimension fields, skipping a leading ALPH
/// chunk to reach a lossy frame. GIF reads the logical
/// screen size of a GIF87a/GIF89a header. BMP reads the DIB header
/// (BITMAPCOREHEADER or any BITMAPINFOHEADER successor), reporting
/// a top-down bitmap's height as its absolute value. PPM parses
/// the P6/P5 header tokens, comments included, through the single
/// whitespace byte after `maxval`.
pub fn probe_image(bytes: &[u8]) -> Option<ImageInfo> {
    if bytes.starts_with(&PNG_SIGNATURE) {
        probe_png(bytes)
    } else if bytes.starts_with(&[0xFF, 0xD8]) {
        probe_jpeg(bytes)
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        probe_webp(bytes)
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        probe_gif(bytes)
    } else if bytes.starts_with(b"BM") {
        parse_bmp(bytes).map(|header| header.info)
    } else if bytes.starts_with(b"P6") || bytes.starts_with(b"P5") {
        parse_ppm(bytes).map(|header| header.info)
    } else {
        None
    }
}

/// Decode an image with a consumer [`ImageDecoder`], enforcing
/// `limits` around it.
///
/// When [`probe_image`] recognizes the format, the probed
/// dimensions are checked against `limits` first and an oversized
/// image is rejected with [`Error::CapacityOverflow`] before the
/// decoder is called at all. After decoding, the returned image is
/// validated against `limits` again, and against the probed
/// dimensions when there were any: a decoder that returns a
/// different size than its own header declared fails with
/// [`Error::InvalidImage`], so a buggy or hostile codec cannot
/// smuggle an unbounded allocation past the header check.
///
/// An unrecognized format is still passed to the decoder, because
/// the consumer may support formats this crate does not probe. In
/// that case no pre-check is possible and the decoder's own
/// check-before-allocating contract is the first line of defense;
/// the returned dimensions are still validated against `limits`.
pub fn decode_image_with(
    decoder: &dyn ImageDecoder,
    bytes: &[u8],
    limits: DecodeLimits,
) -> DrawResult<Image> {
    let probed = probe_image(bytes);
    if let Some(info) = probed {
        limits.check(info)?;
    }
    let image = decoder.decode(bytes, limits)?;
    limits.check_dimensions(image.width(), image.height())?;
    if let Some(info) = probed
        && (image.width() != info.width || image.height() != info.height)
    {
        return Err(Error::InvalidImage);
    }
    Ok(image)
}

/// Decode an image with the built-in zero-dependency decoders.
///
/// Supported natively: uncompressed BMP (`BI_RGB`, one plane,
/// 24 bpp, or 32 bpp keeping its alpha byte only when a
/// V3-or-later header declares the standard alpha mask and
/// opaque otherwise, bottom-up or top-down, row padding
/// skipped) and binary PPM/PGM
/// (P6/P5 at `maxval` 255, comments allowed in the header, exactly
/// one whitespace byte between `maxval` and the raster, and a
/// raster of exactly the declared size: trailing bytes are
/// rejected, since the format carries no length field to separate
/// them from pixel data). Everything else, including compressed
/// BMP variants, other BMP depths, other `maxval` values and the
/// PNG/JPEG/WebP/GIF formats, returns [`Error::InvalidImage`];
/// route those through a consumer [`ImageDecoder`] and
/// [`decode_image_with`].
///
/// The header is probed and checked against `limits` before the
/// format support check, so an oversized PNG reports
/// [`Error::CapacityOverflow`] rather than unsupported. The output
/// is one exact-capacity RGBA allocation, validated in full
/// (declared sizes against the bytes actually present) before it
/// is reserved.
pub fn decode_image(bytes: &[u8], limits: DecodeLimits) -> DrawResult<Image> {
    let info = probe_image(bytes).ok_or(Error::InvalidImage)?;
    limits.check(info)?;
    match info.format {
        ImageFormat::Bmp => decode_bmp(bytes),
        ImageFormat::Ppm => decode_ppm(bytes),
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP | ImageFormat::Gif => {
            Err(Error::InvalidImage)
        }
    }
}

const PNG_SIGNATURE: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];

fn probe_png(bytes: &[u8]) -> Option<ImageInfo> {
    // Signature, then the IHDR chunk: length, type, 13 data bytes,
    // CRC32 over type and data. The CRC is verified because a
    // header whose checksum fails is corrupt, and trusting its
    // dimensions would let a bit flip name an arbitrary size. The
    // bitwise CRC over 17 bytes needs no table.
    let chunk = bytes.get(8..33)?;
    if be_u32(chunk, 0)? != 13 || &chunk[4..8] != b"IHDR" {
        return None;
    }
    if crc32(&chunk[4..21]) != be_u32(chunk, 21)? {
        return None;
    }
    let width = be_u32(chunk, 8)?;
    let height = be_u32(chunk, 12)?;
    // PNG dimensions are positive and below 2^31.
    if width == 0 || height == 0 || width >= 1 << 31 || height >= 1 << 31 {
        return None;
    }
    let bit_depth = chunk[16];
    let color_type = chunk[17];
    let depth_ok = match color_type {
        0 => matches!(bit_depth, 1 | 2 | 4 | 8 | 16),
        2 | 4 | 6 => matches!(bit_depth, 8 | 16),
        3 => matches!(bit_depth, 1 | 2 | 4 | 8),
        _ => false,
    };
    // Compression and filter methods are defined as 0; interlace
    // is 0 (none) or 1 (Adam7).
    if !depth_ok || chunk[18] != 0 || chunk[19] != 0 || chunk[20] > 1 {
        return None;
    }
    Some(ImageInfo::new(ImageFormat::Png, width, height))
}

/// IEEE CRC32, bitwise. Only ever run over the 17 IHDR bytes, so a
/// lookup table would cost more binary than it saves time.
fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFF_u32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// Segment cap for the JPEG marker walk. Real headers carry a
/// handful of segments before the frame (a chunked ICC profile is
/// the bulkiest legitimate case, at dozens); the cap keeps a
/// hostile stream of tiny segments from making the probe scan
/// unboundedly many markers. The walk is linear in the input
/// either way and allocates nothing.
const MAX_JPEG_SEGMENTS: usize = 4096;

fn probe_jpeg(bytes: &[u8]) -> Option<ImageInfo> {
    // The caller matched the SOI marker (FF D8). Walk markers until
    // a start-of-frame names the dimensions.
    let mut pos = 2_usize;
    for _ in 0..MAX_JPEG_SEGMENTS {
        // A marker is FF, any number of FF fill bytes, then a
        // nonzero marker byte. FF 00 is a stuffed data byte, which
        // cannot appear before scan data starts.
        if *bytes.get(pos)? != 0xFF {
            return None;
        }
        while *bytes.get(pos)? == 0xFF {
            pos += 1;
        }
        let marker = *bytes.get(pos)?;
        pos += 1;
        match marker {
            // TEM and RST0..RST7 are standalone: no length field.
            0x01 | 0xD0..=0xD7 => continue,
            // A second SOI, EOI or SOS before any frame header
            // means there are no dimensions to report. A zero
            // height frame would defer to a DNL segment after the
            // scan, which a header probe cannot wait for.
            0x00 | 0xD8 | 0xD9 | 0xDA => return None,
            _ => {}
        }
        // Every other marker carries a big-endian length that
        // includes its own two bytes.
        let length = usize::from(be_u16(bytes, pos)?);
        if length < 2 {
            return None;
        }
        let segment = bytes.get(pos..pos.checked_add(length)?)?;
        // Start-of-frame markers: C0..CF except C4 (DHT), C8
        // (reserved JPG) and CC (DAC).
        if matches!(marker, 0xC0..=0xCF) && !matches!(marker, 0xC4 | 0xC8 | 0xCC) {
            // Length, precision, height, width, component count,
            // then three bytes per component.
            let precision = *segment.get(2)?;
            let height = u32::from(be_u16(segment, 3)?);
            let width = u32::from(be_u16(segment, 5)?);
            let components = usize::from(*segment.get(7)?);
            if precision == 0
                || width == 0
                || height == 0
                || components == 0
                || components > 4
                || length != 8 + 3 * components
            {
                return None;
            }
            return Some(ImageInfo::new(ImageFormat::Jpeg, width, height));
        }
        pos += length;
    }
    None
}

fn probe_webp(bytes: &[u8]) -> Option<ImageInfo> {
    // RIFF header matched by the caller. The first chunk names the
    // encoding; its declared size must cover the dimension fields,
    // but the chunk body past those fields need not be present for
    // a header probe.
    let mut chunk = 12_usize;
    let mut after_alpha = false;
    // A lossy file with alpha stores an ALPH chunk before the VP8
    // frame chunk. Skip that one chunk (payload padded to an even
    // size) and read the frame header after it.
    if bytes.get(chunk..chunk + 4)? == b"ALPH" {
        after_alpha = true;
        let alpha_size = usize::try_from(le_u32(bytes, chunk + 4)?).ok()?;
        chunk = chunk
            .checked_add(8)?
            .checked_add(alpha_size)?
            .checked_add(alpha_size & 1)?;
    }
    // A hostile ALPH size can land `chunk` near `usize::MAX` on
    // a 32-bit target, so every offset derived from it is checked
    // rather than added directly.
    let fourcc = bytes.get(chunk..chunk.checked_add(4)?)?;
    // ALPH only ever precedes a lossy frame chunk; VP8L carries
    // its own alpha and VP8X leads an extended file.
    if after_alpha && fourcc != b"VP8 " {
        return None;
    }
    let chunk_size = le_u32(bytes, chunk.checked_add(4)?)?;
    let data = chunk.checked_add(8)?;
    let (width, height) = match fourcc {
        b"VP8 " => {
            if chunk_size < 10 {
                return None;
            }
            let frame = bytes.get(data..data.checked_add(10)?)?;
            // Frame tag: bit 0 is the frame type, 0 for the
            // keyframe a still image starts with. Then the
            // 9D 01 2A start code, then 14-bit dimensions each
            // sharing two bytes with a 2-bit scale.
            if frame[0] & 1 != 0 || frame[3..6] != [0x9D, 0x01, 0x2A] {
                return None;
            }
            let width = u32::from(le_u16(frame, 6)? & 0x3FFF);
            let height = u32::from(le_u16(frame, 8)? & 0x3FFF);
            (width, height)
        }
        b"VP8L" => {
            if chunk_size < 5 {
                return None;
            }
            let data = bytes.get(data..data.checked_add(5)?)?;
            if data[0] != 0x2F {
                return None;
            }
            // 14 bits of width-1, 14 of height-1, one alpha bit,
            // three version bits that must be zero.
            let bits = le_u32(data, 1)?;
            if bits >> 29 != 0 {
                return None;
            }
            ((bits & 0x3FFF) + 1, ((bits >> 14) & 0x3FFF) + 1)
        }
        b"VP8X" => {
            if chunk_size < 10 {
                return None;
            }
            let data = bytes.get(data..data.checked_add(10)?)?;
            // Flags and three reserved bytes, then 24-bit
            // canvas width-1 and height-1. The canvas size is
            // authoritative for an extended file.
            (le_u24(data, 4)? + 1, le_u24(data, 7)? + 1)
        }
        _ => return None,
    };
    if width == 0 || height == 0 {
        return None;
    }
    Some(ImageInfo::new(ImageFormat::WebP, width, height))
}

fn probe_gif(bytes: &[u8]) -> Option<ImageInfo> {
    // Header matched by the caller; the logical screen descriptor
    // is seven bytes: width, height, packed fields, background
    // color index, aspect ratio.
    let screen = bytes.get(6..13)?;
    let width = u32::from(le_u16(screen, 0)?);
    let height = u32::from(le_u16(screen, 2)?);
    if width == 0 || height == 0 {
        return None;
    }
    Some(ImageInfo::new(ImageFormat::Gif, width, height))
}

struct BmpHeader {
    info: ImageInfo,
    top_down: bool,
    bits_per_pixel: u16,
    compression: u32,
    data_offset: u32,
    dib_size: u32,
    /// Channel masks from a V2-or-later DIB header, when present.
    masks: Option<[u32; 4]>,
}

/// Parse the BMP file header and DIB header. Probing and decoding
/// share this so they can never disagree about the dimensions; the
/// decoder layers its supported-subset checks on top. The whole
/// DIB header must be present, but pixel data need not be.
fn parse_bmp(bytes: &[u8]) -> Option<BmpHeader> {
    // "BM" matched by the caller. File header is 14 bytes, with
    // the pixel-data offset at 10; the DIB header size follows.
    let data_offset = le_u32(bytes, 10)?;
    let dib_size = le_u32(bytes, 14)?;
    // Reject a DIB header that is not fully present, and sizes
    // between the core header and the info header, which no
    // variant defines.
    let dib_end = 14_usize.checked_add(usize::try_from(dib_size).ok()?)?;
    bytes.get(..dib_end)?;
    let header = if dib_size == 12 {
        // BITMAPCOREHEADER: u16 dimensions, always bottom-up, no
        // compression field (uncompressed by definition).
        let width = u32::from(le_u16(bytes, 18)?);
        let height = u32::from(le_u16(bytes, 20)?);
        let planes = le_u16(bytes, 22)?;
        let bits_per_pixel = le_u16(bytes, 24)?;
        if planes != 1 || width == 0 || height == 0 {
            return None;
        }
        BmpHeader {
            info: ImageInfo::new(ImageFormat::Bmp, width, height),
            top_down: false,
            bits_per_pixel,
            compression: 0,
            data_offset,
            dib_size,
            masks: None,
        }
    } else if dib_size >= 40 {
        // BITMAPINFOHEADER and successors share the leading
        // fields: i32 width (positive), i32 height (negative for
        // top-down rows), planes, depth, compression.
        let width = i32::from_le_bytes(bytes.get(18..22)?.try_into().ok()?);
        let height = i32::from_le_bytes(bytes.get(22..26)?.try_into().ok()?);
        let planes = le_u16(bytes, 26)?;
        let bits_per_pixel = le_u16(bytes, 28)?;
        let compression = le_u32(bytes, 30)?;
        if planes != 1 || width <= 0 || height == 0 {
            return None;
        }
        // i32::MIN has no absolute value; reject it rather than
        // wrapping to a negative height.
        let height_abs = height.checked_abs()?;
        let masks = if dib_size >= 52 {
            // V2 adds red/green/blue masks at 54; V3 adds alpha
            // at 66. A 52-byte header has no alpha mask, read as
            // zero (unspecified).
            let alpha = if dib_size >= 56 {
                le_u32(bytes, 66)?
            } else {
                0
            };
            Some([
                le_u32(bytes, 54)?,
                le_u32(bytes, 58)?,
                le_u32(bytes, 62)?,
                alpha,
            ])
        } else {
            None
        };
        BmpHeader {
            info: ImageInfo::new(
                ImageFormat::Bmp,
                u32::try_from(width).ok()?,
                u32::try_from(height_abs).ok()?,
            ),
            top_down: height < 0,
            bits_per_pixel,
            compression,
            data_offset,
            dib_size,
            masks,
        }
    } else {
        return None;
    };
    Some(header)
}

fn decode_bmp(bytes: &[u8]) -> DrawResult<Image> {
    let header = parse_bmp(bytes).ok_or(Error::InvalidImage)?;
    let info = header.info;
    // The supported subset: uncompressed BI_RGB at 24 or 32 bpp.
    // RLE, bitfields and palette depths are consumer-decoder
    // territory, rejected rather than approximated.
    if header.compression != 0 || !matches!(header.bits_per_pixel, 24 | 32) {
        return Err(Error::InvalidImage);
    }
    // BI_RGB defines the fixed BGR(A) byte layout; the RGB mask
    // fields are valid only under BI_BITFIELDS, so masks in a
    // V2-or-later header are ignored here even when zero or
    // swapped. The one exception is alpha: the 32 bpp high byte
    // is unused unless a V3-or-later header declares the standard
    // alpha mask, and writers leave it zero, so it is kept only
    // under that declaration and forced opaque otherwise.
    let declared_alpha =
        header.bits_per_pixel == 32 && matches!(header.masks, Some([_, _, _, 0xFF00_0000]));
    let bytes_per_pixel = usize::from(header.bits_per_pixel / 8);
    let width = info.width as usize;
    // Rows are padded to a four-byte boundary. Every size is
    // checked and the full raster must be present before the
    // output is allocated; trailing bytes past the raster are
    // tolerated, as writers append them and the offset/length
    // structure separates them from pixel data.
    let row_payload = width
        .checked_mul(bytes_per_pixel)
        .ok_or(Error::CapacityOverflow)?;
    let stride = row_payload
        .checked_add(3)
        .map(|n| n & !3)
        .ok_or(Error::CapacityOverflow)?;
    let raster_len = stride
        .checked_mul(info.height as usize)
        .ok_or(Error::CapacityOverflow)?;
    let offset = header.data_offset as usize;
    // Pixel data may not overlap the headers it follows. Comparing
    // in u64 first keeps a huge offset on a 32-bit platform from
    // wrapping into range.
    if u64::from(header.data_offset) < 14 + u64::from(header.dib_size)
        || u64::from(header.data_offset) > bytes.len() as u64
    {
        return Err(Error::InvalidImage);
    }
    let raster = bytes
        .get(offset..offset.checked_add(raster_len).ok_or(Error::InvalidImage)?)
        .ok_or(Error::InvalidImage)?;
    let mut pixels = alloc_rgba(info)?;
    let dest_stride = width * 4;
    let dest_rows = pixels.chunks_exact_mut(dest_stride);
    let src_rows = raster.chunks_exact(stride);
    // Bottom-up files store the last image row first.
    if header.top_down {
        for (dest, src) in dest_rows.zip(src_rows) {
            convert_bmp_row(dest, src, bytes_per_pixel, declared_alpha);
        }
    } else {
        for (dest, src) in dest_rows.rev().zip(src_rows) {
            convert_bmp_row(dest, src, bytes_per_pixel, declared_alpha);
        }
    }
    Image::from_vec(info.width, info.height, pixels)
}

/// Expand one BMP row of BGR(A) texels into straight RGBA. The
/// caller sized both slices from the same width, so the chunk
/// zips cover every texel exactly.
fn convert_bmp_row(dest: &mut [u8], src: &[u8], bytes_per_pixel: usize, declared_alpha: bool) {
    for (dest, src) in dest
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(src.chunks_exact(bytes_per_pixel))
    {
        dest[0] = src[2];
        dest[1] = src[1];
        dest[2] = src[0];
        dest[3] = if declared_alpha { src[3] } else { 255 };
    }
}

struct PpmHeader {
    info: ImageInfo,
    maxval: u32,
    gray: bool,
    raster: usize,
}

/// Parse a P6/P5 header through the single whitespace byte after
/// `maxval`. Whitespace and `#` comments may separate the tokens
/// before `maxval`; after it, exactly one whitespace byte is the
/// delimiter and the raster starts at the next byte, so a comment
/// or a CRLF pair there is pixel data or an error, never skipped.
fn parse_ppm(bytes: &[u8]) -> Option<PpmHeader> {
    let gray = bytes.starts_with(b"P5");
    let mut pos = 2_usize;
    // The magic must be followed by a separator, or "P62" would
    // read as magic P6 with width 2.
    match bytes.get(pos) {
        Some(b) if is_ppm_whitespace(*b) || *b == b'#' => {}
        _ => return None,
    }
    let width = ppm_token(bytes, &mut pos)?;
    let height = ppm_token(bytes, &mut pos)?;
    let maxval = ppm_token(bytes, &mut pos)?;
    if width == 0 || height == 0 || maxval == 0 || maxval > 65_535 {
        return None;
    }
    // ppm_token stopped at the first non-digit. That byte must be
    // the one whitespace delimiter; end of input here means the
    // header is truncated, and '#' would start a comment the
    // format does not allow after maxval.
    if !is_ppm_whitespace(*bytes.get(pos)?) {
        return None;
    }
    Some(PpmHeader {
        info: ImageInfo::new(ImageFormat::Ppm, width, height),
        maxval,
        gray,
        raster: pos + 1,
    })
}

fn is_ppm_whitespace(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\r' | b'\n' | 0x0B | 0x0C)
}

/// Read one decimal header token, skipping leading whitespace and
/// comments. Digits only, no sign; a value past `u32::MAX` is
/// rejected instead of wrapping. The scan is linear in the header
/// bytes and allocates nothing.
fn ppm_token(bytes: &[u8], pos: &mut usize) -> Option<u32> {
    loop {
        match bytes.get(*pos) {
            Some(b) if is_ppm_whitespace(*b) => *pos += 1,
            Some(b'#') => {
                // A comment runs to the next newline; running into
                // the end of input leaves the header truncated.
                while *bytes.get(*pos)? != b'\n' {
                    *pos += 1;
                }
                *pos += 1;
            }
            _ => break,
        }
    }
    let mut value: u64 = 0;
    let mut digits = 0_usize;
    while let Some(b) = bytes.get(*pos) {
        if !b.is_ascii_digit() {
            break;
        }
        value = value.checked_mul(10)?.checked_add(u64::from(b - b'0'))?;
        if value > u64::from(u32::MAX) {
            return None;
        }
        digits += 1;
        *pos += 1;
    }
    if digits == 0 {
        return None;
    }
    u32::try_from(value).ok()
}

fn decode_ppm(bytes: &[u8]) -> DrawResult<Image> {
    let header = parse_ppm(bytes).ok_or(Error::InvalidImage)?;
    let info = header.info;
    // Only 8-bit samples decode natively. A 16-bit maxval would
    // need rescaling policy this crate does not invent; reject it
    // for a consumer decoder instead of truncating samples.
    if header.maxval != 255 {
        return Err(Error::InvalidImage);
    }
    let channels = if header.gray { 1 } else { 3 };
    let raster_len = (info.pixel_count() as usize)
        .checked_mul(channels)
        .ok_or(Error::CapacityOverflow)?;
    let raster = bytes.get(header.raster..).ok_or(Error::InvalidImage)?;
    // Exact length: the format has no length field, so trailing
    // bytes cannot be told apart from a corrupt or concatenated
    // raster. Truncated and overlong both fail before allocating.
    if raster.len() != raster_len {
        return Err(Error::InvalidImage);
    }
    let mut pixels = alloc_rgba(info)?;
    for (dest, src) in pixels
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(raster.chunks_exact(channels))
    {
        dest[0] = src[0];
        dest[1] = if header.gray { src[0] } else { src[1] };
        dest[2] = if header.gray { src[0] } else { src[2] };
        dest[3] = 255;
    }
    Image::from_vec(info.width, info.height, pixels)
}

/// Reserve the exact RGBA output buffer. Limits were checked by
/// the caller, so the byte count is representable; it is recomputed
/// with checked arithmetic rather than trusted, and the reserve is
/// fallible so an allocation failure reports
/// [`Error::OutOfMemory`] instead of aborting.
fn alloc_rgba(info: ImageInfo) -> DrawResult<Vec<u8>> {
    let len = checked_rgba_bytes(info.width, info.height).ok_or(Error::CapacityOverflow)?;
    try_vec_filled(len, 0)
}

fn be_u16(bytes: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_be_bytes(
        bytes.get(offset..offset.checked_add(2)?)?.try_into().ok()?,
    ))
}

fn be_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_be_bytes(
        bytes.get(offset..offset.checked_add(4)?)?.try_into().ok()?,
    ))
}

fn le_u16(bytes: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        bytes.get(offset..offset.checked_add(2)?)?.try_into().ok()?,
    ))
}

fn le_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        bytes.get(offset..offset.checked_add(4)?)?.try_into().ok()?,
    ))
}

fn le_u24(bytes: &[u8], offset: usize) -> Option<u32> {
    let b = bytes.get(offset..offset.checked_add(3)?)?;
    Some(u32::from(b[0]) | u32::from(b[1]) << 8 | u32::from(b[2]) << 16)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::{vec, vec::Vec};
    use core::cell::Cell;

    fn info(format: ImageFormat, width: u32, height: u32) -> Option<ImageInfo> {
        Some(ImageInfo::new(format, width, height))
    }

    /// A 1x1 RGBA8 PNG header with its real IHDR CRC (1F15C489),
    /// so the CRC check is pinned against a known value rather
    /// than the implementation's own output.
    fn png_1x1() -> Vec<u8> {
        let mut bytes = Vec::from(PNG_SIGNATURE);
        bytes.extend_from_slice(&13_u32.to_be_bytes());
        bytes.extend_from_slice(b"IHDR");
        bytes.extend_from_slice(&1_u32.to_be_bytes());
        bytes.extend_from_slice(&1_u32.to_be_bytes());
        bytes.extend_from_slice(&[8, 6, 0, 0, 0]);
        bytes.extend_from_slice(&[0x1F, 0x15, 0xC4, 0x89]);
        bytes
    }

    fn png(width: u32, height: u32, bit_depth: u8, color_type: u8) -> Vec<u8> {
        let mut bytes = Vec::from(PNG_SIGNATURE);
        bytes.extend_from_slice(&13_u32.to_be_bytes());
        let mut chunk = Vec::from(*b"IHDR");
        chunk.extend_from_slice(&width.to_be_bytes());
        chunk.extend_from_slice(&height.to_be_bytes());
        chunk.extend_from_slice(&[bit_depth, color_type, 0, 0, 0]);
        let crc = crc32(&chunk);
        bytes.extend_from_slice(&chunk);
        bytes.extend_from_slice(&crc.to_be_bytes());
        bytes
    }

    fn jpeg_segment(marker: u8, payload: &[u8]) -> Vec<u8> {
        let mut bytes = vec![0xFF, marker];
        bytes.extend_from_slice(&u16::try_from(payload.len() + 2).unwrap().to_be_bytes());
        bytes.extend_from_slice(payload);
        bytes
    }

    /// SOI, APP0, APP1, DQT, DHT, a standalone RST0 and FF fill,
    /// then SOF0 for 640x480, then SOS. The probe must stop at the
    /// frame header and never enter scan data.
    fn jpeg() -> Vec<u8> {
        let mut bytes = vec![0xFF, 0xD8];
        bytes.extend(jpeg_segment(0xE0, b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0"));
        bytes.extend(jpeg_segment(0xE1, b"Exif\0\0padding"));
        bytes.extend(jpeg_segment(0xDB, &[0; 64]));
        bytes.extend(jpeg_segment(0xC4, &[0; 28]));
        bytes.extend_from_slice(&[0xFF, 0xD0]);
        bytes.extend_from_slice(&[0xFF, 0xFF, 0xFF]);
        // SOF0: precision 8, height 480, width 640, 3 components.
        bytes.extend(jpeg_segment(
            0xC0,
            &[
                8, 0x01, 0xE0, 0x02, 0x80, 3, 1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1,
            ],
        ));
        bytes.extend(jpeg_segment(0xDA, &[3, 1, 0, 2, 0x11, 3, 0x11, 0, 0x3F, 0]));
        bytes.extend_from_slice(&[0x00, 0x11, 0xFF, 0x00, 0xFF, 0xD9]);
        bytes
    }

    fn webp(fourcc: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::from(*b"RIFF");
        bytes.extend_from_slice(&u32::try_from(4 + 8 + payload.len()).unwrap().to_le_bytes());
        bytes.extend_from_slice(b"WEBP");
        bytes.extend_from_slice(fourcc);
        bytes.extend_from_slice(&u32::try_from(payload.len()).unwrap().to_le_bytes());
        bytes.extend_from_slice(payload);
        bytes
    }

    fn gif(version: &[u8; 6], width: u16, height: u16) -> Vec<u8> {
        let mut bytes = Vec::from(*version);
        bytes.extend_from_slice(&width.to_le_bytes());
        bytes.extend_from_slice(&height.to_le_bytes());
        bytes.extend_from_slice(&[0x70, 0, 0]);
        bytes
    }

    /// Build a BMP with the given signed height (negative is
    /// top-down) and file-order raster rows, padding included.
    fn bmp(width: i32, height: i32, bpp: u16, compression: u32, raster: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::from(*b"BM");
        bytes.extend_from_slice(&u32::try_from(54 + raster.len()).unwrap().to_le_bytes());
        bytes.extend_from_slice(&[0; 4]);
        bytes.extend_from_slice(&54_u32.to_le_bytes());
        bytes.extend_from_slice(&40_u32.to_le_bytes());
        bytes.extend_from_slice(&width.to_le_bytes());
        bytes.extend_from_slice(&height.to_le_bytes());
        bytes.extend_from_slice(&1_u16.to_le_bytes());
        bytes.extend_from_slice(&bpp.to_le_bytes());
        bytes.extend_from_slice(&compression.to_le_bytes());
        bytes.extend_from_slice(&u32::try_from(raster.len()).unwrap().to_le_bytes());
        bytes.extend_from_slice(&[0; 16]);
        bytes.extend_from_slice(raster);
        bytes
    }

    /// 3x2 24bpp bottom-up. File rows are the bottom image row
    /// first; each row is 9 payload bytes plus 3 padding bytes of
    /// 0xEE that must be skipped, not decoded.
    fn bmp_3x2() -> Vec<u8> {
        let raster = [
            // Bottom row, BGR: blue, white, black.
            255, 0, 0, 255, 255, 255, 0, 0, 0, 0xEE, 0xEE, 0xEE,
            // Top row, BGR: red, green, (10,20,30).
            0, 0, 255, 0, 255, 0, 30, 20, 10, 0xEE, 0xEE, 0xEE,
        ];
        bmp(3, 2, 24, 0, &raster)
    }

    const BMP_3X2_PIXELS: [u8; 24] = [
        255, 0, 0, 255, 0, 255, 0, 255, 10, 20, 30, 255, // top row
        0, 0, 255, 255, 255, 255, 255, 255, 0, 0, 0, 255, // bottom row
    ];

    #[test]
    fn probe_matrix_all_formats() {
        assert_eq!(probe_image(&png_1x1()), info(ImageFormat::Png, 1, 1));
        assert_eq!(
            probe_image(&png(1920, 1080, 8, 2)),
            info(ImageFormat::Png, 1920, 1080)
        );
        assert_eq!(probe_image(&jpeg()), info(ImageFormat::Jpeg, 640, 480));
        // VP8 lossy 320x240: keyframe tag, start code, scaled dims.
        let vp8 = webp(
            b"VP8 ",
            &[0, 0, 0, 0x9D, 0x01, 0x2A, 0x40, 0x01, 0xF0, 0x00],
        );
        assert_eq!(probe_image(&vp8), info(ImageFormat::WebP, 320, 240));
        // Lossy with alpha: an odd-sized ALPH chunk (padded to
        // even) precedes the VP8 frame chunk.
        let mut with_alpha = Vec::from(*b"RIFF");
        with_alpha.extend_from_slice(&[0; 4]);
        with_alpha.extend_from_slice(b"WEBP");
        with_alpha.extend_from_slice(b"ALPH");
        with_alpha.extend_from_slice(&3_u32.to_le_bytes());
        with_alpha.extend_from_slice(&[1, 2, 3, 0]);
        with_alpha.extend_from_slice(b"VP8 ");
        with_alpha.extend_from_slice(&10_u32.to_le_bytes());
        with_alpha.extend_from_slice(&[0, 0, 0, 0x9D, 0x01, 0x2A, 0x40, 0x01, 0xF0, 0x00]);
        assert_eq!(probe_image(&with_alpha), info(ImageFormat::WebP, 320, 240));
        // VP8L 17x9: signature, then packed (16, 8) minus-one dims.
        let bits = 16_u32 | (8 << 14);
        let mut payload = vec![0x2F];
        payload.extend_from_slice(&bits.to_le_bytes());
        assert_eq!(
            probe_image(&webp(b"VP8L", &payload)),
            info(ImageFormat::WebP, 17, 9)
        );
        // VP8X canvas 1920x1080 stored minus one in 24 bits.
        let vp8x = webp(
            b"VP8X",
            &[0x10, 0, 0, 0, 0x7F, 0x07, 0x00, 0x37, 0x04, 0x00],
        );
        assert_eq!(probe_image(&vp8x), info(ImageFormat::WebP, 1920, 1080));
        assert_eq!(
            probe_image(&gif(b"GIF87a", 2, 3)),
            info(ImageFormat::Gif, 2, 3)
        );
        assert_eq!(
            probe_image(&gif(b"GIF89a", 800, 600)),
            info(ImageFormat::Gif, 800, 600)
        );
        assert_eq!(probe_image(&bmp_3x2()), info(ImageFormat::Bmp, 3, 2));
        assert_eq!(probe_image(b"P6\n4 2\n255\n"), info(ImageFormat::Ppm, 4, 2));
        assert_eq!(
            probe_image(b"P6# comment\n4 2 255 "),
            info(ImageFormat::Ppm, 4, 2)
        );
        assert_eq!(probe_image(b"P5 4 2 255 "), info(ImageFormat::Ppm, 4, 2));
        assert_eq!(probe_image(b""), None);
        assert_eq!(probe_image(b"not an image at all"), None);
        assert_eq!(probe_image(b"P3\n1 1\n255\n0 0 0"), None);
        assert_eq!(probe_image(b"RIFF\x04\0\0\0WAVE"), None);
    }

    #[test]
    fn probe_truncated_at_every_prefix() {
        // (fixture, header length at which the probe first succeeds)
        let fixtures: [(Vec<u8>, usize); 8] = [
            (png_1x1(), 33),
            (jpeg(), 2 + 18 + 17 + 68 + 32 + 2 + 3 + 19),
            (
                webp(
                    b"VP8 ",
                    &[0, 0, 0, 0x9D, 0x01, 0x2A, 0x40, 0x01, 0xF0, 0x00],
                ),
                30,
            ),
            (webp(b"VP8L", &[0x2F, 16, 0, 0, 0]), 25),
            (
                webp(b"VP8X", &[0, 0, 0, 0, 0x7F, 0x07, 0, 0x37, 0x04, 0]),
                30,
            ),
            (gif(b"GIF89a", 2, 3), 13),
            (bmp_3x2(), 54),
            (b"P6\n# c\n2 1\n255\n\x01\x02\x03\x04\x05\x06".to_vec(), 15),
        ];
        for (fixture, header_len) in &fixtures {
            for len in 0..fixture.len() {
                let probed = probe_image(&fixture[..len]);
                if len < *header_len {
                    assert_eq!(probed, None, "prefix {len} of {fixture:?}");
                } else {
                    assert!(probed.is_some(), "prefix {len} of {fixture:?}");
                }
            }
            assert!(probe_image(fixture).is_some());
        }
    }

    #[test]
    fn probe_rejects_hostile_headers() {
        // PNG: corrupted CRC, zero and oversized dimensions, bad
        // depth/color combination, bad interlace.
        let mut bad_crc = png_1x1();
        bad_crc[32] ^= 1;
        assert_eq!(probe_image(&bad_crc), None);
        let mut flipped_width = png_1x1();
        flipped_width[19] = 2;
        assert_eq!(probe_image(&flipped_width), None);
        assert_eq!(probe_image(&png(0, 1, 8, 6)), None);
        assert_eq!(probe_image(&png(1 << 31, 1, 8, 6)), None);
        assert_eq!(probe_image(&png(1, 1, 4, 6)), None);
        assert_eq!(probe_image(&png(1, 1, 8, 1)), None);
        let mut bad_interlace = png(1, 1, 8, 6);
        bad_interlace[28] = 2;
        let crc = crc32(&bad_interlace[12..29]);
        bad_interlace[29..33].copy_from_slice(&crc.to_be_bytes());
        assert_eq!(probe_image(&bad_interlace), None);
        // JPEG: SOS or EOI before a frame, stuffed byte, segment
        // length past the buffer, zero frame height, component
        // count disagreeing with the segment length.
        assert_eq!(
            probe_image(&[0xFF, 0xD8, 0xFF, 0xDA, 0, 8, 1, 1, 0, 0, 0x3F, 0]),
            None
        );
        assert_eq!(probe_image(&[0xFF, 0xD8, 0xFF, 0xD9]), None);
        assert_eq!(probe_image(&[0xFF, 0xD8, 0xFF, 0x00, 0xFF, 0xC0]), None);
        assert_eq!(
            probe_image(&[0xFF, 0xD8, 0xFF, 0xE0, 0xFF, 0xFF, 1, 2]),
            None
        );
        assert_eq!(probe_image(&[0xFF, 0xD8, 0xFF, 0xE0, 0, 1]), None);
        let zero_height = [
            vec![0xFF, 0xD8],
            jpeg_segment(0xC0, &[8, 0, 0, 0, 16, 1, 1, 0x11, 0]),
        ]
        .concat();
        assert_eq!(probe_image(&zero_height), None);
        let bad_components = [
            vec![0xFF, 0xD8],
            jpeg_segment(0xC2, &[8, 0, 16, 0, 16, 3, 1, 0x11, 0]),
        ]
        .concat();
        assert_eq!(probe_image(&bad_components), None);
        // WebP: bad start code, interframe first, VP8L version set,
        // unknown first chunk, short chunk declaration.
        assert_eq!(
            probe_image(&webp(b"VP8 ", &[0, 0, 0, 0, 0, 0, 0x40, 1, 0xF0, 0])),
            None
        );
        assert_eq!(
            probe_image(&webp(
                b"VP8 ",
                &[1, 0, 0, 0x9D, 0x01, 0x2A, 0x40, 1, 0xF0, 0]
            )),
            None
        );
        let versioned = (1_u32 << 29).to_le_bytes();
        assert_eq!(
            probe_image(&webp(
                b"VP8L",
                &[0x2F, versioned[0], versioned[1], versioned[2], versioned[3]]
            )),
            None
        );
        assert_eq!(probe_image(&webp(b"ANIM", &[0; 6])), None);
        // A hostile ALPH size lands the next chunk offset near
        // `usize::MAX` on 32-bit targets; reading that chunk's
        // header must return `None`, not overflow.
        let mut hostile_alph = Vec::from(*b"RIFF");
        hostile_alph.extend_from_slice(&[0; 4]);
        hostile_alph.extend_from_slice(b"WEBP");
        hostile_alph.extend_from_slice(b"ALPH");
        hostile_alph.extend_from_slice(&0xFFFF_FFEA_u32.to_le_bytes());
        assert_eq!(probe_image(&hostile_alph), None);
        // GIF zero dimension.
        assert_eq!(probe_image(&gif(b"GIF89a", 0, 3)), None);
        // BMP: negative width, i32::MIN height, two planes, a DIB
        // size no variant defines.
        assert_eq!(probe_image(&bmp(-3, 2, 24, 0, &[0; 24])), None);
        assert_eq!(probe_image(&bmp(3, i32::MIN, 24, 0, &[0; 24])), None);
        let mut two_planes = bmp_3x2();
        two_planes[26] = 2;
        assert_eq!(probe_image(&two_planes), None);
        let mut odd_dib = bmp_3x2();
        odd_dib[14] = 16;
        assert_eq!(probe_image(&odd_dib), None);
        // PPM: overflowing token, zero dimension, maxval out of
        // range, missing separator after the magic, comment after
        // maxval, unterminated comment.
        assert_eq!(probe_image(b"P6 99999999999 1 255 "), None);
        assert_eq!(probe_image(b"P6 0 1 255 "), None);
        assert_eq!(probe_image(b"P6 1 1 65536 "), None);
        assert_eq!(probe_image(b"P62 1 255 "), None);
        assert_eq!(probe_image(b"P6 1 1 255# c\n\x01\x02\x03"), None);
        assert_eq!(probe_image(b"P6 # never ends"), None);
        assert_eq!(probe_image(b"P6 1 1 255"), None);
    }

    #[test]
    fn jpeg_segment_walk_is_bounded() {
        // A hundred tiny APP segments still probe; thousands hit
        // the segment cap instead of scanning without bound.
        let sof = jpeg_segment(0xC0, &[8, 0, 16, 0, 16, 1, 1, 0x11, 0]);
        let mut many = vec![0xFF, 0xD8];
        for _ in 0..100 {
            many.extend(jpeg_segment(0xE0, &[]));
        }
        many.extend(&sof);
        assert_eq!(probe_image(&many), info(ImageFormat::Jpeg, 16, 16));
        let mut hostile = vec![0xFF, 0xD8];
        for _ in 0..MAX_JPEG_SEGMENTS {
            hostile.extend(jpeg_segment(0xE0, &[]));
        }
        hostile.extend(&sof);
        assert_eq!(probe_image(&hostile), None);
    }

    #[test]
    fn limits_check_boundaries() {
        let limits = DecodeLimits::default();
        assert_eq!(limits, DecodeLimits::new(16_384, 16_384, 64 * 1024 * 1024));
        assert_eq!(
            limits.check(ImageInfo::new(ImageFormat::Png, 16_384, 4096)),
            Ok(())
        );
        assert_eq!(
            limits.check(ImageInfo::new(ImageFormat::Png, 16_385, 1)),
            Err(Error::CapacityOverflow)
        );
        assert_eq!(
            limits.check(ImageInfo::new(ImageFormat::Png, 1, 16_385)),
            Err(Error::CapacityOverflow)
        );
        // Each side fits but the pixel count does not.
        assert_eq!(
            limits.check(ImageInfo::new(ImageFormat::Png, 16_384, 16_384)),
            Err(Error::CapacityOverflow)
        );
        assert_eq!(
            limits.check(ImageInfo::new(ImageFormat::Png, 0, 1)),
            Err(Error::InvalidImage)
        );
        let small = DecodeLimits::default().with_max_pixels(4);
        assert_eq!(small.check_dimensions(2, 2), Ok(()));
        assert_eq!(small.check_dimensions(3, 2), Err(Error::CapacityOverflow));
        // Even unlimited policy cannot name an RGBA size that
        // overflows usize.
        let unlimited = DecodeLimits::new(u32::MAX, u32::MAX, u64::MAX);
        assert_eq!(
            unlimited.check_dimensions(u32::MAX, u32::MAX),
            Err(Error::CapacityOverflow)
        );
        assert_eq!(ImageInfo::new(ImageFormat::Png, 3, 2).pixel_count(), 6);
    }

    #[test]
    fn bmp_decode_exact_pixels() {
        let image = decode_image(&bmp_3x2(), DecodeLimits::default()).unwrap();
        assert_eq!((image.width(), image.height()), (3, 2));
        assert_eq!(image.pixels(), BMP_3X2_PIXELS);
        // 32 bpp top-down, rows in file order. A 40-byte header
        // declares no alpha mask, so the high byte is unused and
        // every texel is opaque whatever it holds.
        let raster = [
            30, 20, 10, 40, 70, 60, 50, 80, // top row BGRx
            1, 2, 3, 4, 5, 6, 7, 8, // bottom row BGRx
        ];
        let image = decode_image(&bmp(2, -2, 32, 0, &raster), DecodeLimits::default()).unwrap();
        assert_eq!(
            image.pixels(),
            [10, 20, 30, 255, 50, 60, 70, 255, 3, 2, 1, 255, 7, 6, 5, 255]
        );
        // The common writer shape: red with a zero high byte
        // decodes opaque, not invisible.
        let image =
            decode_image(&bmp(1, -1, 32, 0, &[0, 0, 255, 0]), DecodeLimits::default()).unwrap();
        assert_eq!(image.pixels(), [255, 0, 0, 255]);
        // BITMAPCOREHEADER 24 bpp, bottom-up, one row of padding.
        let mut core = Vec::from(*b"BM");
        core.extend_from_slice(&30_u32.to_le_bytes());
        core.extend_from_slice(&[0; 4]);
        core.extend_from_slice(&26_u32.to_le_bytes());
        core.extend_from_slice(&12_u32.to_le_bytes());
        core.extend_from_slice(&1_u16.to_le_bytes());
        core.extend_from_slice(&1_u16.to_le_bytes());
        core.extend_from_slice(&1_u16.to_le_bytes());
        core.extend_from_slice(&24_u16.to_le_bytes());
        core.extend_from_slice(&[9, 8, 7, 0xEE]);
        assert_eq!(probe_image(&core), info(ImageFormat::Bmp, 1, 1));
        let image = decode_image(&core, DecodeLimits::default()).unwrap();
        assert_eq!(image.pixels(), [7, 8, 9, 255]);
        // Trailing bytes past the raster are tolerated.
        let mut trailing = bmp_3x2();
        trailing.extend_from_slice(b"appended");
        let image = decode_image(&trailing, DecodeLimits::default()).unwrap();
        assert_eq!(image.pixels(), BMP_3X2_PIXELS);
    }

    #[test]
    fn bmp_decode_rejects_unsupported_and_truncated() {
        let limits = DecodeLimits::default();
        // RLE and bitfields compression, palette depth.
        assert_eq!(
            decode_image(&bmp(3, 2, 24, 1, &[0; 24]), limits).err(),
            Some(Error::InvalidImage)
        );
        assert_eq!(
            decode_image(&bmp(3, 2, 32, 3, &[0; 24]), limits).err(),
            Some(Error::InvalidImage)
        );
        assert_eq!(
            decode_image(&bmp(3, 2, 8, 0, &[0; 8]), limits).err(),
            Some(Error::InvalidImage)
        );
        // The 8 bpp header still probes; only decoding rejects it.
        assert_eq!(
            probe_image(&bmp(3, 2, 8, 0, &[0; 8])),
            info(ImageFormat::Bmp, 3, 2)
        );
        // Truncated raster and a data offset inside the header.
        let full = bmp_3x2();
        for len in 0..full.len() {
            assert!(decode_image(&full[..len], limits).is_err(), "prefix {len}");
        }
        let mut bad_offset = bmp_3x2();
        bad_offset[10] = 20;
        assert_eq!(
            decode_image(&bad_offset, limits).err(),
            Some(Error::InvalidImage)
        );
        let mut huge_offset = bmp_3x2();
        huge_offset[10..14].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(
            decode_image(&huge_offset, limits).err(),
            Some(Error::InvalidImage)
        );
        // BI_RGB ignores the RGB mask fields (valid only under
        // BI_BITFIELDS): swapped and zero masks still decode as
        // the fixed BGRA layout. Only a declared standard alpha
        // mask keeps the high byte; a zero or non-standard alpha
        // mask leaves the texel opaque.
        let v3 = |masks: [u32; 4]| {
            let mut bytes = Vec::from(*b"BM");
            bytes.extend_from_slice(&74_u32.to_le_bytes());
            bytes.extend_from_slice(&[0; 4]);
            bytes.extend_from_slice(&70_u32.to_le_bytes());
            bytes.extend_from_slice(&56_u32.to_le_bytes());
            bytes.extend_from_slice(&1_i32.to_le_bytes());
            bytes.extend_from_slice(&(-1_i32).to_le_bytes());
            bytes.extend_from_slice(&1_u16.to_le_bytes());
            bytes.extend_from_slice(&32_u16.to_le_bytes());
            bytes.extend_from_slice(&[0; 24]);
            for mask in masks {
                bytes.extend_from_slice(&mask.to_le_bytes());
            }
            bytes.extend_from_slice(&[30, 20, 10, 40]);
            bytes
        };
        let swapped = v3([0x0000_00FF, 0x0000_FF00, 0x00FF_0000, 0xFF00_0000]);
        let image = decode_image(&swapped, limits).unwrap();
        assert_eq!(image.pixels(), [10, 20, 30, 40]);
        let zero_masks = v3([0, 0, 0, 0]);
        let image = decode_image(&zero_masks, limits).unwrap();
        assert_eq!(image.pixels(), [10, 20, 30, 255]);
        let default_masks = v3([0x00FF_0000, 0x0000_FF00, 0x0000_00FF, 0xFF00_0000]);
        let image = decode_image(&default_masks, limits).unwrap();
        assert_eq!(image.pixels(), [10, 20, 30, 40]);
        let zero_alpha = v3([0x00FF_0000, 0x0000_FF00, 0x0000_00FF, 0]);
        let image = decode_image(&zero_alpha, limits).unwrap();
        assert_eq!(image.pixels(), [10, 20, 30, 255]);
        let stray_alpha = v3([0x00FF_0000, 0x0000_FF00, 0x0000_00FF, 0x00FF_0000]);
        let image = decode_image(&stray_alpha, limits).unwrap();
        assert_eq!(image.pixels(), [10, 20, 30, 255]);
    }

    #[test]
    fn ppm_decode_exact_pixels_and_comments() {
        let limits = DecodeLimits::default();
        let ppm = b"P6\n# a comment\n2 # width done\n1\n255\n\x0A\x14\x1E\x28\x32\x3C";
        let image = decode_image(ppm, limits).unwrap();
        assert_eq!((image.width(), image.height()), (2, 1));
        assert_eq!(image.pixels(), [10, 20, 30, 255, 40, 50, 60, 255]);
        let pgm = b"P5 2 2 255 \x00\x7F\x80\xFF";
        let image = decode_image(pgm, limits).unwrap();
        assert_eq!(
            image.pixels(),
            [
                0, 0, 0, 255, 127, 127, 127, 255, 128, 128, 128, 255, 255, 255, 255, 255
            ]
        );
        // Exactly one whitespace after maxval: the second newline
        // is the first raster byte, not a skipped delimiter.
        let image = decode_image(b"P6 1 1 255\n\n\x01\x02", limits).unwrap();
        assert_eq!(image.pixels(), [10, 1, 2, 255]);
        // Tabs and CRLF separate header tokens before maxval.
        let image = decode_image(b"P6\r\n1\t1\r\n255\n\x01\x02\x03", limits).unwrap();
        assert_eq!(image.pixels(), [1, 2, 3, 255]);
    }

    #[test]
    fn ppm_decode_rejects_bad_rasters() {
        let limits = DecodeLimits::default();
        // 16-bit maxval probes but does not decode natively.
        let wide = b"P6 1 1 65535 \x00\x01\x00\x02\x00\x03";
        assert_eq!(probe_image(wide), info(ImageFormat::Ppm, 1, 1));
        assert_eq!(decode_image(wide, limits).err(), Some(Error::InvalidImage));
        // Truncated and overlong rasters both fail; every prefix
        // of a valid file fails until the file is complete.
        let full = b"P6\n2 1\n255\n\x01\x02\x03\x04\x05\x06";
        for len in 0..full.len() {
            assert!(decode_image(&full[..len], limits).is_err(), "prefix {len}");
        }
        let mut overlong = full.to_vec();
        overlong.push(b'\n');
        assert_eq!(
            decode_image(&overlong, limits).err(),
            Some(Error::InvalidImage)
        );
    }

    #[test]
    fn decode_image_routes_compressed_formats_to_consumer() {
        let limits = DecodeLimits::default();
        for fixture in [png_1x1(), jpeg(), gif(b"GIF89a", 2, 3)] {
            assert_eq!(
                decode_image(&fixture, limits).err(),
                Some(Error::InvalidImage)
            );
        }
        let vp8x = webp(b"VP8X", &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(decode_image(&vp8x, limits).err(), Some(Error::InvalidImage));
        assert_eq!(
            decode_image(b"junk", limits).err(),
            Some(Error::InvalidImage)
        );
        // Limits are checked before format support: an oversized
        // PNG is a capacity failure, not an unsupported format.
        let huge = png(16_384, 16_384, 8, 6);
        assert_eq!(
            decode_image(&huge, limits).err(),
            Some(Error::CapacityOverflow)
        );
        let hostile_bmp = bmp(i32::MAX, i32::MAX, 24, 0, &[]);
        assert_eq!(
            decode_image(&hostile_bmp, limits).err(),
            Some(Error::CapacityOverflow)
        );
    }

    #[test]
    fn decode_with_enforces_limits_before_calling_decoder() {
        let calls = Cell::new(0_u32);
        let decoder = |_bytes: &[u8], _limits: DecodeLimits| {
            calls.set(calls.get() + 1);
            Image::from_vec(1, 1, vec![0; 4])
        };
        let decoder: &dyn ImageDecoder = &decoder;
        // Oversized probed header: rejected, decoder never runs.
        let huge = png(16_384, 16_384, 8, 6);
        assert_eq!(
            decode_image_with(decoder, &huge, DecodeLimits::default()).err(),
            Some(Error::CapacityOverflow)
        );
        assert_eq!(calls.get(), 0);
        // Within limits: the decoder runs and its output stands.
        let image = decode_image_with(decoder, &png_1x1(), DecodeLimits::default()).unwrap();
        assert_eq!((image.width(), image.height()), (1, 1));
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn decode_with_validates_decoder_output() {
        // Output dimensions disagreeing with the probed header.
        let mismatch = |_bytes: &[u8], _limits: DecodeLimits| Image::from_vec(2, 2, vec![0; 16]);
        assert_eq!(
            decode_image_with(&mismatch, &png_1x1(), DecodeLimits::default()).err(),
            Some(Error::InvalidImage)
        );
        // A decoder error propagates unchanged.
        let failing = |_bytes: &[u8], _limits: DecodeLimits| Err(Error::OutOfMemory);
        assert_eq!(
            decode_image_with(&failing, &png_1x1(), DecodeLimits::default()).err(),
            Some(Error::OutOfMemory)
        );
        // Unknown format passes through to the decoder, and its
        // output is still held to the limits.
        let unknown = |_bytes: &[u8], _limits: DecodeLimits| Image::from_vec(3, 1, vec![0; 12]);
        let image = decode_image_with(&unknown, b"XXXX....", DecodeLimits::default()).unwrap();
        assert_eq!((image.width(), image.height()), (3, 1));
        let tight = DecodeLimits::default().with_max_width(2);
        assert_eq!(
            decode_image_with(&unknown, b"XXXX....", tight).err(),
            Some(Error::CapacityOverflow)
        );
        // A struct decoder works through the same object-safe path.
        struct Solid;
        impl ImageDecoder for Solid {
            fn decode(&self, _bytes: &[u8], limits: DecodeLimits) -> DrawResult<Image> {
                limits.check_dimensions(1, 1)?;
                Image::from_vec(1, 1, vec![9, 8, 7, 6])
            }
        }
        let image = decode_image_with(&Solid, &jpeg(), DecodeLimits::default()).err();
        // The JPEG header says 640x480, so a 1x1 answer mismatches.
        assert_eq!(image, Some(Error::InvalidImage));
        let image = decode_image_with(&Solid, b"unknown", DecodeLimits::default()).unwrap();
        assert_eq!(image.pixels(), [9, 8, 7, 6]);
    }

    #[test]
    fn repeated_decode_cycles_are_stable() {
        let limits = DecodeLimits::default();
        let bmp = bmp_3x2();
        let ppm = b"P6\n2 1\n255\n\x01\x02\x03\x04\x05\x06";
        for _ in 0..100 {
            assert_eq!(probe_image(&bmp), info(ImageFormat::Bmp, 3, 2));
            let image = decode_image(&bmp, limits).unwrap();
            assert_eq!(image.pixels(), BMP_3X2_PIXELS);
            let image = decode_image(ppm, limits).unwrap();
            assert_eq!(image.pixels(), [1, 2, 3, 255, 4, 5, 6, 255]);
            assert_eq!(probe_image(&jpeg()), info(ImageFormat::Jpeg, 640, 480));
        }
    }
}
