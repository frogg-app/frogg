//! Decides how much of the PC may be used. Pure, so every rule is tested.
use crate::{config::Config, pc::Snapshot};
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    Run {
        cpu: u8,
        browsers: u8,
        why: &'static str,
    },
    Pause(&'static str),
}

#[derive(Default)]
struct Load {
    busy: u32,
    calm: u32,
    high: bool,
}

impl Load {
    /// Whether it is high: after `SUSTAIN` looks in a row, and until as many that aren't.
    fn see(&mut self, high: bool) -> bool {
        (self.busy, self.calm) = if high {
            (self.busy + 1, 0)
        } else {
            (0, self.calm + 1)
        };
        if self.busy >= SUSTAIN {
            self.high = true;
        } else if self.calm >= SUSTAIN {
            self.high = false;
        }
        self.high
    }
}

#[derive(Default)]
pub struct Policy {
    cpu: Load,
    memory: Load,
    gpu: Load,
    over: u32,
    covered: u32,
}

const SUSTAIN: u32 = 10;

impl Policy {
    /// Called once a second.
    pub fn decide(&mut self, c: &Config, s: &Snapshot, owner_paused: bool) -> Verdict {
        let idle = s.idle >= Duration::from_secs(c.idle_minutes * 60);
        // Without a sandbox reading, count all load as someone else's: pausing too often is safer.
        let others = s.cpu - s.sandbox_cpu.unwrap_or(0.0);
        self.cpu.see(others > f64::from(c.busy_cpu_percent));
        // What a sandbox uses of these can't be told apart, so they only keep new work from
        // starting. Without that, a build would stop itself.
        if !s.working {
            let over = |used: Option<u8>, most: u8| used.is_some_and(|u| u > most);
            self.memory.see(over(s.memory, c.busy_memory_percent));
            self.gpu.see(over(s.gpu, c.busy_gpu_percent));
        }
        self.covered = if s.covered { self.covered + 1 } else { 0 };
        if owner_paused {
            Verdict::Pause("paused by the owner")
        } else if s.battery && !c.run_on_battery {
            Verdict::Pause("on battery")
        } else if s.fullscreen || self.covered >= SUSTAIN {
            Verdict::Pause("fullscreen app")
        } else if self.cpu.high {
            Verdict::Pause("the PC is busy")
        } else if self.memory.high {
            Verdict::Pause("the PC's memory is in use")
        } else if self.gpu.high {
            Verdict::Pause("the graphics card is busy")
        } else if idle {
            Verdict::Run {
                cpu: c.idle_cpu_percent,
                browsers: c.idle_browsers,
                why: "PC is idle",
            }
        } else {
            Verdict::Run {
                cpu: c.in_use_cpu_percent,
                browsers: c.in_use_browsers,
                why: "PC is in use",
            }
        }
    }

    /// The limit inside the sandbox can be undone by a job, so it is also checked from outside.
    pub fn over_limit(&mut self, s: &Snapshot, cpu: u8) -> bool {
        let over = s.sandbox_cpu.is_some_and(|c| c > f64::from(cpu) + 15.0);
        self.over = if over { self.over + 1 } else { 0 };
        if self.over >= SUSTAIN {
            self.over = 0;
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(idle_s: u64, cpu: f64, sandbox: Option<f64>) -> Snapshot {
        Snapshot {
            idle: Duration::from_secs(idle_s),
            cpu,
            sandbox_cpu: sandbox,
            ..Default::default()
        }
    }

    #[test]
    fn follows_the_owner_table() {
        let (c, mut p) = (Config::default(), Policy::default());
        assert!(matches!(
            p.decide(&c, &snap(601, 5.0, None), false),
            Verdict::Run { cpu: 80, .. }
        ));
        assert!(matches!(
            p.decide(&c, &snap(3, 5.0, None), false),
            Verdict::Run { cpu: 50, .. }
        ));
        assert!(matches!(
            p.decide(&c, &snap(601, 5.0, None), true),
            Verdict::Pause(_)
        ));
        let game = Snapshot {
            fullscreen: true,
            ..snap(601, 5.0, None)
        };
        assert!(matches!(p.decide(&c, &game, false), Verdict::Pause(_)));
        let laptop = Snapshot {
            battery: true,
            ..snap(601, 5.0, None)
        };
        assert!(matches!(p.decide(&c, &laptop, false), Verdict::Pause(_)));
    }

    #[test]
    fn pauses_for_lasting_load_but_not_for_its_own() {
        let (c, mut p) = (Config::default(), Policy::default());
        for _ in 0..30 {
            assert!(matches!(
                p.decide(&c, &snap(601, 90.0, Some(80.0)), false),
                Verdict::Run { .. }
            ));
        }
        for _ in 0..SUSTAIN - 1 {
            assert!(matches!(
                p.decide(&c, &snap(601, 90.0, Some(5.0)), false),
                Verdict::Run { .. }
            ));
        }
        assert_eq!(
            p.decide(&c, &snap(601, 90.0, Some(5.0)), false),
            Verdict::Pause("the PC is busy")
        );
        for _ in 0..SUSTAIN {
            p.decide(&c, &snap(601, 5.0, Some(0.0)), false);
        }
        assert!(matches!(
            p.decide(&c, &snap(601, 5.0, Some(0.0)), false),
            Verdict::Run { .. }
        ));
    }

    #[test]
    fn full_memory_or_a_busy_card_keeps_work_from_starting_but_does_not_stop_it() {
        let c = Config::default();
        let with = |memory, gpu, working| Snapshot {
            memory: Some(memory),
            gpu: Some(gpu),
            working,
            ..snap(601, 5.0, Some(0.0))
        };
        for (high, why) in [
            (with(95, 0, false), "the PC's memory is in use"),
            (with(40, 90, false), "the graphics card is busy"),
        ] {
            let mut p = Policy::default();
            for _ in 0..SUSTAIN - 1 {
                assert!(matches!(p.decide(&c, &high, false), Verdict::Run { .. }));
            }
            assert_eq!(p.decide(&c, &high, false), Verdict::Pause(why));
            for _ in 0..SUSTAIN - 1 {
                let v = p.decide(&c, &with(40, 0, false), false);
                assert_eq!(v, Verdict::Pause(why));
            }
            let v = p.decide(&c, &with(40, 0, false), false);
            assert!(matches!(v, Verdict::Run { .. }));
        }
        let mut p = Policy::default();
        for _ in 0..30 {
            let v = p.decide(&c, &with(95, 90, true), false);
            assert!(matches!(v, Verdict::Run { .. }));
        }
    }

    #[test]
    fn a_screenshot_does_not_stop_work_but_a_fullscreen_window_does() {
        let (c, mut p) = (Config::default(), Policy::default());
        let covered = Snapshot {
            covered: true,
            ..snap(3, 5.0, None)
        };
        for _ in 0..SUSTAIN - 1 {
            assert!(matches!(p.decide(&c, &covered, false), Verdict::Run { .. }));
        }
        assert_eq!(
            p.decide(&c, &covered, false),
            Verdict::Pause("fullscreen app")
        );
        assert!(matches!(
            p.decide(&c, &snap(3, 5.0, None), false),
            Verdict::Run { .. }
        ));
    }

    #[test]
    fn catches_a_job_that_lifts_its_own_limit() {
        let mut p = Policy::default();
        assert!((1..SUSTAIN).all(|_| !p.over_limit(&snap(0, 99.0, Some(99.0)), 50)));
        assert!(p.over_limit(&snap(0, 99.0, Some(99.0)), 50));
        assert!((0..30).all(|_| !p.over_limit(&snap(0, 60.0, Some(55.0)), 50)));
    }
}
