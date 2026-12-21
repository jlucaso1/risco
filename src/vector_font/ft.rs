#[cfg(windows)]
use super::try_vec_filled;
use super::{DrawResult, Error, GLYPH_MARGIN, MAX_ATLAS_DIMENSION, SUBPIXEL_SCALE, reserve_exact};
use std::{
    ffi::CString,
    os::raw::{c_char, c_int, c_long, c_short, c_ulong, c_ushort, c_void},
    path::Path,
};

// FreeType constants, checked against the system headers.
const FT_LOAD_RENDER: c_int = 1 << 2;
const FT_PIXEL_MODE_GRAY: u8 = 2;

pub(super) struct StagedGlyph {
    pub(super) ch: char,
    pub(super) index: u32,
    pub(super) advance: f32,
    pub(super) bearing_x: i32,
    pub(super) bearing_top: i32,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) gray: Vec<u8>,
}

// FreeType declarations. Only the fields read here are named. The structs
// are prefixes of the C layouts in the system headers, with the offsets
// asserted below on 64 bit Linux.
#[allow(dead_code)]
#[repr(C)]
#[derive(Clone, Copy)]
struct FtVector {
    x: c_long,
    y: c_long,
}

#[allow(dead_code)]
#[repr(C)]
#[derive(Clone, Copy)]
struct FtBitmap {
    rows: u32,
    width: u32,
    pitch: c_int,
    buffer: *mut u8,
    num_grays: c_ushort,
    pixel_mode: u8,
    palette_mode: u8,
    palette: *mut c_void,
}

#[allow(dead_code)]
#[repr(C)]
#[derive(Clone, Copy)]
struct FtGlyphMetrics {
    width: c_long,
    height: c_long,
    hori_bearing_x: c_long,
    hori_bearing_y: c_long,
    hori_advance: c_long,
    vert_bearing_x: c_long,
    vert_bearing_y: c_long,
    vert_advance: c_long,
}

#[allow(dead_code)]
#[repr(C)]
struct FtGlyphSlotRec {
    library: *mut c_void,
    face: *mut FtFaceRec,
    next: *mut FtGlyphSlotRec,
    glyph_index: u32,
    generic: [*mut c_void; 2],
    metrics: FtGlyphMetrics,
    linear_hori_advance: c_long,
    linear_vert_advance: c_long,
    advance: FtVector,
    format: c_int,
    bitmap: FtBitmap,
    bitmap_left: c_int,
    bitmap_top: c_int,
}

#[allow(dead_code)]
#[repr(C)]
#[derive(Clone, Copy)]
struct FtSizeMetrics {
    x_ppem: c_ushort,
    y_ppem: c_ushort,
    x_scale: c_long,
    y_scale: c_long,
    ascender: c_long,
    descender: c_long,
    height: c_long,
    max_advance: c_long,
}

#[allow(dead_code)]
#[repr(C)]
struct FtSizeRec {
    face: *mut FtFaceRec,
    generic: [*mut c_void; 2],
    metrics: FtSizeMetrics,
    internal: *mut c_void,
}

#[allow(dead_code)]
#[repr(C)]
struct FtGeneric {
    data: *mut c_void,
    finalizer: *mut c_void,
}

#[allow(dead_code)]
#[repr(C)]
struct FtFaceRec {
    num_faces: c_long,
    face_index: c_long,
    face_flags: c_long,
    style_flags: c_long,
    num_glyphs: c_long,
    family_name: *const c_char,
    style_name: *const c_char,
    num_fixed_sizes: c_int,
    available_sizes: *mut c_void,
    num_charmaps: c_int,
    charmaps: *mut c_void,
    generic: FtGeneric,
    bbox: [c_long; 4],
    units_per_em: c_ushort,
    ascender: c_short,
    descender: c_short,
    height: c_short,
    max_advance_width: c_short,
    max_advance_height: c_short,
    underline_position: c_short,
    underline_thickness: c_short,
    glyph: *mut FtGlyphSlotRec,
    size: *mut FtSizeRec,
}

#[cfg(target_pointer_width = "64")]
const _: () = {
    use std::mem::{offset_of, size_of};
    // FT_Long follows C long, which stays 32 bits on Win64.
    let long = size_of::<c_long>();
    assert!(size_of::<FtVector>() == 2 * long && offset_of!(FtVector, y) == long);
    assert!(size_of::<FtBitmap>() == 40);
    assert!(offset_of!(FtBitmap, pitch) == 8);
    assert!(offset_of!(FtBitmap, buffer) == 16);
    assert!(offset_of!(FtBitmap, pixel_mode) == 26);
    assert!(size_of::<FtGlyphMetrics>() == 8 * long);
    assert!(offset_of!(FtGlyphMetrics, hori_advance) == 4 * long);
    assert!(offset_of!(FtGlyphSlotRec, metrics) == 48);
    assert!(offset_of!(FtGlyphSlotRec, bitmap) == if cfg!(windows) { 104 } else { 152 });
    assert!(offset_of!(FtGlyphSlotRec, bitmap_left) == offset_of!(FtGlyphSlotRec, bitmap) + 40);
    assert!(size_of::<FtSizeMetrics>() == 7 * long);
    assert!(offset_of!(FtSizeMetrics, ascender) == 3 * long);
    assert!(offset_of!(FtSizeRec, metrics) == 24);
    assert!(offset_of!(FtFaceRec, glyph) == if cfg!(windows) { 120 } else { 152 });
    assert!(offset_of!(FtFaceRec, size) == offset_of!(FtFaceRec, glyph) + 8);
};

#[cfg_attr(windows, link(name = "freetype", kind = "raw-dylib"))]
#[cfg_attr(not(windows), link(name = "freetype"))]
unsafe extern "C" {
    fn FT_Init_FreeType(library: *mut *mut c_void) -> c_int;
    fn FT_Done_FreeType(library: *mut c_void) -> c_int;
    fn FT_New_Face(
        library: *mut c_void,
        filepathname: *const c_char,
        face_index: c_long,
        aface: *mut *mut FtFaceRec,
    ) -> c_int;
    #[cfg(windows)]
    fn FT_New_Memory_Face(
        library: *mut c_void,
        data: *const u8,
        size: c_long,
        face_index: c_long,
        out: *mut *mut FtFaceRec,
    ) -> c_int;
    fn FT_Done_Face(face: *mut FtFaceRec) -> c_int;
    fn FT_Set_Pixel_Sizes(face: *mut FtFaceRec, width: u32, height: u32) -> c_int;
    fn FT_Get_Char_Index(face: *mut FtFaceRec, charcode: c_ulong) -> u32;
    fn FT_Load_Glyph(face: *mut FtFaceRec, glyph_index: u32, load_flags: c_int) -> c_int;
    fn FT_Get_Kerning(
        face: *mut FtFaceRec,
        left_glyph: u32,
        right_glyph: u32,
        kern_mode: u32,
        akerning: *mut FtVector,
    ) -> c_int;
}

pub(super) struct Library(*mut c_void);

impl Library {
    pub(super) fn init() -> DrawResult<Self> {
        let mut ptr: *mut c_void = std::ptr::null_mut();
        // SAFETY: `ptr` is a valid out slot for the new library handle.
        let status = unsafe { FT_Init_FreeType(&mut ptr) };
        if status != 0 || ptr.is_null() {
            return Err(Error::InvalidFont);
        }
        Ok(Self(ptr))
    }
}

impl Drop for Library {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the handle was created by FT_Init_FreeType and the
            // face that borrowed it is dropped before this guard.
            unsafe {
                FT_Done_FreeType(self.0);
            }
        }
    }
}

pub(super) struct Face {
    raw: *mut FtFaceRec,
    #[cfg(windows)]
    _data: Option<Vec<u8>>,
}

impl Face {
    pub(super) fn new(library: &Library, path: &Path) -> DrawResult<Self> {
        let mut ptr = std::ptr::null_mut();
        #[cfg(windows)]
        if !path.as_os_str().as_encoded_bytes().is_ascii() {
            // FreeType's Windows stream opens ANSI paths. Rust opens Unicode
            // paths natively and the face must own the bytes until FT_Done_Face.
            use std::io::Read;
            let mut file = std::fs::File::open(path).map_err(|_| Error::InvalidFont)?;
            let len = file.metadata().map_err(|_| Error::InvalidFont)?.len();
            let len = c_long::try_from(len).map_err(|_| Error::InvalidFont)?;
            let mut data = try_vec_filled(len as usize, 0)?;
            file.read_exact(&mut data).map_err(|_| Error::InvalidFont)?;
            // SAFETY: The live library and boxed face share a lifetime. Moving
            // the Vec into the guard leaves its allocation at a stable address.
            let status = unsafe { FT_New_Memory_Face(library.0, data.as_ptr(), len, 0, &mut ptr) };
            if status != 0 || ptr.is_null() {
                return Err(Error::InvalidFont);
            }
            return Ok(Self {
                raw: ptr,
                _data: Some(data),
            });
        }
        let path =
            CString::new(path.as_os_str().as_encoded_bytes()).map_err(|_| Error::InvalidFont)?;
        // SAFETY: The NUL-terminated path stays live through opening the face.
        let status = unsafe { FT_New_Face(library.0, path.as_ptr(), 0, &mut ptr) };
        if status != 0 || ptr.is_null() {
            return Err(Error::InvalidFont);
        }
        Ok(Self {
            raw: ptr,
            #[cfg(windows)]
            _data: None,
        })
    }
}

impl Drop for Face {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: the handle was created by FT_New_Face and is owned
            // by this guard alone.
            unsafe {
                FT_Done_Face(self.raw);
            }
        }
    }
}

impl Face {
    pub(super) fn set_pixel_sizes(&self, pixel_size: u32) -> bool {
        // SAFETY: the face was created by FT_New_Face and is still owned.
        unsafe { FT_Set_Pixel_Sizes(self.raw, 0, pixel_size) == 0 }
    }

    pub(super) fn raw_metrics(&self) -> Option<(c_long, c_long, c_long)> {
        // SAFETY: a usable face always carries its size and glyph slot.
        unsafe {
            let size = (*self.raw).size;
            if size.is_null() || (*self.raw).glyph.is_null() {
                return None;
            }
            let metrics = (*size).metrics;
            Some((metrics.ascender, metrics.descender, metrics.height))
        }
    }

    pub(super) fn kern(&self, left: u32, right: u32) -> Option<f32> {
        let mut pair = FtVector { x: 0, y: 0 };
        // SAFETY: both indices came from FT_Get_Char_Index on this face.
        // The font is confined to one thread, and no other borrow of the
        // face is live while a scan runs.
        let status = unsafe { FT_Get_Kerning(self.raw, left, right, 0, &mut pair) };
        (status == 0).then_some(pair.x as f32 / SUBPIXEL_SCALE)
    }

    pub(super) fn char_index(&self, ch: char) -> u32 {
        // SAFETY: the face stays alive for the call.
        unsafe { FT_Get_Char_Index(self.raw, ch as c_ulong) }
    }

    pub(super) fn load_glyph(&self, ch: char, area_left: &mut usize) -> DrawResult<StagedGlyph> {
        let index = self.char_index(ch);
        if index == 0 {
            return Err(Error::InvalidFont);
        }
        self.load_glyph_index(
            index,
            ch,
            area_left,
            (MAX_ATLAS_DIMENSION, MAX_ATLAS_DIMENSION),
        )
    }

    /// Rasterize one already resolved glyph index. `ch` only labels
    /// the staged glyph. A cell over `max_cell` (margin included)
    /// fails before its bitmap is copied, so a caller with a bounded
    /// atlas page never stages a glyph that cannot fit it.
    pub(super) fn load_glyph_index(
        &self,
        index: u32,
        ch: char,
        area_left: &mut usize,
        max_cell: (u32, u32),
    ) -> DrawResult<StagedGlyph> {
        if index == 0 {
            return Err(Error::InvalidFont);
        }
        // SAFETY: the face stays alive for the whole call, and each load is
        // finished before the slot is read again for the next character.
        let status = unsafe { FT_Load_Glyph(self.raw, index, FT_LOAD_RENDER) };
        if status != 0 {
            return Err(Error::InvalidFont);
        }
        // SAFETY: the slot pointer is owned by the face. The fields copied
        // here stay valid until the next load on this face.
        let (advance_raw, bearing_x, bearing_top, bitmap) = unsafe {
            let slot = (*self.raw).glyph;
            if slot.is_null() {
                return Err(Error::InvalidFont);
            }
            (
                (*slot).metrics.hori_advance,
                (*slot).bitmap_left,
                (*slot).bitmap_top,
                (*slot).bitmap,
            )
        };
        let advance = advance_raw as f32 / SUBPIXEL_SCALE;
        if !advance.is_finite() {
            return Err(Error::InvalidFont);
        }
        let (width, height) = (bitmap.width, bitmap.rows);
        let (width, height, gray) = if width == 0 && height == 0 {
            (0, 0, Vec::new())
        } else {
            let cell_w = width.checked_add(2 * GLYPH_MARGIN);
            let cell_h = height.checked_add(2 * GLYPH_MARGIN);
            if width == 0
                || height == 0
                || width > MAX_ATLAS_DIMENSION
                || height > MAX_ATLAS_DIMENSION
                || !cell_w.is_some_and(|cell| cell <= max_cell.0)
                || !cell_h.is_some_and(|cell| cell <= max_cell.1)
                || bitmap.pixel_mode != FT_PIXEL_MODE_GRAY
                || bitmap.buffer.is_null()
                || !(2..=256).contains(&bitmap.num_grays)
            {
                return Err(Error::InvalidFont);
            }
            // Bound the tight copy before allocating it. The caller budget is
            // the atlas texel count, so the staged total stays bounded too.
            let area = (width as usize)
                .checked_mul(height as usize)
                .ok_or(Error::InvalidFont)?;
            if area > *area_left {
                return Err(Error::InvalidFont);
            }
            // SAFETY: the rasterizer owns this buffer for the glyph slot and its
            // allocation spans one stride per row. The slot stays untouched
            // until the copy finishes. Only live width bytes per row get sliced.
            let gray = unsafe {
                unpack_gray_ptr(bitmap.buffer, width, height, bitmap.pitch, bitmap.num_grays)
            }?;
            *area_left -= area;
            (width, height, gray)
        };
        Ok(StagedGlyph {
            ch,
            index,
            advance,
            bearing_x,
            bearing_top,
            width,
            height,
            gray,
        })
    }
}

fn checked_stride(pitch: i32, width: u32) -> DrawResult<(i64, usize)> {
    // Widen before negating, then take the absolute value checked.
    let pitch = i64::from(pitch);
    let stride = pitch.checked_abs().ok_or(Error::InvalidFont)?;
    if pitch == 0 || stride < i64::from(width) {
        return Err(Error::InvalidFont);
    }
    let stride = usize::try_from(stride).map_err(|_| Error::InvalidFont)?;
    Ok((pitch, stride))
}

/// Bytes from the buffer start to the last live pixel of the last row.
fn row_span(width: u32, height: u32, stride: usize) -> DrawResult<usize> {
    (height as usize - 1)
        .checked_mul(stride)
        .and_then(|skip| skip.checked_add(width as usize))
        .ok_or(Error::InvalidFont)
}

fn physical_row(row: usize, height: u32, pitch: i64) -> usize {
    if pitch < 0 {
        height as usize - 1 - row
    } else {
        row
    }
}

/// Append one live row. Samples scale from `0..num_grays` to `0..255`.
fn push_row(out: &mut Vec<u8>, bytes: &[u8], num_grays: u16) -> DrawResult<()> {
    if num_grays == 256 {
        out.extend_from_slice(bytes);
        return Ok(());
    }
    let top = u32::from(num_grays - 1);
    for &sample in bytes {
        if u16::from(sample) >= num_grays {
            return Err(Error::InvalidFont);
        }
        out.push((u32::from(sample) * 255 / top) as u8);
    }
    Ok(())
}

/// Copy tight rows from physical storage held in a slice. Negative
/// pitch stores the bottom logical row first, so logical row `r` sits
/// at physical row `height - 1 - r`. Stepping by the signed pitch from
/// the buffer start would read before the buffer.
#[cfg(test)]
fn unpack_gray(
    physical: &[u8],
    width: u32,
    height: u32,
    pitch: i32,
    num_grays: u16,
) -> DrawResult<Vec<u8>> {
    if width == 0 || height == 0 || !(2..=256).contains(&num_grays) {
        return Err(Error::InvalidFont);
    }
    let (_, stride) = checked_stride(pitch, width)?;
    if physical.len() < row_span(width, height, stride)? {
        return Err(Error::InvalidFont);
    }
    // SAFETY: The input slice covers the complete checked span.
    unsafe { unpack_gray_ptr(physical.as_ptr(), width, height, pitch, num_grays) }
}

/// Copy a raw FreeType bitmap. Only the live `width` bytes of
/// each row become a slice. Padding bytes may be uninitialized, so no
/// slice ever covers the full span.
///
/// # Safety
/// `buffer` must stay valid for the checked span for the call. FreeType
/// glyph slots meet this until the next load on the face.
unsafe fn unpack_gray_ptr(
    buffer: *const u8,
    width: u32,
    height: u32,
    pitch: i32,
    num_grays: u16,
) -> DrawResult<Vec<u8>> {
    if width == 0 || height == 0 || !(2..=256).contains(&num_grays) {
        return Err(Error::InvalidFont);
    }
    let (pitch, stride) = checked_stride(pitch, width)?;
    // One span calculation bounds every row offset below.
    let span = row_span(width, height, stride)?;
    if isize::try_from(span).is_err() {
        return Err(Error::InvalidFont);
    }
    let mut gray: Vec<u8> = Vec::new();
    let area = (width as usize)
        .checked_mul(height as usize)
        .ok_or(Error::InvalidFont)?;
    reserve_exact(&mut gray, area)?;
    for row in 0..height as usize {
        let start = physical_row(row, height, pitch)
            .checked_mul(stride)
            .ok_or(Error::InvalidFont)?;
        // SAFETY: `start` is below the checked span, and the buffer is
        // valid for that span by the caller contract. The first `width`
        // bytes at that offset are live pixels.
        let bytes = unsafe { std::slice::from_raw_parts(buffer.add(start), width as usize) };
        push_row(&mut gray, bytes, num_grays)?;
    }
    Ok(gray)
}

#[cfg(test)]
mod tests {
    #[test]
    fn negative_pitch_reads_physical_rows_in_reverse() {
        use super::unpack_gray;
        // Logical rows top to bottom are [1,2], [3,4], [5,6] with one
        // padding byte per row. Positive pitch stores them in that order.
        let down = [1, 2, 99, 3, 4, 99, 5, 6, 99];
        assert_eq!(
            unpack_gray(&down, 2, 3, 3, 256).unwrap(),
            vec![1, 2, 3, 4, 5, 6]
        );
        // Negative pitch stores the bottom logical row at the buffer
        // start. Reading row * pitch would step before the buffer.
        let up = [5, 6, 99, 3, 4, 99, 1, 2, 99];
        assert_eq!(
            unpack_gray(&up, 2, 3, -3, 256).unwrap(),
            vec![1, 2, 3, 4, 5, 6]
        );
        // Rejections happen before any row is copied.
        assert!(unpack_gray(&up, 2, 3, 0, 256).is_err());
        assert!(unpack_gray(&up, 4, 3, 3, 256).is_err());
        assert!(unpack_gray(&up[..5], 2, 3, -3, 256).is_err());
        assert!(unpack_gray(&up, 2, 3, -3, 4).is_err());
        assert!(unpack_gray(&up, 2, 3, -3, 0).is_err());
        assert!(unpack_gray(&up, 2, 3, -3, 257).is_err());
        // Samples below 256 grey levels scale to the full 0..255 range.
        assert_eq!(
            unpack_gray(&[0, 1, 2, 3], 2, 2, 2, 4).unwrap(),
            vec![0, 85, 170, 255]
        );
        assert_eq!(unpack_gray(&[0, 3], 2, 1, -2, 4).unwrap(), vec![0, 255]);
    }
}
