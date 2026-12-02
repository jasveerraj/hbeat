//! Audible alerts when CPU or RAM stays dangerously high (system about to stall).
//! Plays built-in macOS sounds through `afplay` — no audio crate, no extra memory.

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const WARN_CPU: f32 = 90.0;
const WARN_MEM: f32 = 92.0;
const CRIT_CPU: f32 = 97.0;
const CRIT_MEM: f32 = 96.0;
/// Consecutive 1 s samples above threshold before beeping (ignores brief spikes).
const SUSTAIN: u32 = 3;

pub struct Alerter {
    strikes: u32,
    last: Option<Instant>,
    pub muted: bool,
}

impl Alerter {
    pub fn new() -> Self {
        Self { strikes: 0, last: None, muted: false }
    }

    /// Call once per sample. Plays a sound when an alert is due.
    pub fn check(&mut self, cpu: f32, mem: f32) {
        if let Some(level) = self.decide(cpu, mem, Instant::now()) {
            play(level);
        }
    }

    /// Returns the alert level (1 = warning, 2 = critical) to play now, if any.
    fn decide(&mut self, cpu: f32, mem: f32, now: Instant) -> Option<u8> {
        let level = if cpu >= CRIT_CPU || mem >= CRIT_MEM {
            2
        } else if cpu >= WARN_CPU || mem >= WARN_MEM {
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
