//! Wayland BMP and Windows DIBV5 share one top-down BGRA raster.
use super::{MAX_PAYLOAD, check_payload};
use crate::{DecodeLimits, DrawResult, Error, Image};

const FILE: usize = 14;
const V5: usize = 124;
const MASKS: [u32; 4] = [0xff0000, 0xff00, 0xff, 0xff000000];

fn header(bytes: &mut [u8], offset: usize) {
    bytes[..2].copy_from_slice(b"BM");
    let len = bytes.len() as u32;
    bytes[2..6].copy_from_slice(&len.to_le_bytes());
    bytes[10..14].copy_from_slice(&(offset as u32).to_le_bytes());
}

pub(in crate::platform) fn encode(image: &Image) -> DrawResult<Vec<u8>> {
    let len = image
        .pixels()
        .len()
        .checked_add(FILE + V5)
        .ok_or(Error::Clipboard)?;
    check_payload(len)?;
    let mut data = crate::try_vec_filled(len, 0u8)?;
    header(&mut data, FILE + V5);
    let dib = &mut data[FILE..];
    dib[..4].copy_from_slice(&(V5 as u32).to_le_bytes());
    dib[4..8].copy_from_slice(&image.width().to_le_bytes());
    dib[8..12].copy_from_slice(&(-(image.height() as i32)).to_le_bytes());
    dib[12..16].copy_from_slice(&[1, 0, 32, 0]);
    dib[20..24].copy_from_slice(&(image.pixels().len() as u32).to_le_bytes());
    for (dst, mask) in dib[40..56].as_chunks_mut::<4>().0.iter_mut().zip(MASKS) {
        *dst = mask.to_le_bytes();
    }
    dib[56..60].copy_from_slice(&0x73524742u32.to_le_bytes());
    for (pixel, &[r, g, b, a]) in dib[V5..]
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(image.pixels().as_chunks::<4>().0)
    {
        *pixel = [b, g, r, a];
    }
    Ok(data)
}
pub(in crate::platform) fn decode(data: &[u8]) -> DrawResult<Image> {
    check_payload(data.len())?;
    if !data.starts_with(b"BM") {
        return Err(Error::Clipboard);
    }
    crate::decode_image(
        data,
        DecodeLimits::new(i32::MAX as u32, i32::MAX as u32, (MAX_PAYLOAD / 4) as u64),
    )
    .map_err(|_| Error::Clipboard)
}
#[cfg(any(windows, test))]
pub(in crate::platform) fn from_dib(data: &[u8]) -> DrawResult<Image> {
    let len = FILE.checked_add(data.len()).ok_or(Error::Clipboard)?;
    check_payload(len)?;
    let Some(size) = data
        .first_chunk::<4>()
        .map(|v| u32::from_le_bytes(*v) as usize)
    else {
        return Err(Error::Clipboard);
    };
    if !matches!(size, 40 | 52 | 56 | 108 | 124) || size > data.len() || data[32..36] != [0; 4] {
        return Err(Error::Clipboard);
    }
    let mut bmp = crate::try_vec_filled(len, 0u8)?;
    header(&mut bmp, FILE + size);
    bmp[FILE..].copy_from_slice(data);
    if data[16..20] == 3u32.to_le_bytes() {
        if size < 56
            || data[14..16] != 32u16.to_le_bytes()
            || data[40..56]
                .as_chunks::<4>()
                .0
                .iter()
                .map(|v| u32::from_le_bytes(*v))
                .ne(MASKS)
        {
            return Err(Error::Clipboard);
        }
        bmp[FILE + 16..FILE + 20].fill(0);
    }
    decode(&bmp)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn raster_keeps_alpha_orientation_and_padding_bounds() {
        let rgba = [1, 2, 3, 0, 5, 6, 7, 128, 8, 9, 10, 255, 11, 12, 13, 17];
        let image = Image::new(2, 2, &rgba).unwrap();
        let bytes = encode(&image).unwrap();
        assert_eq!(decode(&bytes).unwrap().pixels(), rgba);
        assert_eq!(from_dib(&bytes[FILE..]).unwrap().pixels(), rgba);
        for end in FILE..bytes.len() {
            assert!(from_dib(&bytes[FILE..end]).is_err());
        }
    }
}
