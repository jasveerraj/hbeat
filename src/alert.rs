//! Audible alerts when CPU or RAM stays dangerously high (system about to stall).
//! Plays built-in macOS sounds through `afplay` — no audio crate, no extra memory.

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// The percentages at which the alerts start; the defaults can be changed in settings.txt.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Thresholds {
    pub warn_cpu: f32,
    pub warn_mem: f32,
    pub crit_cpu: f32,
    pub crit_mem: f32,
}

impl Default for Thresholds {
    fn default() -> Self {
        Self { warn_cpu: 90.0, warn_mem: 92.0, crit_cpu: 97.0, crit_mem: 96.0 }
    }
}

impl Thresholds {
    /// Applies `[warn_cpu, warn_mem, crit_cpu, crit_mem]` overrides. A value is used only if it is
    /// between 1 and 100, and a warning must stay below its critical level; otherwise the
    /// defaults for that CPU or memory pair are kept.
    pub fn with_overrides(o: [Option<f32>; 4]) -> Self {
        let d = Self::default();
        let ok = |v: Option<f32>, fallback: f32| v.filter(|n| (1.0..=100.0).contains(n)).unwrap_or(fallback);
        let (warn_cpu, crit_cpu) = (ok(o[0], d.warn_cpu), ok(o[2], d.crit_cpu));
        let (warn_mem, crit_mem) = (ok(o[1], d.warn_mem), ok(o[3], d.crit_mem));
        let pair = |warn, crit, dw, dc| if warn < crit { (warn, crit) } else { (dw, dc) };
        let (warn_cpu, crit_cpu) = pair(warn_cpu, crit_cpu, d.warn_cpu, d.crit_cpu);
        let (warn_mem, crit_mem) = pair(warn_mem, crit_mem, d.warn_mem, d.crit_mem);
        Self { warn_cpu, warn_mem, crit_cpu, crit_mem }
    }
}
/// Consecutive 1 s samples above threshold before beeping (ignores brief spikes).
const SUSTAIN: u32 = 3;

pub struct Alerter {
    th: Thresholds,
    strikes: u32,
    last: Option<Instant>,
    pub muted: bool,
}

impl Alerter {
    #[cfg(test)]
    pub fn new() -> Self {
        Self::with_thresholds(Thresholds::default())
    }

    pub fn with_thresholds(th: Thresholds) -> Self {
        Self { th, strikes: 0, last: None, muted: false }
    }

    /// Call once per sample. Plays a sound when an alert is due.
    pub fn check(&mut self, cpu: f32, mem: f32) {
        if let Some(level) = self.decide(cpu, mem, Instant::now()) {
            play(level);
        }
    }

    /// Returns the alert level (1 = warning, 2 = critical) to play now, if any.
    fn decide(&mut self, cpu: f32, mem: f32, now: Instant) -> Option<u8> {
        let th = self.th;
        let level = if cpu >= th.crit_cpu || mem >= th.crit_mem {
            2
        } else if cpu >= th.warn_cpu || mem >= th.warn_mem {
            1
        } else {
            0
        };
        if level == 0 {
            self.strikes = 0;
            return None;
        }
        self.strikes += 1;
        if self.muted || self.strikes < SUSTAIN {
            return None;
        }
        let cooldown = Duration::from_secs(if level == 2 { 8 } else { 30 });
        if self.last.map_or(true, |t| now.duration_since(t) >= cooldown) {
            self.last = Some(now);
            return Some(level);
        }
        None
    }

    pub fn test(&self) {
        play(2);
    }
}

fn play(level: u8) {
    // High: urgent double "Sosumi"; warning: single "Funk".
    let (sound, times) = if level == 2 { ("Sosumi", 2) } else { ("Funk", 1) };
    std::thread::spawn(move || {
        for _ in 0..times {
            let child = Command::new("/usr/bin/afplay")
                .arg(format!("/System/Library/Sounds/{sound}.aiff"))
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
            if let Ok(mut c) = child {
                let _ = c.wait();
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Feed `n` identical one-second samples and return what each one decided.
    fn feed(a: &mut Alerter, cpu: f32, mem: f32, start: Instant, n: u64) -> Vec<Option<u8>> {
        (0..n).map(|i| a.decide(cpu, mem, start + Duration::from_secs(i))).collect()
    }

    #[test]
    fn custom_thresholds_apply_and_bad_ones_are_ignored() {
        let t = Thresholds::with_overrides([Some(80.0), None, Some(95.0), None]);
        assert_eq!((t.warn_cpu, t.crit_cpu, t.warn_mem, t.crit_mem), (80.0, 95.0, 92.0, 96.0));
        let mut a = Alerter::with_thresholds(t);
        assert_eq!(feed(&mut a, 85.0, 0.0, Instant::now(), 3)[2], Some(1));
        let d = Thresholds::default();
        for bad in [
            [Some(0.0), Some(f32::NAN), Some(150.0), Some(-3.0)], // out of range
            [Some(99.0), Some(97.0), Some(97.0), Some(96.0)],     // warning not below critical
        ] {
            assert_eq!(Thresholds::with_overrides(bad), d, "{bad:?}");
        }
        // only the broken pair falls back
        let t = Thresholds::with_overrides([Some(99.0), Some(70.0), Some(97.0), Some(90.0)]);
        assert_eq!((t.warn_cpu, t.crit_cpu, t.warn_mem, t.crit_mem), (90.0, 97.0, 70.0, 90.0));
    }

    #[test]
    fn calm_system_never_alerts() {
        let mut a = Alerter::new();
        assert!(feed(&mut a, 50.0, 60.0, Instant::now(), 20).iter().all(Option::is_none));
    }

    #[test]
    fn thresholds_are_inclusive_and_exact() {
        for (cpu, mem, expect) in [
            (89.9, 0.0, None), (90.0, 0.0, Some(1)), (96.9, 0.0, Some(1)), (97.0, 0.0, Some(2)),
            (0.0, 91.9, None), (0.0, 92.0, Some(1)), (0.0, 95.9, Some(1)), (0.0, 96.0, Some(2)),
        ] {
            let mut a = Alerter::new();
            let got = feed(&mut a, cpu, mem, Instant::now(), 3)[2];
            assert_eq!(got, expect, "cpu={cpu} mem={mem}");
        }
    }

    #[test]
    fn needs_three_samples_in_a_row() {
        let mut a = Alerter::new();
        let r = feed(&mut a, 95.0, 0.0, Instant::now(), 3);
        assert_eq!(r, vec![None, None, Some(1)]);
    }

    #[test]
    fn a_brief_spike_is_ignored() {
        let mut a = Alerter::new();
        let t = Instant::now();
        assert_eq!(a.decide(95.0, 0.0, t), None);
        assert_eq!(a.decide(95.0, 0.0, t + Duration::from_secs(1)), None);
        assert_eq!(a.decide(10.0, 0.0, t + Duration::from_secs(2)), None); // calm resets the count
        assert_eq!(a.decide(95.0, 0.0, t + Duration::from_secs(3)), None);
        assert_eq!(a.decide(95.0, 0.0, t + Duration::from_secs(4)), None);
        assert_eq!(a.decide(95.0, 0.0, t + Duration::from_secs(5)), Some(1));
    }

    #[test]
    fn warning_repeats_at_most_every_30_seconds() {
        let mut a = Alerter::new();
        let r = feed(&mut a, 92.0, 0.0, Instant::now(), 40);
        let fired: Vec<usize> = r.iter().enumerate().filter(|(_, x)| x.is_some()).map(|(i, _)| i).collect();
        assert_eq!(fired, vec![2, 32]);
    }

    #[test]
    fn critical_repeats_at_most_every_8_seconds() {
        let mut a = Alerter::new();
        let r = feed(&mut a, 99.0, 0.0, Instant::now(), 20);
        let fired: Vec<usize> = r.iter().enumerate().filter(|(_, x)| x.is_some()).map(|(i, _)| i).collect();
        assert_eq!(fired, vec![2, 10, 18]);
        assert!(r.iter().flatten().all(|l| *l == 2));
    }

    #[test]
    fn muting_silences_everything() {
        let mut a = Alerter::new();
        a.muted = true;
        assert!(feed(&mut a, 99.0, 99.0, Instant::now(), 30).iter().all(Option::is_none));
    }
}
