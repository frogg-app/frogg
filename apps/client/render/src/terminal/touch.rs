//! Scrolling the terminal with a finger: when a touch counts as a scroll, how many lines it has
//! moved, and how the scroll runs out after it is let go.

/// How far a finger moves before the touch is a scroll. Up to then it may be a tap, or a long
/// press that selects text.
const SLOP: f64 = 8.0;
/// Only movement this recent says how fast the finger was when it let go, in ms.
const RECENT: f64 = 100.0;
/// Slower than this (px/ms) the scroll stops.
const STILL: f64 = 0.02;
/// What is left of the speed after one ms.
const DECAY: f64 = 0.998;

/// One finger on the terminal. Positive movement is down, which shows older lines.
#[derive(Debug, Clone, Default)]
pub struct Drag {
    pub pointer: i32,
    start: (f64, f64),
    last: f64,
    /// Movement not yet a whole line.
    rest: f64,
    scrolls: bool,
    recent: Vec<(f64, f64)>,
}

impl Drag {
    pub fn new(pointer: i32, x: f64, y: f64) -> Self {
        Self {
            pointer,
            start: (x, y),
            last: y,
            ..Self::default()
        }
    }

    pub fn scrolls(&self) -> bool {
        self.scrolls
    }

    /// The finger moved to a point at `time`. Returns the whole lines it scrolled.
    pub fn moved(&mut self, x: f64, y: f64, time: f64, line: f64, selecting: bool) -> i32 {
        if !self.scrolls {
            let (dx, dy) = ((x - self.start.0).abs(), (y - self.start.1).abs());
            if selecting || dy <= SLOP || dy <= dx {
                return 0;
            }
            self.scrolls = true;
            self.last = y;
            self.recent.push((time, y));
            return 0;
        }
        self.recent.retain(|(at, _)| time - at <= RECENT);
        self.recent.push((time, y));
        let moved = y - self.last;
        self.last = y;
        whole_lines(&mut self.rest, moved, line)
    }

    /// How fast the finger was when it let go at `time`, in px/ms.
    pub fn speed(&self, time: f64) -> f64 {
        let recent = |(at, _): &&(f64, f64)| time - at <= RECENT;
        let (Some(first), Some(last)) = (
            self.recent.iter().find(recent),
            self.recent.iter().rfind(recent),
        ) else {
            return 0.0;
        };
        let took = last.0 - first.0;
        if took <= 0.0 {
            0.0
        } else {
            (last.1 - first.1) / took
        }
    }
}

/// Adds `moved` px to `rest` and takes the whole lines out of it.
fn whole_lines(rest: &mut f64, moved: f64, line: f64) -> i32 {
    if line <= 0.0 {
        return 0;
    }
    *rest += moved;
    let lines = (*rest / line).trunc();
    *rest -= lines * line;
    lines as i32
}

/// A scroll running out after the finger let go.
#[derive(Debug, Clone, Default)]
pub struct Fling {
    speed: f64,
    rest: f64,
}

impl Fling {
    pub fn new(speed: f64) -> Option<Self> {
        // A flick across a phone is 2 to 4 px/ms.
        let speed = speed.clamp(-6.0, 6.0);
        (speed.abs() > STILL * 5.0).then_some(Self { speed, rest: 0.0 })
    }

    /// The whole lines scrolled in the next `ms`; None once it has stopped.
    pub fn step(&mut self, ms: f64, line: f64) -> Option<i32> {
        if self.speed.abs() < STILL {
            return None;
        }
        // A tab in the background gets no frames: do not catch up on them.
        let ms = ms.clamp(0.0, 64.0);
        let moved = self.speed * ms;
        self.speed *= DECAY.powf(ms);
        Some(whole_lines(&mut self.rest, moved, line))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drag_scrolls_by_whole_lines_and_keeps_the_rest() {
        let mut drag = Drag::new(1, 50.0, 100.0);
        assert_eq!(drag.moved(50.0, 106.0, 0.0, 16.0, false), 0);
        assert!(!drag.scrolls());
        assert_eq!(drag.moved(50.0, 109.0, 10.0, 16.0, false), 0);
        assert!(drag.scrolls());
        assert_eq!(drag.moved(50.0, 135.0, 20.0, 16.0, false), 1);
        assert_eq!(drag.moved(50.0, 141.0, 30.0, 16.0, false), 1);
        assert_eq!(drag.moved(50.0, 77.0, 40.0, 16.0, false), -4);
    }

    #[test]
    fn sideways_and_selecting_touches_are_left_alone() {
        let mut sideways = Drag::new(1, 0.0, 0.0);
        sideways.moved(40.0, 20.0, 0.0, 16.0, false);
        assert!(!sideways.scrolls());
        let mut selecting = Drag::new(1, 0.0, 0.0);
        selecting.moved(0.0, 40.0, 0.0, 16.0, true);
        assert!(!selecting.scrolls());
    }

    #[test]
    fn a_flick_runs_on_and_stops_and_a_held_finger_does_not() {
        let mut drag = Drag::new(1, 0.0, 0.0);
        for i in 1..=5 {
            let i = f64::from(i);
            drag.moved(0.0, i * 30.0, i * 16.0, 16.0, false);
        }
        assert!(drag.speed(80.0) > 1.5);
        assert_eq!(drag.speed(500.0), 0.0);
        assert!(Fling::new(0.0).is_none());

        let mut fling = Fling::new(drag.speed(80.0)).unwrap();
        let (mut lines, mut frames) = (0, 0);
        while let Some(n) = fling.step(16.0, 16.0) {
            lines += n;
            frames += 1;
            assert!(frames < 1000);
        }
        assert!(lines > 20, "{lines}");
    }
}
