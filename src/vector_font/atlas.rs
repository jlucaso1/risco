use super::ft::StagedGlyph;
use super::{DrawResult, Error, GLYPH_MARGIN, MAX_ATLAS_DIMENSION, reserve_exact};

pub(super) struct PackedAtlas {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) positions: Vec<(u32, u32)>,
}

pub(super) fn cell_size(glyph: &StagedGlyph) -> (u32, u32) {
    if glyph.width == 0 {
        (0, 0)
    } else {
        (
            glyph.width + 2 * GLYPH_MARGIN,
            glyph.height + 2 * GLYPH_MARGIN,
        )
    }
}

/// One shelf walk at `width`. `place` sees each cell origin and can
/// abort by returning false. Returns the used height, or None when a
/// checked sum overflows, a cell exceeds the width or cap, or `place`
/// aborts. Used height never shrinks, so passing the cap ends early.
fn walk(
    staged: &[StagedGlyph],
    width: u32,
    cap: u32,
    mut place: impl FnMut(usize, u32, u32) -> bool,
) -> Option<u32> {
    let (mut x, mut y, mut row_height) = (0u32, 0u32, 0u32);
    for (index, glyph) in staged.iter().enumerate() {
        let (cell_w, cell_h) = cell_size(glyph);
        if cell_w == 0 {
            if !place(index, 0, 0) {
                return None;
            }
            continue;
        }
        if x > 0 {
            let end = x.checked_add(cell_w)?;
            if end > width {
                x = 0;
                y = y.checked_add(row_height)?;
                row_height = 0;
            }
        }
        let right = x.checked_add(cell_w)?;
        if right > width || !place(index, x, y) {
            return None;
        }
        x = right;
        row_height = row_height.max(cell_h);
        if y.checked_add(row_height)? > cap {
            return None;
        }
    }
    y.checked_add(row_height)
}

/// Shelf height at `width`, or None when it passes `cap` or a checked
/// sum overflows. Used height never shrinks, so passing the cap ends
/// the trial early.
fn shelf_height(staged: &[StagedGlyph], width: u32, cap: u32) -> Option<u32> {
    walk(staged, width, cap, |_, _, _| true)
}

/// Shelf pack over the power-of-two widths that fit the widest cell,
/// keeping the smallest area, then the squarest shape. Glyphs keep
/// charset order, which keeps the atlas stable between runs of the
/// same inputs. Returns the atlas size and one cell origin per staged
/// glyph.
pub(super) fn pack(staged: &[StagedGlyph]) -> DrawResult<PackedAtlas> {
    let widest = staged.iter().map(|g| cell_size(g).0).max().unwrap_or(0);
    let mut positions: Vec<(u32, u32)> = Vec::new();
    reserve_exact(&mut positions, staged.len())?;
    if widest == 0 {
        positions.resize(staged.len(), (0, 0));
        return Ok(PackedAtlas {
            width: 1,
            height: 1,
            positions,
        });
    }
    if widest > MAX_ATLAS_DIMENSION {
        return Err(Error::InvalidFont);
    }
    // Try the powers of two that can hold the widest cell, at most
    // twelve widths, and keep the smallest area. Ties prefer the
    // squarer atlas, then the narrower one. Shelf height is not
    // monotone in width, so no bound from other widths is trusted.
    // The trials allocate nothing and stop at the atlas height cap.
    let mut best: Option<(u64, u32, u32, u32)> = None;
    let mut width = widest.next_power_of_two();
    while width <= MAX_ATLAS_DIMENSION {
        if let Some(height) = shelf_height(staged, width, MAX_ATLAS_DIMENSION)
            && height > 0
        {
            let area = u64::from(width) * u64::from(height);
            let score = (area, width.abs_diff(height), width, height);
            if best.is_none_or(|current| score < current) {
                best = Some(score);
            }
        }
        match width.checked_mul(2) {
            Some(next) => width = next,
            None => break,
        }
    }
    let (_, _, width, height) = best.ok_or(Error::InvalidFont)?;
    // Place once at the winning width. Every coordinate is checked
    // against the atlas before it is recorded.
    positions.resize(staged.len(), (0, 0));
    let placed_height = walk(staged, width, MAX_ATLAS_DIMENSION, |index, x, y| {
        positions[index] = (x, y);
        true
    });
    if placed_height != Some(height) {
        return Err(Error::InvalidFont);
    }
    Ok(PackedAtlas {
        width,
        height,
        positions,
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn pack_minimizes_area_and_keeps_cells_inside_and_disjoint() {
        use super::{StagedGlyph, pack};
        let glyph = |ch: char, width: u32, height: u32| StagedGlyph {
            ch,
            index: 1,
            advance: 1.,
            bearing_x: 0,
            bearing_top: 0,
            width,
            height,
            gray: vec![0; (width * height) as usize],
        };
        let staged = vec![
            glyph('a', 10, 12),
            glyph('b', 30, 5),
            glyph('c', 0, 0),
            glyph('d', 7, 20),
            glyph('e', 16, 16),
        ];
        let packed = pack(&staged).unwrap();
        assert_eq!(packed.positions.len(), staged.len());
        assert!(packed.width >= 32 && packed.height >= 22);
        assert!(packed.width <= super::MAX_ATLAS_DIMENSION);
        assert!(packed.height <= super::MAX_ATLAS_DIMENSION);
        // Independent brute force over the power-of-two widths that
        // fit the widest cell must not beat the chosen area, and the
        // chosen width is itself a power of two.
        assert!(packed.width.is_power_of_two(), "width {}", packed.width);
        let cells: Vec<(u32, u32)> = staged.iter().map(super::cell_size).collect();
        let widest = cells.iter().map(|c| c.0).max().unwrap();
        let mut best_area = u64::MAX;
        let mut width = widest.next_power_of_two();
        while width <= super::MAX_ATLAS_DIMENSION {
            let (mut x, mut y, mut row) = (0u32, 0u32, 0u32);
            for &(w, h) in &cells {
                if w == 0 {
                    continue;
                }
                if x > 0 && x + w > width {
                    y += row;
                    x = 0;
                    row = 0;
                }
                x += w;
                row = row.max(h);
            }
            let height = y + row;
            if height <= super::MAX_ATLAS_DIMENSION && height > 0 {
                best_area = best_area.min(u64::from(width) * u64::from(height));
            }
            width *= 2;
        }
        assert_eq!(
            u64::from(packed.width) * u64::from(packed.height),
            best_area,
            "pack did not choose a minimum area power-of-two width"
        );
        // Every cell sits inside the atlas and no two cells overlap.
        let mut placed: Vec<(u32, u32, u32, u32)> = Vec::new();
        for (&(w, h), &(x, y)) in cells.iter().zip(&packed.positions) {
            if w == 0 {
                continue;
            }
            assert!(x + w <= packed.width && y + h <= packed.height);
            for &(px, py, pw, ph) in &placed {
                assert!(
                    x + w <= px || px + pw <= x || y + h <= py || py + ph <= y,
                    "cells overlap at ({x},{y})"
                );
            }
            placed.push((x, y, w, h));
        }
        // All empty glyphs fit in a 1 by 1 atlas.
        let empty = pack(&[glyph(' ', 0, 0)]).unwrap();
        assert_eq!((empty.width, empty.height), (1, 1));
    }
}
