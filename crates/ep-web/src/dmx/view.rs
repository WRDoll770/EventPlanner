//! Ausschnitt der Draufsicht: rechnet zwischen Bildpunkten und Metern um.

/// Eine Stelle im Plan in Metern. x zeigt nach rechts, y nach hinten.
pub type Point = [f64; 2];

const MIN_SCALE: f64 = 0.002;
const MAX_SCALE: f64 = 2.0;
/// Rand um alle Geräte in Bildpunkten, damit auch die Beschriftung passt.
const MARGIN: f64 = 44.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    pub center: Point,
    /// Meter je Bildpunkt.
    pub scale: f64,
}

impl View {
    /// Der kleinste Ausschnitt, in dem alles zu sehen ist.
    pub fn around(points: impl IntoIterator<Item = Point>, size: [f64; 2]) -> Self {
        let mut points = points.into_iter();
        let first = points.next().unwrap_or_default();
        let (mut low, mut high) = (first, first);
        for point in points {
            for axis in 0..2 {
                low[axis] = low[axis].min(point[axis]);
                high[axis] = high[axis].max(point[axis]);
            }
        }
        let scale = |axis: usize| (high[axis] - low[axis]) / (size[axis] - 2.0 * MARGIN).max(1.0);
        Self {
            center: [(low[0] + high[0]) / 2.0, (low[1] + high[1]) / 2.0],
            // Ein einzelnes Gerät soll nicht den ganzen Platz füllen.
            scale: scale(0).max(scale(1)).clamp(0.015, MAX_SCALE),
        }
    }

    /// `pixel` zählt ab der linken oberen Ecke.
    pub fn to_plan(self, pixel: [f64; 2], size: [f64; 2]) -> Point {
        [
            self.center[0] + (pixel[0] - size[0] / 2.0) * self.scale,
            self.center[1] - (pixel[1] - size[1] / 2.0) * self.scale,
        ]
    }

    /// Verändert die Vergrößerung. Die Stelle unter `pixel` bleibt, wo sie ist.
    pub fn zoomed(self, factor: f64, pixel: [f64; 2], size: [f64; 2]) -> Self {
        let fixed = self.to_plan(pixel, size);
        let scale = (self.scale * factor).clamp(MIN_SCALE, MAX_SCALE);
        let change = scale / self.scale;
        let center = [0, 1].map(|axis| fixed[axis] + (self.center[axis] - fixed[axis]) * change);
        Self { center, scale }
    }

    /// Verschiebt den Ausschnitt um so viele Bildpunkte.
    pub fn moved(self, by: [f64; 2]) -> Self {
        Self {
            center: [
                self.center[0] - by[0] * self.scale,
                self.center[1] + by[1] * self.scale,
            ],
            ..self
        }
    }

    /// Für das Attribut `viewBox`. Dort zeigt y nach unten.
    pub fn view_box(self, size: [f64; 2]) -> String {
        let [width, height] = size.map(|pixels| pixels * self.scale);
        let left = self.center[0] - width / 2.0;
        let top = -self.center[1] - height / 2.0;
        format!("{left} {top} {width} {height}")
    }

    /// Abstand der Rasterlinien in Metern, sodass sie nicht zu eng stehen.
    pub fn grid(self) -> f64 {
        let steps = [1.0, 5.0, 10.0, 50.0];
        let wide = |step: &f64| step / self.scale >= 24.0;
        steps.into_iter().find(wide).unwrap_or(100.0)
    }
}

/// Das nächste Ding höchstens `reach` Meter entfernt.
pub fn nearest<T>(
    things: impl IntoIterator<Item = (T, Point)>,
    at: Point,
    reach: f64,
) -> Option<T> {
    let distance = |point: Point| (point[0] - at[0]).hypot(point[1] - at[1]);
    let near = things
        .into_iter()
        .map(|(thing, point)| (thing, distance(point)))
        .filter(|(_, distance)| *distance <= reach);
    near.min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(thing, _)| thing)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: [f64; 2] = [800.0, 400.0];

    fn close(a: Point, b: Point) -> bool {
        (a[0] - b[0]).abs() < 1e-9 && (a[1] - b[1]).abs() < 1e-9
    }

    #[test]
    fn everything_fits_with_a_margin() {
        let points = [[-10.0, 0.0], [30.0, 5.0], [0.0, -20.0]];
        let view = View::around(points, SIZE);
        let [low, high] = [[0.0, 400.0], [800.0, 0.0]].map(|pixel| view.to_plan(pixel, SIZE));
        for point in points {
            for axis in 0..2 {
                assert!(low[axis] < point[axis] && point[axis] < high[axis]);
            }
        }
        // Auch ohne Geräte und ohne gemessene Größe kommt etwas Brauchbares heraus.
        assert!(View::around([], [0.0, 0.0]).scale > 0.0);
        assert_eq!(View::around([], SIZE).center, [0.0, 0.0]);
    }

    #[test]
    fn up_on_the_screen_is_further_back() {
        let view = View {
            center: [5.0, 5.0],
            scale: 0.1,
        };
        assert!(close(view.to_plan([400.0, 200.0], SIZE), [5.0, 5.0]));
        assert!(close(view.to_plan([410.0, 190.0], SIZE), [6.0, 6.0]));
        assert_eq!(view.view_box(SIZE), "-35 -25 80 40");
    }

    #[test]
    fn zooming_keeps_the_place_under_the_pointer() {
        let view = View::around([[0.0, 0.0], [40.0, 10.0]], SIZE);
        let pixel = [123.0, 45.0];
        // Auch an den Grenzen der Vergrößerung.
        for factor in [0.5, 2.0, 1e-9, 1e9] {
            let zoomed = view.zoomed(factor, pixel, SIZE);
            assert!(close(
                view.to_plan(pixel, SIZE),
                zoomed.to_plan(pixel, SIZE)
            ));
        }
    }

    #[test]
    fn dragging_the_plan_follows_the_pointer() {
        let view = View::around([[0.0, 0.0], [40.0, 10.0]], SIZE);
        let grabbed = view.to_plan([100.0, 100.0], SIZE);
        let moved = view.moved([30.0, -20.0]);
        assert!(close(moved.to_plan([130.0, 80.0], SIZE), grabbed));
    }

    #[test]
    fn only_near_things_are_hit() {
        let things = [("a", [0.0, 0.0]), ("b", [1.0, 0.0])];
        assert_eq!(nearest(things, [0.8, 0.1], 0.5), Some("b"));
        assert_eq!(nearest(things, [3.0, 0.0], 0.5), None);
    }
}
