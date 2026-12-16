//! The few things remembered between launches: window position, mute and which views were open.
//! Stored as plain `key=value` lines in ~/Library/Application Support/hbeat/settings.txt.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// The three shapes the widget can take.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum View {
    #[default]
    Card,
    Pill,
    Icon,
}

impl View {
    fn name(self) -> &'static str {
        match self {
            View::Card => "card",
            View::Pill => "pill",
            View::Icon => "icon",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Settings {
    /// Top-left corner of the window, in logical (point) screen coordinates.
    pub pos: Option<(f64, f64)>,
    pub muted: bool,
    pub view: View,
    /// Whether "See more" and, inside it, the RAM map were open.
    pub expanded: bool,
    pub ram_open: bool,
    /// Alert levels typed into the file by hand: warn_cpu, warn_mem, crit_cpu, crit_mem.
    /// Kept as written so saving never erases them.
    pub alerts: [Option<f32>; 4],
}

/// A screen rectangle in logical coordinates.
#[derive(Debug, Clone, Copy)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

pub fn default_path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join("Library/Application Support/hbeat/settings.txt"))
}

impl Settings {
    /// Unknown or damaged lines are ignored, so a bad file never stops the app.
    pub fn parse(text: &str) -> Self {
        let (mut x, mut y, mut muted, mut view) = (None, None, false, View::Card);
        let (mut expanded, mut ram_open) = (false, false);
        let mut alerts = [None; 4];
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else { continue };
            let number = || value.trim().parse::<f64>().ok().filter(|n| n.is_finite());
            match key.trim() {
                "x" => x = number(),
                "y" => y = number(),
                "muted" => muted = value.trim() == "true",
                "expanded" => expanded = value.trim() == "true",
                "ram_open" => ram_open = value.trim() == "true",
                "warn_cpu" => alerts[0] = number().map(|n| n as f32),
                "warn_mem" => alerts[1] = number().map(|n| n as f32),
                "crit_cpu" => alerts[2] = number().map(|n| n as f32),
                "crit_mem" => alerts[3] = number().map(|n| n as f32),
                "view" => {
                    view = match value.trim() {
                        "pill" => View::Pill,
                        "icon" => View::Icon,
                        _ => View::Card,
                    }
                }
                _ => {}
            }
        }
        Self { pos: x.zip(y), muted, view, expanded, ram_open, alerts }
    }

    pub fn to_text(self) -> String {
        let mut out = format!("muted={}\nview={}\nexpanded={}\nram_open={}\n", self.muted, self.view.name(), self.expanded, self.ram_open);
        if let Some((x, y)) = self.pos {
            out += &format!("x={x}\ny={y}\n");
        }
        for (name, v) in ["warn_cpu", "warn_mem", "crit_cpu", "crit_mem"].iter().zip(self.alerts) {
            if let Some(v) = v {
                out += &format!("{name}={v}\n");
            }
        }
        out
    }

    pub fn load(path: &Path) -> Self {
        fs::read_to_string(path).map(|t| Self::parse(&t)).unwrap_or_default()
    }

    /// The alert levels are only ever edited by hand, possibly while hbeat is running, so
    /// take them from the file as it is now instead of overwriting them with what was loaded.
    pub fn with_alerts_from(self, path: &Path) -> Self {
        Self { alerts: Self::load(path).alerts, ..self }
    }

    /// Write via a temporary file so a crash cannot leave a half-written one.
    pub fn save(self, path: &Path) -> io::Result<()> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, self.to_text())?;
        fs::rename(tmp, path)
    }
}

/// Where to put a window of `size` that was last at `pos`.
/// Returns `None` if that point is on no current screen (for example, a monitor was unplugged);
/// otherwise the position, nudged so the whole window stays on that screen.
pub fn restore_position(pos: (f64, f64), size: (f64, f64), screens: &[Rect]) -> Option<(f64, f64)> {
    let (x, y) = pos;
    let s = screens.iter().find(|s| x >= s.x && x < s.x + s.w && y >= s.y && y < s.y + s.h)?;
    let clamp = |v: f64, lo: f64, hi: f64| v.min(hi).max(lo);
    Some((clamp(x, s.x, s.x + s.w - size.0), clamp(y, s.y, s.y + s.h - size.1)))
}

/// Top edge for a window of `height` whose usual top-left corner is `pos`: moved up just enough
/// to keep the bottom on that screen, but never above the screen's top.
pub fn fit_top(pos: (f64, f64), height: f64, screens: &[Rect]) -> f64 {
    let (x, y) = pos;
    // Match on x first so a window parked partly below a screen still belongs to it.
    let on_x = |s: &&Rect| x >= s.x && x < s.x + s.w;
    let screen = screens
        .iter()
        .filter(on_x)
        .find(|s| y >= s.y && y < s.y + s.h)
        .or_else(|| screens.iter().find(on_x));
    match screen {
        Some(s) => y.min(s.y + s.h - height).max(s.y.min(y)),
        None => y,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAIN: Rect = Rect { x: 0.0, y: 0.0, w: 1440.0, h: 900.0 };
    const LEFT: Rect = Rect { x: -1920.0, y: 0.0, w: 1920.0, h: 1080.0 };

    #[test]
    fn text_round_trips() {
        for s in [
            Settings::default(),
            Settings { pos: Some((-120.5, 44.0)), muted: true, view: View::Icon, expanded: true, ram_open: false, alerts: [None; 4] },
            Settings { pos: None, muted: false, view: View::Pill, expanded: true, ram_open: true, alerts: [None; 4] },
            Settings { alerts: [Some(80.0), None, Some(95.5), Some(99.0)], ..Settings::default() },
        ] {
            assert_eq!(Settings::parse(&s.to_text()), s);
        }
    }

    #[test]
    fn damaged_text_is_ignored() {
        assert_eq!(Settings::parse("garbage\nx=abc\ny=5\nmuted=yes\n=\n"), Settings::default());
        assert_eq!(Settings::parse("x=NaN\ny=inf\nmuted=true"), Settings { muted: true, ..Settings::default() });
        assert_eq!(Settings::parse("view=sideways").view, View::Card);
    }

    #[test]
    fn files_from_older_versions_open_as_the_card() {
        let old = Settings::parse("muted=true\nx=10\ny=20\n");
        assert_eq!(old, Settings { pos: Some((10.0, 20.0)), muted: true, ..Settings::default() });
        assert_eq!(Settings::parse("view=icon\n").view, View::Icon);
    }

    #[test]
    fn saves_and_loads_from_disk() {
        let dir = std::env::temp_dir().join(format!("hbeat-test-{}", std::process::id()));
        let path = dir.join("nested/settings.txt");
        assert_eq!(Settings::load(&path), Settings::default()); // missing file
        let s = Settings { pos: Some((10.0, 20.0)), muted: true, view: View::Pill, ..Settings::default() };
        s.save(&path).unwrap();
        assert_eq!(Settings::load(&path), s);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn lines_typed_while_running_survive_the_next_save() {
        let dir = std::env::temp_dir().join(format!("hbeat-edit-{}", std::process::id()));
        let path = dir.join("settings.txt");
        let running = Settings::default();
        running.save(&path).unwrap();
        fs::write(&path, running.to_text() + "warn_cpu=80\n").unwrap(); // typed by the user
        Settings { muted: true, ..running }.with_alerts_from(&path).save(&path).unwrap();
        let after = Settings::load(&path);
        assert_eq!((after.muted, after.alerts[0]), (true, Some(80.0)));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn on_screen_position_is_kept() {
        assert_eq!(restore_position((100.0, 200.0), (280.0, 234.0), &[MAIN]), Some((100.0, 200.0)));
        assert_eq!(restore_position((-500.0, 50.0), (280.0, 234.0), &[MAIN, LEFT]), Some((-500.0, 50.0)));
    }

    #[test]
    fn position_near_an_edge_is_nudged_inside() {
        // e.g. saved while shrunk to the small icon in the bottom-right corner
        assert_eq!(restore_position((1400.0, 860.0), (280.0, 234.0), &[MAIN]), Some((1160.0, 666.0)));
    }

    #[test]
    fn tall_view_is_raised_only_as_far_as_needed() {
        assert_eq!(fit_top((100.0, 100.0), 742.0, &[MAIN]), 100.0); // already fits
        assert_eq!(fit_top((100.0, 666.0), 540.0, &[MAIN]), 360.0);
        assert_eq!(fit_top((-500.0, 800.0), 742.0, &[MAIN, LEFT]), 338.0); // other screen
    }

    #[test]
    fn view_taller_than_the_screen_stops_at_the_top() {
        let small = Rect { x: 0.0, y: 0.0, w: 1280.0, h: 720.0 };
        assert_eq!(fit_top((10.0, 400.0), 742.0, &[small]), 0.0);
        assert_eq!(fit_top((5000.0, 400.0), 742.0, &[small]), 400.0); // on no screen: leave it
    }

    #[test]
    fn position_on_a_missing_screen_is_rejected() {
        assert_eq!(restore_position((-500.0, 50.0), (280.0, 234.0), &[MAIN]), None);
        assert_eq!(restore_position((0.0, 0.0), (280.0, 234.0), &[]), None);
    }
}
