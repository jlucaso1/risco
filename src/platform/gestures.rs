/// Lifetime of one continuous gesture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GesturePhase {
    /// First contact.
    Begin,
    /// Movement relative to the preceding event.
    Update,
    /// Movement after contact ended.
    Momentum,
    /// The gesture completed.
    End,
    /// The window system abandoned the gesture.
    Cancel,
}

/// Trackpad or touch interaction in backing pixels with positive Y down.
/// A device can deliver rotation and magnification together or separately.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Gesture {
    /// Two-finger transform.
    Pinch {
        /// Multiplicative change since the last update, one at rest.
        scale: f32,
        /// Clockwise rotation in radians since the previous update.
        rotation: f32,
        /// Movement of the gesture center.
        delta: [f32; 2],
    },
    /// Translation in backing pixels, or a unit direction for discrete swipes.
    Swipe {
        /// Horizontal and vertical movement.
        delta: [f32; 2],
    },
    /// A scroll phase change. Values arrive as ordinary pointer axes.
    Scroll,
}

#[cfg(any(target_os = "linux", windows, test))]
pub(super) fn relative(previous: &std::cell::Cell<f32>, scale: f32) -> f32 {
    if !scale.is_finite() || scale <= 0. {
        return 1.;
    }
    let old = previous.replace(scale);
    if old <= 0. { 1. } else { scale / old }
}
#[cfg(test)]
mod tests {
    #[test]
    fn relative_scale_restarts_without_dividing_by_zero() {
        let state = std::cell::Cell::new(0.);
        for (v, ratio) in [(2., 1.), (0., 1.), (3., 1.5), (1.5, 0.5)] {
            assert_eq!(super::relative(&state, v), ratio);
        }
    }
}
