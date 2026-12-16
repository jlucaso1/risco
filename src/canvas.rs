use crate::{Batch, Color, DrawResult, Error, Vertex};
use std::{
    num::NonZeroUsize,
    sync::atomic::{AtomicUsize, Ordering},
};

mod clip;
pub use clip::Clipped;

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Size {
    pub width: f32,
    pub height: f32,
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Rect {
    pub origin: Point,
    pub size: Size,
}

impl Rect {
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            origin: Point { x, y },
            size: Size { width, height },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Transform2D {
    pub x_axis: Point,
    pub y_axis: Point,
    pub translation: Point,
}

impl Transform2D {
    pub const IDENTITY: Self = Self {
        x_axis: Point { x: 1., y: 0. },
        y_axis: Point { x: 0., y: 1. },
        translation: Point { x: 0., y: 0. },
    };

    fn vector(self, p: Point) -> Point {
        Point {
            x: self.x_axis.x * p.x + self.y_axis.x * p.y,
            y: self.x_axis.y * p.x + self.y_axis.y * p.y,
        }
    }

    pub fn apply(self, p: Point) -> Point {
        let d = self.vector(p);
        Point {
            x: d.x + self.translation.x,
            y: d.y + self.translation.y,
        }
    }

    fn compose(self, local: Self) -> Self {
        Self {
            x_axis: self.vector(local.x_axis),
            y_axis: self.vector(local.y_axis),
            translation: self.apply(local.translation),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RectId(Mark);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mark {
    key: NonZeroUsize,
    end: u32,
}

pub struct Canvas<'a> {
    batch: &'a mut Batch,
}

impl Batch {
    pub fn canvas(&mut self) -> Canvas<'_> {
        Canvas { batch: self }
    }

    // The key follows a batch when it moves. Reusing a vector address cannot
    // revive an old handle or an image's cached vertices.
    pub(super) fn ensure_key(&mut self) -> DrawResult<NonZeroUsize> {
        static NEXT: AtomicUsize = AtomicUsize::new(1);
        if let Some(key) = self.key {
            return Ok(key);
        }
        let key = NEXT
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .ok()
            .and_then(NonZeroUsize::new)
            .ok_or(Error::CapacityOverflow)?;
        self.key = Some(key);
        Ok(key)
    }

    /// Save a boundary between drawing operations.
    pub fn mark(&mut self) -> DrawResult<Mark> {
        let key = self.ensure_key()?;
        self.tracked = self.vertices.len() as u32;
        Ok(Mark {
            key,
            end: self.tracked,
        })
    }

    /// Discard geometry appended after the mark, keeping the allocation.
    pub fn rewind(&mut self, mark: Mark) -> DrawResult {
        if self.key != Some(mark.key) {
            return Err(Error::InvalidHandle);
        }
        self.truncate_triangles(mark.end as usize / 3);
        Ok(())
    }

    /// Update the right edge of an axis-aligned rectangle in batch coordinates.
    #[inline]
    pub fn set_width(&mut self, rect: RectId, width: f32) -> DrawResult {
        let Mark { key, end } = rect.0;
        if self.key != Some(key) {
            return Err(Error::InvalidHandle);
        }
        let end = end as usize;
        let fill = self.edit(end - 6..end).ok_or(Error::InvalidHandle)?;
        let right = fill[0].position[0] + width;
        // B and both copies of C form the right edge in ABC, ACD order.
        for i in [1, 2, 4] {
            fill[i].position[0] = right;
        }
        Ok(())
    }
}

impl Canvas<'_> {
    pub fn triangle(&mut self, points: [Point; 3], color: Color) -> DrawResult {
        self.batch
            .triangle(points.map(|p| Vertex::new([p.x, p.y, 0.], color)))
    }

    pub fn quad(&mut self, points: [Point; 4], color: Color) -> DrawResult {
        self.batch
            .quad(points.map(|p| Vertex::new([p.x, p.y, 0.], color)))
    }

    #[inline]
    pub fn rect(&mut self, r: Rect, color: Color) -> DrawResult {
        self.batch
            .rect(r.origin.x, r.origin.y, r.size.width, r.size.height, color)
    }

    /// Track an axis-aligned rectangle for later updates with Batch::set_width.
    pub fn track_rect(&mut self, r: Rect, color: Color) -> DrawResult<RectId> {
        let key = self.batch.ensure_key()?;
        self.rect(r, color)?;
        self.batch.tracked = self.batch.vertices.len() as u32;
        Ok(RectId(Mark {
            key,
            end: self.batch.tracked,
        }))
    }

    pub fn transformed(&mut self, transform: Transform2D) -> Transformed<'_> {
        Transformed {
            batch: self.batch,
            transform,
        }
    }

    pub fn translated(&mut self, x: f32, y: f32) -> Transformed<'_> {
        self.transformed(Transform2D {
            translation: Point { x, y },
            ..Transform2D::IDENTITY
        })
    }
}

pub struct Transformed<'a> {
    batch: &'a mut Batch,
    transform: Transform2D,
}

impl Transformed<'_> {
    pub fn triangle(&mut self, points: [Point; 3], color: Color) -> DrawResult {
        self.batch
            .canvas()
            .triangle(points.map(|p| self.transform.apply(p)), color)
    }

    pub fn quad(&mut self, points: [Point; 4], color: Color) -> DrawResult {
        self.batch
            .canvas()
            .quad(points.map(|p| self.transform.apply(p)), color)
    }

    pub fn transformed(&mut self, local: Transform2D) -> Transformed<'_> {
        Transformed {
            batch: self.batch,
            transform: self.transform.compose(local),
        }
    }

    pub fn rect(&mut self, r: Rect, color: Color) -> DrawResult {
        let Point { x, y } = r.origin;
        let w = x + r.size.width;
        let h = y + r.size.height;
        self.quad(
            [
                Point { x, y },
                Point { x: w, y },
                Point { x: w, y: h },
                Point { x, y: h },
            ],
            color,
        )
    }
}

const _: () = {
    assert!(size_of::<Rect>() == 16 && size_of::<Transform2D>() == 24);
    assert!(size_of::<Canvas>() == size_of::<usize>());
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles_follow_the_batch_but_never_recycled_vertices() -> DrawResult {
        let rect = Rect::new(4., 8., 10., 20.);
        let mut a = Batch::default();
        let mut b = Batch::default();
        let first = a.canvas().track_rect(rect, [1; 4])?;
        let keep = a.mark()?;
        b.canvas().track_rect(rect, [2; 4])?;
        assert_eq!(b.set_width(first, 5.), Err(Error::InvalidHandle));
        assert_eq!(b.rewind(keep), Err(Error::InvalidHandle));
        std::mem::swap(&mut a, &mut b);
        b.reserve_triangles(100)?;
        b.canvas().rect(rect, [2; 4])?;
        b.rewind(keep)?;
        b.set_width(first, 5.)?;
        let mut expected = Batch::default();
        expected.rect(4., 8., 5., 20., [1; 4])?;
        assert_eq!(b.vertices(), expected.vertices());
        let removed = b.canvas().track_rect(rect, [3; 4])?;
        b.rewind(keep)?;
        b.canvas().track_rect(rect, [3; 4])?;
        assert_eq!(b.set_width(removed, 2.), Err(Error::InvalidHandle));
        assert_eq!(b.set_width(first, 2.), Err(Error::InvalidHandle));
        let mark = b.mark()?;
        b.clear();
        b.canvas().track_rect(rect, [1; 4])?;
        assert_eq!(b.rewind(mark), Err(Error::InvalidHandle));
        Ok(())
    }

    #[test]
    fn local_transform_does_not_escape_its_borrow() -> DrawResult {
        let mut scene = crate::Scene::default();
        let mut canvas = scene.canvas();
        let r = Rect::new(1., 2., 3., 4.);
        let turn = Transform2D {
            x_axis: Point { x: 0., y: 1. },
            y_axis: Point { x: -1., y: 0. },
            translation: Point::default(),
        };
        canvas
            .translated(10., 20.)
            .transformed(turn)
            .rect(r, [255; 4])?;
        canvas.rect(r, [0; 4])?;
        let v = scene.overlay.vertices();
        assert_eq!(v[0].position, [8., 21., 0.]);
        assert_eq!(v[2].position, [4., 24., 0.]);
        assert_eq!(v[6].position, [1., 2., 0.]);
        Ok(())
    }
}
