//! Tile streaming for documents too large to hold as pixels,
//! behind the `tiles` feature. Callers who never enable it
//! compile none of this, and the existing surfaces keep their
//! exact paths.
//!
//! The contract splits the work three ways. The caller owns the
//! document and implements [`TileProvider`]: given one [`Tile`]
//! and a tile-sized [`SurfaceMut`], it draws that tile's content
//! in tile-local coordinates, culling and translating its scene
//! itself. Risco owns the schedule: a [`TileRenderer`] holds one
//! reusable tile buffer and one dirty bit per tile, asks the
//! provider for dirty tiles only, and hands each composed tile
//! to a sink closure that copies, uploads or stores it before
//! the buffer is reused for the next tile. Neither side ever
//! allocates the document's pixels, so a document of any size
//! streams through a buffer of one tile plus one bit per tile.
//!
//! A document that fits in one tile is the degenerate case, not
//! a special path: the single buffer is the whole image, the
//! provider draws through the same [`SurfaceMut`] rasterizer a
//! direct caller uses, and the sink receives the same packed
//! bytes an [`Offscreen`] of that size holds. The tests pin
//! that byte identity, and the assembled tiles of a larger
//! document against the whole-image render.
//!
//! [`Offscreen`]: crate::Offscreen

use crate::{DrawResult, Error, PixelFormat, SurfaceMut, checked_rgba_bytes, try_vec_filled};
use alloc::vec::Vec;

/// How a document is cut into tiles: the document size and the
/// tile size, both in pixels. Edge tiles shrink to the document
/// edge instead of padding past it, so every tile lies fully
/// inside the document and tile sizes differ only on the right
/// and bottom edges.
///
/// Building a grid allocates nothing and bounds only the tile:
/// the document may be larger than memory, larger than any
/// buffer this crate could allocate, because nothing here is
/// sized by the document's pixels. The tile must fit one
/// packed RGBA8 buffer, the same bound [`crate::Offscreen`]
/// creation applies.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TileGrid {
    document_width: u32,
    document_height: u32,
    tile_width: u32,
    tile_height: u32,
    columns: u32,
    rows: u32,
}

impl TileGrid {
    /// Cut a `document_width` by `document_height` document
    /// into `tile_width` by `tile_height` tiles. A zero
    /// document or tile dimension returns
    /// [`Error::InvalidSize`]. A tile whose packed byte count
    /// overflows returns [`Error::CapacityOverflow`] before
    /// anything allocates. The document size itself is never
    /// checked against memory.
    pub fn new(
        document_width: u32,
        document_height: u32,
        tile_width: u32,
        tile_height: u32,
    ) -> DrawResult<Self> {
        if document_width == 0 || document_height == 0 || tile_width == 0 || tile_height == 0 {
            return Err(Error::InvalidSize);
        }
        let tile_bytes =
            checked_rgba_bytes(tile_width, tile_height).ok_or(Error::CapacityOverflow)?;
        if tile_bytes > isize::MAX as usize {
            return Err(Error::CapacityOverflow);
        }
        Ok(Self {
            document_width,
            document_height,
            tile_width,
            tile_height,
            columns: (document_width - 1) / tile_width + 1,
            rows: (document_height - 1) / tile_height + 1,
        })
    }

    /// Document width in pixels.
    pub fn document_width(self) -> u32 {
        self.document_width
    }

    /// Document height in pixels.
    pub fn document_height(self) -> u32 {
        self.document_height
    }

    /// Full tile width in pixels. Right-edge tiles can be
    /// narrower; see [`Tile::width`].
    pub fn tile_width(self) -> u32 {
        self.tile_width
    }

    /// Full tile height in pixels. Bottom-edge tiles can be
    /// shorter; see [`Tile::height`].
    pub fn tile_height(self) -> u32 {
        self.tile_height
    }

    /// Tile columns across the document.
    pub fn columns(self) -> u32 {
        self.columns
    }

    /// Tile rows down the document.
    pub fn rows(self) -> u32 {
        self.rows
    }

    /// Tiles in the whole grid. A `u64`, because a document
    /// larger than memory can hold more tiles than a `u32`
    /// counts.
    pub fn tile_count(self) -> u64 {
        u64::from(self.columns) * u64::from(self.rows)
    }

    /// The tile at (`column`, `row`), or `None` outside the
    /// grid.
    pub fn tile(self, column: u32, row: u32) -> Option<Tile> {
        if column >= self.columns || row >= self.rows {
            return None;
        }
        // Column and row are inside the grid, so each origin is
        // below the document size and cannot overflow.
        let x = column * self.tile_width;
        let y = row * self.tile_height;
        Some(Tile {
            column,
            row,
            x,
            y,
            width: self.tile_width.min(self.document_width - x),
            height: self.tile_height.min(self.document_height - y),
        })
    }

    /// The tile containing document pixel (`x`, `y`), or `None`
    /// outside the document.
    pub fn tile_at(self, x: u32, y: u32) -> Option<Tile> {
        if x >= self.document_width || y >= self.document_height {
            return None;
        }
        self.tile(x / self.tile_width, y / self.tile_height)
    }
}

/// One tile of a [`TileGrid`]: its grid position and its
/// document-space rectangle in pixels. The rectangle is the
/// full tile size except on the right and bottom document
/// edges, where it shrinks to the edge. Tiles come from
/// [`TileGrid::tile`] and [`TileGrid::tile_at`]; the fields are
/// public for reading.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Tile {
    /// Tile column, from the left.
    pub column: u32,
    /// Tile row, from the top.
    pub row: u32,
    /// Left edge in document pixels.
    pub x: u32,
    /// Top edge in document pixels.
    pub y: u32,
    /// Width in pixels, shrunk on the right edge.
    pub width: u32,
    /// Height in pixels, shrunk on the bottom edge.
    pub height: u32,
}

/// The document side of the tile contract. A provider draws
/// one tile at a time into the surface Risco hands it, so the
/// document's pixels never exist whole: the provider culls its
/// scene to the tile, translates it by (`-tile.x`, `-tile.y`)
/// into tile-local coordinates, and draws through the usual
/// [`SurfaceMut`] calls, which rasterize with the same
/// coverage and blending as any CPU surface.
///
/// The surface is exactly `tile.width` by `tile.height`
/// pixels, packed, in the renderer's [`PixelFormat`], and it
/// starts zeroed: transparent black in every format. The
/// previous tile's pixels are never present, so each call
/// composes the whole tile from that backdrop; a provider that
/// wants an opaque background clears or draws a composition,
/// and one that leaves pixels untouched delivers them
/// transparent. With the `soft` feature the surface borrows
/// the renderer's kept `SoftState`, so depth,
/// retained streams, texture slots and the strip pool persist
/// across tiles; retained streams are keyed by tile extent, so
/// alternating full and edge tiles keep each extent's plans
/// instead of rebuilding them per switch.
///
/// Returning an error stops the render that asked for the
/// tile. The tile stays dirty and a later render asks again,
/// so a provider whose failure is transient can simply be
/// retried. A closure with the same signature implements this
/// trait directly.
pub trait TileProvider {
    /// Draw `tile` into `surface`, in tile-local coordinates
    /// with the tile's top-left corner at the origin.
    fn draw_tile(&mut self, tile: Tile, surface: &mut SurfaceMut<'_>) -> DrawResult;
}

impl<F> TileProvider for F
where
    F: for<'a> FnMut(Tile, &mut SurfaceMut<'a>) -> DrawResult,
{
    fn draw_tile(&mut self, tile: Tile, surface: &mut SurfaceMut<'_>) -> DrawResult {
        self(tile, surface)
    }
}

/// Streams a document tile by tile through one reusable
/// buffer. The renderer holds the [`TileGrid`], a packed
/// buffer of one full tile, and one dirty bit per tile. Every
/// tile starts dirty. [`TileRenderer::render`] asks the
/// provider for each dirty tile in row-major order and hands
/// the composed pixels to the sink; clean tiles are never
/// asked for, so after an edit only the invalidated tiles
/// redraw. [`TileRenderer::render_rect`] narrows that to the
/// dirty tiles a viewport rectangle touches, and
/// [`TileRenderer::render_tile`] serves one tile on demand.
///
/// The sink receives packed rows of `tile.width * 4` bytes in
/// the renderer's [`PixelFormat`], valid only for the call:
/// copy, upload or store them before returning, because the
/// next tile reuses the same buffer. A tile is marked clean
/// only after the sink accepts it. A provider or sink error
/// stops the render, leaves that tile and every later dirty
/// tile dirty, and keeps the tiles already delivered clean,
/// so retrying resumes where the failure stopped. A panic in
/// either callback leaves the same state.
///
/// Rendering allocates nothing after construction, apart from
/// what the provider and sink allocate and, with `soft`, the
/// kept state's depth and retained-stream growth on first
/// use, which then persists across tiles. The grid is fixed
/// for the renderer's life; a resized document gets a new
/// renderer, whose tiles all start dirty.
pub struct TileRenderer {
    grid: TileGrid,
    format: PixelFormat,
    buffer: Vec<u8>,
    dirty: Vec<u64>,
    dirty_count: u64,
    #[cfg(feature = "soft")]
    state: crate::SoftState,
}

impl TileRenderer {
    /// A renderer streaming `grid` in the default premultiplied
    /// RGBA8 format. Allocates the tile buffer and the dirty
    /// bitset, one bit per tile; a grid with more tiles than
    /// the bitset can address returns
    /// [`Error::CapacityOverflow`] and an allocation failure
    /// returns [`Error::OutOfMemory`], in both cases before
    /// anything is kept. Every tile starts dirty.
    pub fn new(grid: TileGrid) -> DrawResult<Self> {
        Self::new_with_format(grid, PixelFormat::Rgba8Premultiplied)
    }

    /// A renderer streaming `grid` in `format`, so tiles land
    /// in the byte layout a native presentation buffer, a file
    /// encoder or a GPU upload expects, with no conversion
    /// pass of the caller's own. Validation and allocation
    /// match [`TileRenderer::new`]. Non-default formats draw
    /// through the scalar rasterizer, as on every CPU surface.
    pub fn new_with_format(grid: TileGrid, format: PixelFormat) -> DrawResult<Self> {
        // The grid validated the tile byte count, so this
        // cannot overflow; it is recomputed instead of stored
        // so the grid stays a plain value.
        let tile_bytes =
            checked_rgba_bytes(grid.tile_width, grid.tile_height).ok_or(Error::CapacityOverflow)?;
        let words =
            usize::try_from(grid.tile_count().div_ceil(64)).map_err(|_| Error::CapacityOverflow)?;
        let mut dirty = try_vec_filled(words, u64::MAX)?;
        Self::mask_tail(grid, &mut dirty);
        let buffer = try_vec_filled(tile_bytes, 0)?;
        Ok(Self {
            grid,
            format,
            buffer,
            dirty,
            dirty_count: grid.tile_count(),
            #[cfg(feature = "soft")]
            state: crate::SoftState::new(),
        })
    }

    /// Bits past the last tile in the final word stay zero
    /// forever, so scans never invent a tile.
    fn mask_tail(grid: TileGrid, dirty: &mut [u64]) {
        let excess = grid.tile_count() % 64;
        if excess != 0
            && let Some(last) = dirty.last_mut()
        {
            *last = (1u64 << excess) - 1;
        }
    }

    /// The grid this renderer streams.
    pub fn grid(&self) -> TileGrid {
        self.grid
    }

    /// Byte layout and alpha form of the delivered tiles, as
    /// chosen at construction.
    pub fn format(&self) -> PixelFormat {
        self.format
    }

    /// Bytes the renderer retains between renders for its tile
    /// buffer and dirty bitset: one full tile plus one bit per
    /// tile, independent of the document's pixel size. With
    /// `soft`, the kept state's depth buffer, retained streams
    /// and texture slots are the caller's draws' growth and
    /// are not counted here.
    pub fn retained_bytes(&self) -> usize {
        self.buffer.len() + self.dirty.len() * size_of::<u64>()
    }

    /// The drawing state tile surfaces borrow. Requires the
    /// `soft` feature. Set the strip thread count or executor,
    /// or create texture slots the provider's compositions
    /// sample, through the usual [`crate::SoftState`] calls;
    /// they persist across tiles and renders.
    #[cfg(feature = "soft")]
    pub fn state_mut(&mut self) -> &mut crate::SoftState {
        &mut self.state
    }

    /// Tiles waiting to redraw.
    pub fn dirty_count(&self) -> u64 {
        self.dirty_count
    }

    fn index(&self, column: u32, row: u32) -> u64 {
        u64::from(row) * u64::from(self.grid.columns) + u64::from(column)
    }

    fn is_dirty_index(&self, index: u64) -> bool {
        self.dirty[(index / 64) as usize] & (1u64 << (index % 64)) != 0
    }

    /// Whether the tile at (`column`, `row`) waits to redraw.
    /// Outside the grid this is `false`.
    pub fn is_dirty(&self, column: u32, row: u32) -> bool {
        column < self.grid.columns
            && row < self.grid.rows
            && self.is_dirty_index(self.index(column, row))
    }

    fn set_dirty_index(&mut self, index: u64) -> bool {
        let word = &mut self.dirty[(index / 64) as usize];
        let bit = 1u64 << (index % 64);
        if *word & bit != 0 {
            return false;
        }
        *word |= bit;
        self.dirty_count += 1;
        true
    }

    /// Mark every tile dirty, as at construction. Returns how
    /// many tiles this newly dirtied.
    pub fn invalidate_all(&mut self) -> u64 {
        let newly = self.grid.tile_count() - self.dirty_count;
        self.dirty.fill(u64::MAX);
        Self::mask_tail(self.grid, &mut self.dirty);
        self.dirty_count = self.grid.tile_count();
        newly
    }

    /// Mark one tile dirty. Returns whether this newly dirtied
    /// it; outside the grid, and for a tile already dirty, it
    /// returns `false` and changes nothing.
    pub fn invalidate_tile(&mut self, column: u32, row: u32) -> bool {
        if column >= self.grid.columns || row >= self.grid.rows {
            return false;
        }
        self.set_dirty_index(self.index(column, row))
    }

    /// Mark every tile a document-space rectangle touches
    /// dirty: the edit region after a change, in document
    /// pixels. The rectangle clamps to the document and its
    /// far edges saturate instead of wrapping, so a rectangle
    /// may extend past any edge; a zero width or height, and a
    /// rectangle with no overlap, dirty nothing. Returns how
    /// many tiles this newly dirtied, so a caller can tell a
    /// no-op edit from one that will redraw.
    pub fn invalidate_rect(&mut self, x: u32, y: u32, width: u32, height: u32) -> u64 {
        let Some((columns, rows)) = self.tile_range(x, y, width, height) else {
            return 0;
        };
        let mut newly = 0;
        for row in rows.0..rows.1 {
            for column in columns.0..columns.1 {
                if self.set_dirty_index(self.index(column, row)) {
                    newly += 1;
                }
            }
        }
        newly
    }

    /// Mark the tiles a presentation [`Damage`] names dirty,
    /// so the damage a caller already computes for
    /// `Window::present_with_format_and_damage` drives tile
    /// redraws unchanged: [`Damage::Full`] dirties every tile
    /// and [`Damage::Rects`] dirties the tiles each rectangle
    /// touches, with the clamping of
    /// [`TileRenderer::invalidate_rect`]. Returns how many
    /// tiles this newly dirtied. Requires `window` plus the
    /// `soft-present` or `vulkan-damage` feature, where
    /// `Damage` exists.
    ///
    /// [`Damage`]: crate::Damage
    /// [`Damage::Full`]: crate::Damage::Full
    /// [`Damage::Rects`]: crate::Damage::Rects
    #[cfg(all(
        any(target_os = "linux", target_os = "windows"),
        feature = "window",
        any(feature = "soft-present", feature = "vulkan-damage")
    ))]
    pub fn invalidate_damage(&mut self, damage: crate::Damage<'_>) -> u64 {
        match damage {
            crate::Damage::Full => self.invalidate_all(),
            crate::Damage::Rects(rects) => rects
                .iter()
                .map(|rect| self.invalidate_rect(rect.x, rect.y, rect.width, rect.height))
                .sum(),
        }
    }

    /// Tile column and row ranges a document rectangle touches,
    /// clamped to the document, or `None` when it touches
    /// nothing.
    fn tile_range(
        &self,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
    ) -> Option<((u32, u32), (u32, u32))> {
        let right = x.saturating_add(width).min(self.grid.document_width);
        let bottom = y.saturating_add(height).min(self.grid.document_height);
        if x >= right || y >= bottom {
            return None;
        }
        Some((
            (
                x / self.grid.tile_width,
                (right - 1) / self.grid.tile_width + 1,
            ),
            (
                y / self.grid.tile_height,
                (bottom - 1) / self.grid.tile_height + 1,
            ),
        ))
    }

    /// Compose one tile into the buffer and deliver it. The
    /// caller clears the dirty bit only on success.
    fn render_one<P, S>(&mut self, tile: Tile, provider: &mut P, sink: &mut S) -> DrawResult
    where
        P: TileProvider + ?Sized,
        S: FnMut(Tile, &[u8]) -> DrawResult,
    {
        // The grid bounded the full tile, and this tile is no
        // larger, so the extent fits the buffer.
        let bytes = tile.width as usize * tile.height as usize * 4;
        let slice = &mut self.buffer[..bytes];
        slice.fill(0);
        let stride = tile.width as usize * 4;
        {
            #[cfg(feature = "soft")]
            let mut surface = SurfaceMut::new_with_state_and_format(
                &mut self.state,
                slice,
                tile.width,
                tile.height,
                stride,
                self.format,
            )?;
            #[cfg(not(feature = "soft"))]
            let mut surface =
                SurfaceMut::new_with_format(slice, tile.width, tile.height, stride, self.format)?;
            provider.draw_tile(tile, &mut surface)?;
        }
        // The surface borrow ended with the block, so the sink
        // can read the composed buffer.
        sink(tile, &self.buffer[..bytes])
    }

    fn clear_dirty_index(&mut self, index: u64) {
        self.dirty[(index / 64) as usize] &= !(1u64 << (index % 64));
        self.dirty_count -= 1;
    }

    /// Redraw every dirty tile in row-major order, delivering
    /// each to `sink`, and return how many tiles were
    /// delivered. Clean tiles are not asked of the provider,
    /// so a render with nothing dirty calls neither callback.
    /// On a provider or sink error the render stops and
    /// returns it; the failed tile and the dirty tiles after
    /// it stay dirty for a retry.
    pub fn render<P, S>(&mut self, provider: &mut P, sink: &mut S) -> DrawResult<u64>
    where
        P: TileProvider + ?Sized,
        S: FnMut(Tile, &[u8]) -> DrawResult,
    {
        // A clean grid answers from the count alone: scanning
        // the bitset would cost one word per 64 tiles of a
        // document that may hold millions, every frame.
        if self.dirty_count == 0 {
            return Ok(0);
        }
        let mut delivered = 0;
        for word_index in 0..self.dirty.len() {
            // Snapshot the word: bits clear one by one as tiles
            // deliver, and no callback can dirty new tiles
            // while a render runs, so the snapshot stays exact.
            let mut word = self.dirty[word_index];
            while word != 0 {
                let bit = word.trailing_zeros();
                word &= word - 1;
                let index = word_index as u64 * 64 + u64::from(bit);
                let column = (index % u64::from(self.grid.columns)) as u32;
                let row = (index / u64::from(self.grid.columns)) as u32;
                let tile = self
                    .grid
                    .tile(column, row)
                    .expect("dirty bits name grid tiles");
                self.render_one(tile, provider, sink)?;
                self.clear_dirty_index(index);
                delivered += 1;
            }
        }
        Ok(delivered)
    }

    /// Redraw the dirty tiles a document-space rectangle
    /// touches, in row-major order: the viewport case, where
    /// only the visible part of a large document streams and
    /// dirty tiles outside the rectangle wait for a later
    /// render. The rectangle clamps and saturates as in
    /// [`TileRenderer::invalidate_rect`]; an empty or fully
    /// outside rectangle delivers nothing. Returns how many
    /// tiles were delivered, with the error and retry rules of
    /// [`TileRenderer::render`].
    pub fn render_rect<P, S>(
        &mut self,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
        provider: &mut P,
        sink: &mut S,
    ) -> DrawResult<u64>
    where
        P: TileProvider + ?Sized,
        S: FnMut(Tile, &[u8]) -> DrawResult,
    {
        if self.dirty_count == 0 {
            return Ok(0);
        }
        let Some((columns, rows)) = self.tile_range(x, y, width, height) else {
            return Ok(0);
        };
        let mut delivered = 0;
        for row in rows.0..rows.1 {
            for column in columns.0..columns.1 {
                let index = self.index(column, row);
                if !self.is_dirty_index(index) {
                    continue;
                }
                let tile = self
                    .grid
                    .tile(column, row)
                    .expect("range tiles are grid tiles");
                self.render_one(tile, provider, sink)?;
                self.clear_dirty_index(index);
                delivered += 1;
            }
        }
        Ok(delivered)
    }

    /// Redraw one tile on demand, if it is dirty, and deliver
    /// it to `sink`. Returns whether the tile was drawn; a
    /// clean tile calls neither callback and returns `false`,
    /// so a caller serving tile requests can answer from its
    /// own store instead. Outside the grid this returns
    /// [`Error::InvalidTile`] and calls neither callback.
    pub fn render_tile<P, S>(
        &mut self,
        column: u32,
        row: u32,
        provider: &mut P,
        sink: &mut S,
    ) -> DrawResult<bool>
    where
        P: TileProvider + ?Sized,
        S: FnMut(Tile, &[u8]) -> DrawResult,
    {
        let tile = self.grid.tile(column, row).ok_or(Error::InvalidTile)?;
        let index = self.index(column, row);
        if !self.is_dirty_index(index) {
            return Ok(false);
        }
        self.render_one(tile, provider, sink)?;
        self.clear_dirty_index(index);
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Batch, Offscreen, Rect};
    use alloc::{vec, vec::Vec};

    /// A provider that records every tile it was asked for and
    /// clears it to a color derived from the tile position, so
    /// a test can tell tiles apart without storing a document.
    #[derive(Default)]
    struct Recorder {
        asked: Vec<(u32, u32)>,
        sizes: Vec<(u32, u32)>,
    }

    impl TileProvider for Recorder {
        fn draw_tile(&mut self, tile: Tile, surface: &mut SurfaceMut<'_>) -> DrawResult {
            self.asked.push((tile.column, tile.row));
            self.sizes.push((surface.width(), surface.height()));
            surface.clear([(tile.column * 40) as u8, (tile.row * 40) as u8, 200, 255]);
            Ok(())
        }
    }

    fn grid() -> TileGrid {
        // 100x70 in 32x32 tiles: 4x3 tiles, right edge 4 wide,
        // bottom edge 6 tall.
        TileGrid::new(100, 70, 32, 32).unwrap()
    }

    #[test]
    fn grid_geometry_shrinks_edge_tiles_and_rejects_bad_sizes() {
        let grid = grid();
        assert_eq!((grid.columns(), grid.rows(), grid.tile_count()), (4, 3, 12));
        assert_eq!(
            grid.tile(0, 0),
            Some(Tile {
                column: 0,
                row: 0,
                x: 0,
                y: 0,
                width: 32,
                height: 32
            })
        );
        assert_eq!(
            grid.tile(3, 2),
            Some(Tile {
                column: 3,
                row: 2,
                x: 96,
                y: 64,
                width: 4,
                height: 6
            })
        );
        assert_eq!(grid.tile(4, 0), None);
        assert_eq!(grid.tile(0, 3), None);
        assert_eq!(grid.tile_at(99, 69), grid.tile(3, 2));
        assert_eq!(grid.tile_at(32, 0), grid.tile(1, 0));
        assert_eq!(grid.tile_at(100, 0), None);
        assert_eq!(grid.tile_at(0, 70), None);
        // An exact fit has no shrunken edge, and one tile can
        // be the whole document.
        let exact = TileGrid::new(64, 64, 64, 64).unwrap();
        assert_eq!(exact.tile_count(), 1);
        assert_eq!(exact.tile(0, 0).unwrap().width, 64);
        for bad in [
            TileGrid::new(0, 70, 32, 32),
            TileGrid::new(100, 0, 32, 32),
            TileGrid::new(100, 70, 0, 32),
            TileGrid::new(100, 70, 32, 0),
        ] {
            assert_eq!(bad.unwrap_err(), Error::InvalidSize);
        }
        // The tile is bounded like an offscreen buffer; the
        // document is not bounded at all.
        assert_eq!(
            TileGrid::new(100, 70, u32::MAX, u32::MAX).unwrap_err(),
            Error::CapacityOverflow
        );
        let huge = TileGrid::new(u32::MAX, u32::MAX, 256, 256).unwrap();
        assert_eq!(huge.tile_count(), 16_777_216u64 * 16_777_216);
        assert_eq!(huge.tile_at(u32::MAX - 1, u32::MAX - 1).unwrap().width, 255);
    }

    #[test]
    fn render_delivers_dirty_tiles_once_in_row_major_order() {
        let mut renderer = TileRenderer::new(grid()).unwrap();
        assert_eq!(renderer.dirty_count(), 12);
        assert_eq!(
            renderer.retained_bytes(),
            32 * 32 * 4 + 8,
            "one tile buffer plus one dirty word"
        );
        let buffer_ptr = renderer.buffer.as_ptr();
        let mut provider = Recorder::default();
        let mut delivered = Vec::new();
        let count = renderer
            .render(&mut provider, &mut |tile, pixels| {
                assert_eq!(pixels.len(), tile.width as usize * tile.height as usize * 4);
                delivered.push((tile.column, tile.row, pixels[0..4].to_vec()));
                Ok(())
            })
            .unwrap();
        assert_eq!(count, 12);
        assert_eq!(renderer.dirty_count(), 0);
        let order: Vec<_> = (0..3)
            .flat_map(|row| (0..4).map(move |col| (col, row)))
            .collect();
        assert_eq!(provider.asked, order);
        assert_eq!(
            delivered.iter().map(|d| (d.0, d.1)).collect::<Vec<_>>(),
            order
        );
        // Edge tiles arrive at their shrunken size, and the
        // surface the provider saw matches the delivered tile.
        assert_eq!(provider.sizes[3], (4, 32));
        assert_eq!(provider.sizes[11], (4, 6));
        assert_eq!(delivered[5].2, vec![40, 40, 200, 255]);
        // The same buffer served every tile.
        assert_eq!(renderer.buffer.as_ptr(), buffer_ptr);
        // A clean render asks for nothing.
        provider.asked.clear();
        let count = renderer.render(&mut provider, &mut |_, _| Ok(())).unwrap();
        assert_eq!(count, 0);
        assert!(provider.asked.is_empty());
    }

    #[test]
    fn invalidation_dirties_only_the_tiles_a_rect_touches() {
        let mut renderer = TileRenderer::new(grid()).unwrap();
        let mut provider = Recorder::default();
        renderer.render(&mut provider, &mut |_, _| Ok(())).unwrap();
        provider.asked.clear();
        // A rect crossing one vertical and one horizontal tile
        // boundary dirties the four tiles around the crossing.
        assert_eq!(renderer.invalidate_rect(30, 30, 4, 4), 4);
        // Already dirty tiles are not counted again, and an
        // empty or outside rect dirties nothing.
        assert_eq!(renderer.invalidate_rect(30, 30, 4, 4), 0);
        assert_eq!(renderer.invalidate_rect(30, 30, 0, 4), 0);
        assert_eq!(renderer.invalidate_rect(500, 500, 10, 10), 0);
        assert_eq!(renderer.dirty_count(), 4);
        assert!(renderer.is_dirty(0, 0) && renderer.is_dirty(1, 1));
        assert!(!renderer.is_dirty(2, 0) && !renderer.is_dirty(9, 9));
        let count = renderer.render(&mut provider, &mut |_, _| Ok(())).unwrap();
        assert_eq!(count, 4);
        assert_eq!(provider.asked, vec![(0, 0), (1, 0), (0, 1), (1, 1)]);
        // A rect extending past the document edge saturates and
        // clamps instead of wrapping: from x=96 with a huge
        // width it covers only the right column.
        assert_eq!(renderer.invalidate_rect(96, 0, u32::MAX, 32), 1);
        assert!(renderer.is_dirty(3, 0));
        // One tile by position, and the whole grid.
        assert!(renderer.invalidate_tile(2, 2));
        assert!(!renderer.invalidate_tile(2, 2));
        assert!(!renderer.invalidate_tile(4, 0));
        assert_eq!(renderer.invalidate_all(), 10);
        assert_eq!(renderer.dirty_count(), 12);
        assert_eq!(renderer.invalidate_all(), 0);
    }

    #[test]
    fn viewport_and_single_tile_renders_serve_dirty_tiles_on_demand() {
        let mut renderer = TileRenderer::new(grid()).unwrap();
        let mut provider = Recorder::default();
        // A viewport over the middle streams only its tiles;
        // the rest stay dirty for a later render.
        let count = renderer
            .render_rect(32, 32, 32, 32, &mut provider, &mut |_, _| Ok(()))
            .unwrap();
        assert_eq!(count, 1);
        assert_eq!(provider.asked, vec![(1, 1)]);
        assert_eq!(renderer.dirty_count(), 11);
        // The same viewport again is clean and asks nothing.
        let count = renderer
            .render_rect(32, 32, 32, 32, &mut provider, &mut |_, _| Ok(()))
            .unwrap();
        assert_eq!(count, 0);
        assert_eq!(provider.asked.len(), 1);
        // One tile on demand, then the same tile clean.
        assert!(
            renderer
                .render_tile(3, 2, &mut provider, &mut |tile, pixels| {
                    assert_eq!((tile.width, tile.height), (4, 6));
                    assert_eq!(pixels.len(), 4 * 6 * 4);
                    Ok(())
                })
                .unwrap()
        );
        assert!(
            !renderer
                .render_tile(3, 2, &mut provider, &mut |_, _| Ok(()))
                .unwrap()
        );
        // Outside the grid is a typed error, not a clean tile.
        assert_eq!(
            renderer
                .render_tile(4, 0, &mut provider, &mut |_, _| Ok(()))
                .unwrap_err(),
            Error::InvalidTile
        );
        // An outside viewport delivers nothing and is not an
        // error.
        assert_eq!(
            renderer
                .render_rect(500, 0, 10, 10, &mut provider, &mut |_, _| Ok(()))
                .unwrap(),
            0
        );
        assert_eq!(renderer.dirty_count(), 10);
    }

    #[test]
    fn provider_and_sink_errors_leave_the_failed_tile_dirty_for_retry() {
        let mut renderer = TileRenderer::new(grid()).unwrap();
        let mut provider = Recorder::default();
        // The sink refuses the third tile: the first two stay
        // clean, the refused tile and the rest stay dirty.
        let mut seen = 0;
        let result = renderer.render(&mut provider, &mut |_, _| {
            seen += 1;
            if seen == 3 {
                Err(Error::OutOfMemory)
            } else {
                Ok(())
            }
        });
        assert_eq!(result.unwrap_err(), Error::OutOfMemory);
        assert_eq!(provider.asked, vec![(0, 0), (1, 0), (2, 0)]);
        assert_eq!(renderer.dirty_count(), 10);
        assert!(!renderer.is_dirty(0, 0) && renderer.is_dirty(2, 0));
        // The retry redraws the refused tile and only the
        // remaining dirty ones.
        provider.asked.clear();
        let count = renderer.render(&mut provider, &mut |_, _| Ok(())).unwrap();
        assert_eq!(count, 10);
        assert_eq!(provider.asked.first(), Some(&(2, 0)));
        // A provider error behaves the same way.
        renderer.invalidate_rect(0, 0, 64, 32);
        let mut failing = |tile: Tile, surface: &mut SurfaceMut<'_>| {
            if tile.column == 1 {
                return Err(Error::InvalidGeometry);
            }
            surface.clear([1, 2, 3, 255]);
            Ok(())
        };
        let result = renderer.render(&mut failing, &mut |_, _| Ok(()));
        assert_eq!(result.unwrap_err(), Error::InvalidGeometry);
        assert!(!renderer.is_dirty(0, 0) && renderer.is_dirty(1, 0));
        assert_eq!(renderer.dirty_count(), 1);
    }

    #[test]
    fn each_tile_starts_from_a_transparent_backdrop() {
        // The first tile fills opaque red; the second draws one
        // translucent pixel row without clearing. If the buffer
        // leaked between tiles, the second tile would blend
        // over red instead of transparent black.
        let grid = TileGrid::new(64, 32, 32, 32).unwrap();
        let mut renderer = TileRenderer::new(grid).unwrap();
        let mut provider = |tile: Tile, surface: &mut SurfaceMut<'_>| {
            if tile.column == 0 {
                surface.clear([255, 0, 0, 255]);
            } else {
                let mut batch = Batch::default();
                batch
                    .canvas()
                    .rect(Rect::new(0., 0., 32., 32.), [0, 0, 255, 128])?;
                surface.draw_batch(&batch);
            }
            Ok(())
        };
        let mut tiles = Vec::new();
        renderer
            .render(&mut provider, &mut |_, pixels| {
                tiles.push(pixels.to_vec());
                Ok(())
            })
            .unwrap();
        assert_eq!(&tiles[0][0..4], &[255, 0, 0, 255]);
        assert_eq!(&tiles[1][0..4], &[0, 0, 128, 128]);
    }

    /// The shared test scene as a batch in document
    /// coordinates translated by (`dx`, `dy`): shapes crossing
    /// tile boundaries, fractional edges and translucent
    /// overlaps, over the clear color `draw_scene` applies.
    fn scene_batch(dx: f32, dy: f32) -> Batch {
        let mut batch = Batch::default();
        let mut canvas = batch.canvas();
        canvas
            .rect(Rect::new(4.5 + dx, 4.25 + dy, 70., 40.), [200, 30, 30, 255])
            .unwrap();
        canvas
            .rect(
                Rect::new(30.5 + dx, 20.5 + dy, 50., 44.),
                [30, 200, 30, 128],
            )
            .unwrap();
        canvas
            .triangle(
                [
                    crate::Point {
                        x: 10.25 + dx,
                        y: 60.5 + dy,
                    },
                    crate::Point {
                        x: 90.75 + dx,
                        y: 8.5 + dy,
                    },
                    crate::Point {
                        x: 55.5 + dx,
                        y: 66.25 + dy,
                    },
                ],
                [30, 30, 220, 160],
            )
            .unwrap();
        batch
    }

    fn draw_scene(surface: &mut SurfaceMut<'_>, dx: f32, dy: f32) -> DrawResult {
        surface.clear([9, 16, 33, 255]);
        surface.draw_batch(&scene_batch(dx, dy));
        Ok(())
    }

    #[test]
    fn assembled_tiles_match_the_whole_image_render() {
        let grid = grid();
        let mut renderer = TileRenderer::new(grid).unwrap();
        let mut provider = |tile: Tile, surface: &mut SurfaceMut<'_>| {
            draw_scene(surface, -(tile.x as f32), -(tile.y as f32))
        };
        let mut assembled = vec![0u8; 100 * 70 * 4];
        renderer
            .render(&mut provider, &mut |tile, pixels| {
                for row in 0..tile.height as usize {
                    let src = row * tile.width as usize * 4;
                    let dst = ((tile.y as usize + row) * 100 + tile.x as usize) * 4;
                    assembled[dst..dst + tile.width as usize * 4]
                        .copy_from_slice(&pixels[src..src + tile.width as usize * 4]);
                }
                Ok(())
            })
            .unwrap();
        // The whole image through the public owned target,
        // drawing the untranslated scene.
        let mut whole = Offscreen::new(100, 70).unwrap();
        whole.clear([9, 16, 33, 255]);
        whole.draw_batch(&scene_batch(0., 0.));
        assert_eq!(assembled, whole.pixels());
    }

    #[test]
    fn a_single_tile_document_is_the_whole_image() {
        // Buffer equals tile equals document: the delivered
        // bytes are exactly the Offscreen bytes for the scene.
        let grid = TileGrid::new(100, 70, 100, 70).unwrap();
        let mut renderer = TileRenderer::new(grid).unwrap();
        assert_eq!(renderer.retained_bytes(), 100 * 70 * 4 + 8);
        let mut delivered = Vec::new();
        let mut provider = |tile: Tile, surface: &mut SurfaceMut<'_>| {
            assert_eq!((tile.x, tile.y), (0, 0));
            draw_scene(surface, 0., 0.)
        };
        let count = renderer
            .render(&mut provider, &mut |_, pixels| {
                delivered = pixels.to_vec();
                Ok(())
            })
            .unwrap();
        assert_eq!(count, 1);
        let mut whole = Offscreen::new(100, 70).unwrap();
        whole.clear([9, 16, 33, 255]);
        whole.draw_batch(&scene_batch(0., 0.));
        assert_eq!(delivered, whole.pixels());
    }

    #[test]
    fn formats_reach_the_sink_in_their_own_layout() {
        let grid = TileGrid::new(32, 32, 32, 32).unwrap();
        let mut renderer =
            TileRenderer::new_with_format(grid, PixelFormat::Bgra8Premultiplied).unwrap();
        assert_eq!(renderer.format(), PixelFormat::Bgra8Premultiplied);
        let mut provider = |_: Tile, surface: &mut SurfaceMut<'_>| {
            surface.clear([10, 20, 30, 255]);
            Ok(())
        };
        renderer
            .render(&mut provider, &mut |_, pixels| {
                assert_eq!(&pixels[0..4], &[30, 20, 10, 255]);
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn a_document_larger_than_memory_streams_through_one_tile() {
        // 1,000,000 x 1,000,000 pixels is 4 TB of RGBA8. The
        // fake provider computes each tile from its position
        // and the sink keeps only a hash and the last tile, so
        // nothing in the test holds the document. The renderer
        // retains one 256x256 tile plus one dirty bit per tile.
        let grid = TileGrid::new(1_000_000, 1_000_000, 256, 256).unwrap();
        assert_eq!(grid.tile_count(), 3907 * 3907);
        let mut renderer = TileRenderer::new(grid).unwrap();
        let expected_retained = 256 * 256 * 4 + (3907 * 3907usize).div_ceil(64) * 8;
        assert_eq!(renderer.retained_bytes(), expected_retained);
        assert!(renderer.retained_bytes() < 3 * 1024 * 1024);

        // The provider draws a pattern from document
        // coordinates: a clear color from the tile position and
        // one rect where a document-space marker falls.
        let asked = core::cell::Cell::new(0u64);
        let mut provider = |tile: Tile, surface: &mut SurfaceMut<'_>| {
            asked.set(asked.get() + 1);
            surface.clear([(tile.column % 251) as u8, (tile.row % 241) as u8, 77, 255]);
            // A marker at document (500_000, 500_000), drawn
            // only by the tile that contains it.
            if tile.x <= 500_000
                && 500_000 < tile.x + tile.width
                && tile.y <= 500_000
                && 500_000 < tile.y + tile.height
            {
                surface.fill_rgb_rect(
                    (500_000 - tile.x) as i32,
                    (500_000 - tile.y) as i32,
                    8,
                    8,
                    [255, 255, 255],
                );
            }
            Ok(())
        };
        // Stream a viewport around the marker: 512x512 pixels
        // touch at most 3x3 tiles, and only those redraw.
        let mut hash = 0xcbf29ce484222325u64;
        let mut marker_pixel = None;
        let delivered = renderer
            .render_rect(
                499_744,
                499_744,
                512,
                512,
                &mut provider,
                &mut |tile, pixels| {
                    for &byte in pixels {
                        hash ^= u64::from(byte);
                        hash = hash.wrapping_mul(0x100000001b3);
                    }
                    if tile.x <= 500_000
                        && 500_000 < tile.x + tile.width
                        && tile.y <= 500_000
                        && 500_000 < tile.y + tile.height
                    {
                        let at = ((500_000 - tile.y) as usize * tile.width as usize
                            + (500_000 - tile.x) as usize)
                            * 4;
                        marker_pixel = Some(pixels[at..at + 4].to_vec());
                    }
                    Ok(())
                },
            )
            .unwrap();
        assert_eq!(delivered, 9);
        assert_eq!(asked.get(), 9);
        assert_eq!(marker_pixel.as_deref(), Some(&[255, 255, 255, 255][..]));
        assert_ne!(hash, 0xcbf29ce484222325);
        // The same viewport again redraws nothing: every tile
        // it touches is clean, and the other fifteen million
        // tiles were never asked for.
        let delivered = renderer
            .render_rect(
                499_744,
                499_744,
                512,
                512,
                &mut provider,
                &mut |_, _| Ok(()),
            )
            .unwrap();
        assert_eq!(delivered, 0);
        assert_eq!(asked.get(), 9);
        // An edit at the marker dirties exactly its tile, and
        // the next viewport render redraws only that one.
        assert_eq!(renderer.invalidate_rect(500_000, 500_000, 8, 8), 1);
        let delivered = renderer
            .render_rect(
                499_744,
                499_744,
                512,
                512,
                &mut provider,
                &mut |_, _| Ok(()),
            )
            .unwrap();
        assert_eq!(delivered, 1);
        assert_eq!(asked.get(), 10);
        assert_eq!(renderer.dirty_count(), grid.tile_count() - 9);
    }

    #[cfg(all(
        any(target_os = "linux", target_os = "windows"),
        feature = "window",
        feature = "soft-present"
    ))]
    #[test]
    fn presentation_damage_dirties_the_same_tiles() {
        let mut renderer = TileRenderer::new(grid()).unwrap();
        let mut provider = Recorder::default();
        renderer.render(&mut provider, &mut |_, _| Ok(())).unwrap();
        // Rect damage maps through invalidate_rect, clamping
        // included; full damage dirties everything.
        let rects = [crate::DamageRect::new(30, 30, 4, 4)];
        assert_eq!(renderer.invalidate_damage(crate::Damage::Rects(&rects)), 4);
        assert_eq!(renderer.invalidate_damage(crate::Damage::Full), 8);
        assert_eq!(renderer.dirty_count(), 12);
        assert_eq!(renderer.invalidate_damage(crate::Damage::Rects(&[])), 0);
    }
}
