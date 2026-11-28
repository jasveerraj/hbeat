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

    /// Call once per sample.
    pub fn check(&mut self, cpu: f32, mem: f32) {
        let level = if cpu >= CRIT_CPU || mem >= CRIT_MEM {
            2
        } else if cpu >= WARN_CPU || mem >= WARN_MEM {
            1
        } else {
            0
        };
        if level == 0 {
            self.strikes = 0;
            return;
        }
        self.strikes += 1;
        if self.muted || self.strikes < SUSTAIN {
            return;
        }
        let cooldown = Duration::from_secs(if level == 2 { 8 } else { 30 });
        if self.last.map_or(true, |t| t.elapsed() >= cooldown) {
            self.last = Some(Instant::now());
            play(level);
        }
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
