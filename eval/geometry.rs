//! Rectangle arithmetic for truth and scoring. Every rectangle is in one page's frame
//! with the origin at the top left; the unit (PDF points or pixels) is the caller's.

use lysilogy::model::Rect;

#[must_use]
pub fn rect(x_min: f32, y_min: f32, x_max: f32, y_max: f32) -> Rect {
    Rect { x_min, y_min, x_max, y_max }
}

/// The area, or 0 for a rectangle with no extent.
#[must_use]
pub fn area(r: Rect) -> f32 {
    r.width().max(0.0) * r.height().max(0.0)
}

#[must_use]
pub fn intersection(a: Rect, b: Rect) -> Rect {
    rect(a.x_min.max(b.x_min), a.y_min.max(b.y_min), a.x_max.min(b.x_max), a.y_max.min(b.y_max))
}

#[must_use]
pub fn union(a: Rect, b: Rect) -> Rect {
    rect(a.x_min.min(b.x_min), a.y_min.min(b.y_min), a.x_max.max(b.x_max), a.y_max.max(b.y_max))
}

/// Intersection over union: 1 for equal rectangles, 0 for disjoint or empty ones.
#[must_use]
pub fn iou(a: Rect, b: Rect) -> f32 {
    let shared = area(intersection(a, b));
    let total = area(a) + area(b) - shared;
    if total <= 0.0 { 0.0 } else { shared / total }
}

/// The share of `inner`'s area that lies inside `outer`.
#[must_use]
pub fn coverage(inner: Rect, outer: Rect) -> f32 {
    let whole = area(inner);
    if whole <= 0.0 { 0.0 } else { area(intersection(inner, outer)) / whole }
}

/// `r` with `by` added to each side.
#[must_use]
pub fn grown(r: Rect, by: f32) -> Rect {
    rect(r.x_min - by, r.y_min - by, r.x_max + by, r.y_max + by)
}

#[must_use]
pub fn scaled(r: Rect, factor: f32) -> Rect {
    rect(r.x_min * factor, r.y_min * factor, r.x_max * factor, r.y_max * factor)
}

/// A rotation about a centre followed by a scale, as a scan variant applies to a page
/// image. `apply` gives the axis-aligned bounds of the transformed rectangle, which is
/// what a reader would draw around the tilted figure.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Tilt {
    /// Clockwise on screen, in degrees.
    pub degrees: f32,
    pub centre_x: f32,
    pub centre_y: f32,
}

impl Tilt {
    #[must_use]
    pub fn apply(self, r: Rect) -> Rect {
        let (sin, cos) = self.degrees.to_radians().sin_cos();
        let turn = |x: f32, y: f32| {
            let (dx, dy) = (x - self.centre_x, y - self.centre_y);
            (self.centre_x + dx * cos - dy * sin, self.centre_y + dx * sin + dy * cos)
        };
        let corners =
            [turn(r.x_min, r.y_min), turn(r.x_max, r.y_min), turn(r.x_min, r.y_max), turn(r.x_max, r.y_max)];
        let fold = |pick: fn(f32, f32) -> f32, axis: fn(&(f32, f32)) -> f32| {
            corners.iter().map(axis).reduce(pick).unwrap_or(0.0)
        };
        rect(
            fold(f32::min, |c| c.0),
            fold(f32::min, |c| c.1),
            fold(f32::max, |c| c.0),
            fold(f32::max, |c| c.1),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_give_one_when_rectangles_are_equal_and_zero_when_disjoint() {
        let a = rect(0.0, 0.0, 10.0, 10.0);
        assert!((iou(a, a) - 1.0).abs() < 1e-6);
        assert!(iou(a, rect(20.0, 0.0, 30.0, 10.0)).abs() < 1e-6);
        assert!(iou(a, rect(10.0, 0.0, 20.0, 10.0)).abs() < 1e-6, "touching edges share no area");
    }

    #[test]
    fn should_give_a_third_when_half_of_each_rectangle_overlaps() {
        let overlap = iou(rect(0.0, 0.0, 10.0, 10.0), rect(5.0, 0.0, 15.0, 10.0));
        assert!((overlap - 1.0 / 3.0).abs() < 1e-6, "{overlap}");
    }

    #[test]
    fn should_give_zero_when_a_rectangle_is_empty_or_reversed() {
        let a = rect(0.0, 0.0, 10.0, 10.0);
        assert!(iou(a, rect(5.0, 5.0, 5.0, 5.0)).abs() < 1e-6);
        assert!(iou(a, rect(8.0, 8.0, 2.0, 2.0)).abs() < 1e-6);
        assert!(iou(rect(0.0, 0.0, 0.0, 0.0), rect(0.0, 0.0, 0.0, 0.0)).abs() < 1e-6);
    }

    #[test]
    fn should_keep_a_rectangle_when_the_tilt_is_zero_and_widen_it_when_turned() {
        let r = rect(40.0, 40.0, 60.0, 50.0);
        let none = Tilt { degrees: 0.0, centre_x: 50.0, centre_y: 50.0 };
        assert_eq!(none.apply(r), r);
        let quarter = Tilt { degrees: 90.0, centre_x: 50.0, centre_y: 50.0 }.apply(r);
        let expected = rect(50.0, 40.0, 60.0, 60.0);
        for (got, want) in [
            (quarter.x_min, expected.x_min),
            (quarter.y_min, expected.y_min),
            (quarter.x_max, expected.x_max),
            (quarter.y_max, expected.y_max),
        ] {
            assert!((got - want).abs() < 1e-3, "{quarter:?}");
        }
    }
}
