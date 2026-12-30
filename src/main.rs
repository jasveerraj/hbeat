//! hbeat — an ultra-light floating CPU / RAM widget for macOS.
//!
//! Design goals: tiny memory footprint, ~0% CPU. Software rendering (tiny-skia),
//! one redraw per second (plus a short slide animation on expand), no GPU context, no webview.

mod alert;
mod gfx;
mod login;
mod settings;
mod stats;

use std::num::NonZeroU32;
use std::rc::Rc;
use std::time::{Duration, Instant};

use winit::application::ApplicationHandler;
use winit::dpi::{LogicalPosition, LogicalSize, PhysicalPosition};
use winit::event::{ElementState, MouseButton, StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, NamedKey};
use winit::monitor::MonitorHandle;
use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS, WindowAttributesExtMacOS};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::{Window, WindowId, WindowLevel};

use gfx::Renderer;
use alert::{Alerter, Thresholds};
use settings::{Rect, Settings, View};
use stats::Sampler;

const TICK: Duration = Duration::from_millis(1000);
const FULL: (f64, f64) = (280.0, 234.0);
const ICON: (f64, f64) = (52.0, 52.0);
const EXPANDED: (f64, f64) = (280.0, 540.0);
const RAM_OPEN: (f64, f64) = (280.0, 742.0);
/// Logical y-range of the "RAM map" toggle row (inside the expanded area).
const RAM_Y: (f64, f64) = (500.0, 530.0);
/// Logical y-range of the "See more" toggle row.
const TOGGLE_Y: (f64, f64) = (204.0, 234.0);
const COMPACT: (f64, f64) = (196.0, 44.0);

struct App {
    /// Command or Control is held: a shortcut meant for the system, not for us.
    command: bool,
    window: Option<Rc<Window>>,
    surface: Option<softbuffer::Surface<Rc<Window>, Rc<Window>>>,
    ctx: Option<softbuffer::Context<Rc<Window>>>,
    sampler: Sampler,
    alerter: Alerter,
    renderer: Renderer,
    compact: bool,
    expanded: bool,
    icon: bool,
    ram_open: bool,
    cur: (f64, f64),
    target_h: f64,
    animating: bool,
    next_anim: Instant,
    cursor_x: f64,
    cursor_y: f64,
    cursor_p: PhysicalPosition<f64>,
    press: Option<(PhysicalPosition<f64>, bool)>,
    last_click: Option<Instant>,
    next_tick: Instant,
    /// What is currently on disk, and whether the window has moved since.
    saved: Settings,
    moved: bool,
    /// Set while a tall view has pushed the window up from where the user left it.
    raised: Option<Raised>,
}

#[derive(Clone, Copy)]
struct Raised {
    /// Where the window belongs once it shrinks again.
    home: (f64, f64),
    /// Where we put it. If it is no longer there, the user has dragged it.
    at: (f64, f64),
}

impl App {
    fn new() -> Self {
        let saved = settings::default_path().map(|p| Settings::load(&p)).unwrap_or_default();
        let mut app = Self {
            command: false,
            saved,
            moved: false,
            raised: None,
            window: None,
            surface: None,
            ctx: None,
            sampler: Sampler::new(),
            alerter: Alerter::with_thresholds(Thresholds::with_overrides(saved.alerts)),
            renderer: Renderer::new(),
            compact: false,
            expanded: false,
            icon: false,
            ram_open: false,
            cur: FULL,
            target_h: FULL.1,
            animating: false,
            next_anim: Instant::now(),
            cursor_x: 0.0,
            cursor_y: 0.0,
            cursor_p: PhysicalPosition::new(0.0, 0.0),
            press: None,
            last_click: None,
            next_tick: Instant::now() + TICK,
        };
        app.renderer.login = login_state();
        app.icon = saved.view == View::Icon;
        app.compact = saved.view == View::Pill;
        app.expanded = saved.expanded;
        app.ram_open = saved.ram_open;
        app.cur = app.size();
        app.target_h = app.cur.1;
        app.alerter.muted = saved.muted;
        app.sampler.muted = saved.muted;
        app
    }

    fn toggle_login(&mut self) {
        let (Some(exe), Some(plist), Some(on)) = (installed_exe(), plist_path(), self.renderer.login) else { return };
        // A failed write leaves the box as it was, because the state is read back from disk.
        let _ = login::set(&plist, &exe, !on);
        self.renderer.login = login_state();
        if let Some(w) = &self.window { w.request_redraw(); }
    }

    fn view(&self) -> View {
        if self.icon { View::Icon } else if self.compact { View::Pill } else { View::Card }
    }

    /// Remember position, mute and views. Writes only when something changed; failures are ignored.
    fn save_settings(&mut self) {
        let Some(path) = settings::default_path() else { return };
        let now = Settings {
            pos: self.home_position().or(self.saved.pos),
            muted: self.alerter.muted,
            view: self.view(),
            expanded: self.expanded,
            ram_open: self.ram_open,
            alerts: self.saved.alerts,
        }
        .with_alerts_from(&path);
        if now != self.saved && now.save(&path).is_ok() {
            self.saved = now;
        }
    }

    /// Top-left corner of the window in logical coordinates.
    fn position(&self) -> Option<(f64, f64)> {
        let win = self.window.as_ref()?;
        let p = win.outer_position().ok()?.to_logical::<f64>(win.scale_factor());
        Some((p.x, p.y))
    }

    /// Where the user left the window, ignoring any temporary raise.
    fn home_position(&self) -> Option<(f64, f64)> {
        let now = self.position()?;
        Some(match self.raised {
            Some(r) if (r.at.0 - now.0).abs() < 1.0 && (r.at.1 - now.1).abs() < 1.0 => r.home,
            _ => now,
        })
    }

    /// Move the window up while a tall view would hang off the bottom, and back as it shrinks.
    fn keep_on_screen(&mut self, height: f64) {
        let (Some(win), Some(home)) = (self.window.clone(), self.home_position()) else { return };
        // The card and smaller views stay exactly where the user put them.
        let y = if height > FULL.1 {
            settings::fit_top(home, height, &screens(win.available_monitors()))
        } else {
            home.1
        };
        if self.raised.is_none() && y == home.1 {
            return;
        }
        win.set_outer_position(LogicalPosition::new(home.0, y));
        self.raised = (y != home.1).then(|| Raised { home, at: self.position().unwrap_or((home.0, y)) });
    }

    fn size(&self) -> (f64, f64) {
        if self.icon { ICON } else if self.compact { COMPACT } else if self.expanded { if self.ram_open { RAM_OPEN } else { EXPANDED } } else { FULL }
    }

    /// Resize for the current mode. Height changes at constant width slide smoothly.
    fn apply_size(&mut self) {
        let (w, h) = self.size();
        if (w - self.cur.0).abs() < 0.5 && !self.icon && !self.compact {
            self.target_h = h;
            self.animating = true;
            self.next_anim = Instant::now();
        } else {
            self.cur = (w, h);
            self.animating = false;
            if let Some(win) = self.window.clone() {
                let _ = win.request_inner_size(LogicalSize::new(w, h));
                self.keep_on_screen(h);
                win.request_redraw();
            }
        }
        self.save_settings();
    }

    fn step_anim(&mut self) {
        let diff = self.target_h - self.cur.1;
        if diff.abs() < 1.5 {
            self.cur.1 = self.target_h;
            self.animating = false;
        } else {
            self.cur.1 += diff * 0.32; // ease-out
        }
        if let Some(win) = self.window.clone() {
            let _ = win.request_inner_size(LogicalSize::new(self.cur.0, self.cur.1.round()));
            self.keep_on_screen(self.cur.1.round());
            win.request_redraw();
        }
    }

    fn draw(&mut self) {
        let (Some(win), Some(surface)) = (&self.window, &mut self.surface) else { return };
        let phys = win.inner_size();
        let (Some(w), Some(h)) = (NonZeroU32::new(phys.width), NonZeroU32::new(phys.height)) else { return };
        if surface.resize(w, h).is_err() {
            return;
        }
        let Ok(mut buf) = surface.buffer_mut() else { return };
        let scale = win.scale_factor() as f32;
        self.renderer.render(&self.sampler, phys.width, phys.height, scale, self.compact, self.expanded, self.icon, self.ram_open, self.animating, &mut buf);
        let _ = buf.present();
    }
}

/// The running binary, when it belongs to an installed app that may open at login.
fn installed_exe() -> Option<std::path::PathBuf> {
    std::env::current_exe().ok().filter(|p| login::installed(p))
}

fn plist_path() -> Option<std::path::PathBuf> {
    std::env::var_os("HOME").map(|h| login::plist_path(std::path::Path::new(&h)))
}

fn login_state() -> Option<bool> {
    Some(login::enabled(&plist_path()?, &installed_exe()?))
}

fn on_login_box(x: f64, y: f64) -> bool {
    (gfx::LOGIN_X.0..gfx::LOGIN_X.1).contains(&x) && (RAM_Y.0..RAM_Y.1).contains(&y)
}

fn screens(monitors: impl Iterator<Item = MonitorHandle>) -> Vec<Rect> {
    monitors
        .map(|m| {
            let sf = m.scale_factor();
            let (p, s) = (m.position().to_logical::<f64>(sf), m.size().to_logical::<f64>(sf));
            Rect { x: p.x, y: p.y, w: s.width, h: s.height }
        })
        .collect()
}

/// Make the panel float above full-screen apps and follow the user across Spaces.
fn pin_everywhere(win: &Window) {
    use objc2::runtime::AnyObject;
    use objc2::msg_send;
    let Ok(handle) = win.window_handle() else { return };
    let RawWindowHandle::AppKit(h) = handle.as_raw() else { return };
    unsafe {
        let view = h.ns_view.as_ptr() as *mut AnyObject;
        let nswin: *mut AnyObject = msg_send![view, window];
        if nswin.is_null() {
            return;
        }
        // CanJoinAllSpaces | Stationary | IgnoresCycle | FullScreenAuxiliary
        let behavior: usize = (1 << 0) | (1 << 4) | (1 << 6) | (1 << 8);
        let _: () = msg_send![nswin, setCollectionBehavior: behavior];
        let level: isize = 25; // NSStatusWindowLevel
        let _: () = msg_send![nswin, setLevel: level];
        let _: () = msg_send![nswin, setMovableByWindowBackground: true];
        // Fully clear window so only the rounded card is visible (no rectangular frame/shadow).
        let _: () = msg_send![nswin, setOpaque: false];
        let _: () = msg_send![nswin, setHasShadow: false];
        let clear: *mut AnyObject = msg_send![objc2::class!(NSColor), clearColor];
        let _: () = msg_send![nswin, setBackgroundColor: clear];
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let (w, h) = self.size();
        let attrs = Window::default_attributes()
            .with_title("hbeat")
            .with_inner_size(LogicalSize::new(w, h))
            .with_decorations(false)
            .with_transparent(true)
            .with_resizable(false)
            .with_has_shadow(false)
            .with_window_level(WindowLevel::AlwaysOnTop);
        let Ok(win) = el.create_window(attrs) else { return el.exit() };
        let win = Rc::new(win);

        // Last position if that screen is still there; otherwise the top-right corner of the
        // primary monitor, below the menu bar.
        let screens = screens(el.available_monitors());
        // A tall view is placed as if it were the card, then raised below, so the saved spot is kept.
        if let Some((x, y)) = self.saved.pos.and_then(|p| settings::restore_position(p, (w, h.min(FULL.1)), &screens)) {
            win.set_outer_position(LogicalPosition::new(x, y));
        } else if let Some(m) = el.primary_monitor() {
            let sf = m.scale_factor();
            let ms = m.size().to_logical::<f64>(sf);
            let mp = m.position().to_logical::<f64>(sf);
            win.set_outer_position(LogicalPosition::new(mp.x + ms.width - w - 20.0, mp.y + 44.0));
        }
        pin_everywhere(&win);

        let ctx = softbuffer::Context::new(win.clone()).expect("softbuffer context");
        let surface = softbuffer::Surface::new(&ctx, win.clone()).expect("softbuffer surface");
        self.ctx = Some(ctx);
        self.surface = Some(surface);
        self.window = Some(win);
        self.keep_on_screen(h);
        self.sampler.sample();
        self.draw();
        el.set_control_flow(ControlFlow::WaitUntil(self.next_tick));
    }

    fn new_events(&mut self, _el: &ActiveEventLoop, _cause: StartCause) {
        let now = Instant::now();
        if self.animating && now >= self.next_anim {
            self.step_anim();
            self.next_anim = now + Duration::from_millis(16);
        }
        if now >= self.next_tick {
            // At most one write per second, even while the window is being dragged.
            if std::mem::take(&mut self.moved) {
                self.save_settings();
            }
            self.sampler.sample();
            self.alerter.check(self.sampler.cpu, self.sampler.mem_pct);
            self.sampler.muted = self.alerter.muted;
            if let Some(w) = &self.window {
                w.request_redraw();
            }
            self.next_tick = now + TICK;
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        let wake = if self.animating { self.next_anim.min(self.next_tick) } else { self.next_tick };
        el.set_control_flow(ControlFlow::WaitUntil(wake));
    }

    fn exiting(&mut self, _el: &ActiveEventLoop) {
        self.save_settings();
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, ev: WindowEvent) {
        match ev {
            WindowEvent::CloseRequested => el.exit(),
            WindowEvent::Moved(_) => self.moved = true,
            WindowEvent::RedrawRequested => self.draw(),
            WindowEvent::ModifiersChanged(m) => self.command = m.state().super_key() || m.state().control_key(),
            WindowEvent::KeyboardInput { event, .. } => match key_action(event.state, &event.logical_key, self.command) {
                Some(KeyAction::Mute) => {
                    self.alerter.muted = !self.alerter.muted;
                    self.sampler.muted = self.alerter.muted;
                    if let Some(w) = &self.window { w.request_redraw(); }
                    self.save_settings();
                }
                Some(KeyAction::TestAlert) => self.alerter.test(),
                Some(KeyAction::Quit) => el.exit(),
                None => {}
            },
            WindowEvent::MouseInput { state: ElementState::Pressed, button, .. } => match button {
                MouseButton::Right => el.exit(),
                MouseButton::Left if self.icon => {
                    self.press = Some((self.cursor_p, false));
                }
                MouseButton::Left
                    if !self.compact && self.cursor_y < 44.0 && self.cursor_y > 10.0 && self.cursor_x > 234.0 =>
                {
                    self.icon = true;
                    self.apply_size();
                }
                MouseButton::Left if !self.compact && (TOGGLE_Y.0..TOGGLE_Y.1).contains(&self.cursor_y) => {
                    self.expanded = !self.expanded;
                    self.apply_size();
                }
                MouseButton::Left if !self.compact && self.expanded && self.renderer.login.is_some() && on_login_box(self.cursor_x, self.cursor_y) => {
                    self.toggle_login();
                }
                MouseButton::Left if !self.compact && self.expanded && (RAM_Y.0..RAM_Y.1).contains(&self.cursor_y) => {
                    self.ram_open = !self.ram_open;
                    self.apply_size();
                }
                MouseButton::Left => {
                    let now = Instant::now();
                    let dbl = self.last_click.is_some_and(|t| now.duration_since(t) < Duration::from_millis(350));
                    self.last_click = Some(now);
                    if let Some(win) = self.window.clone() {
                        if dbl {
                            self.compact = !self.compact;
                            self.apply_size();
                            let _ = &win;
                        } else {
                            let _ = win.drag_window();
                        }
                    }
                }
                _ => {}
            },
            WindowEvent::CursorMoved { position, .. } => {
                let sf = self.window.as_ref().map_or(1.0, |w| w.scale_factor());
                self.cursor_x = position.x / sf;
                self.cursor_y = position.y / sf;
                // Manual drag in icon mode so a tap can be told apart from a drag.
                if let (true, Some((start, moved)), Some(win)) = (self.icon, self.press.as_mut(), self.window.clone()) {
                    let (dx, dy) = (position.x - start.x, position.y - start.y);
                    if dx.abs() + dy.abs() > 4.0 {
                        *moved = true;
                    }
                    if *moved {
                        if let Ok(o) = win.outer_position() {
                            win.set_outer_position(PhysicalPosition::new(o.x as f64 + dx, o.y as f64 + dy));
                        }
                    }
                } else {
                    self.cursor_p = position;
                }
            }
            WindowEvent::MouseInput { state: ElementState::Released, button: MouseButton::Left, .. } => {
                if let Some((_, moved)) = self.press.take() {
                    if self.icon && !moved {
                        self.icon = false;
                        self.apply_size();
                    }
                }
            }
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => self.draw(),
            _ => {}
        }
    }
}

#[derive(Debug, PartialEq)]
enum KeyAction { Mute, TestAlert, Quit }

/// What a key does. Only presses count (not releases), and letters work with Caps Lock or Shift too.
fn key_action(state: ElementState, key: &Key, command: bool) -> Option<KeyAction> {
    if state != ElementState::Pressed {
        return None;
    }
    // Cmd+M is minimise, not mute. Only Cmd/Ctrl+Q keeps its usual meaning.
    if command && !matches!(key, Key::Character(c) if c.eq_ignore_ascii_case("q")) {
        return None;
    }
    match key {
        Key::Named(NamedKey::Escape) => Some(KeyAction::Quit),
        Key::Character(c) => match c.to_lowercase().as_str() {
            "m" => Some(KeyAction::Mute),
            "t" => Some(KeyAction::TestAlert),
            "q" => Some(KeyAction::Quit),
            _ => None,
        },
        _ => None,
    }
}

/// Append panics to panic.log beside the settings (local only): the release binary is stripped
/// and aborts, so a macOS crash report alone does not say what went wrong.
fn log_panics() {
    let Some(path) = settings::default_path().map(|p| p.with_file_name("panic.log")) else { return };
    std::panic::set_hook(Box::new(move |info| append_panic(&path, &info.to_string())));
}

fn append_panic(path: &std::path::Path, what: &str) {
    use std::io::Write;
    let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // A crash loop must not fill the disk: past 64 KB, start the log again.
    if std::fs::metadata(path).is_ok_and(|m| m.len() > 64 * 1024) {
        let _ = std::fs::remove_file(path);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{at} v{} {what}", env!("CARGO_PKG_VERSION"));
    }
}

fn main() {
    log_panics();
    let mut b = EventLoop::builder();
    // Menu-bar-less agent app: no Dock icon, no app switcher entry.
    b.with_activation_policy(ActivationPolicy::Accessory);
    let el = b.build().expect("event loop");
    el.set_control_flow(ControlFlow::Wait);
    let mut app = App::new();
    el.run_app(&mut app).expect("run");
}

#[cfg(test)]
mod key_tests {
    use super::*;

    fn ch(s: &str) -> Key { Key::Character(s.into()) }

    #[test]
    fn login_box_leaves_the_rest_of_the_ram_row() {
        assert!(on_login_box(140.0, 515.0));
        for (x, y) in [(40.0, 515.0), (240.0, 515.0), (140.0, 490.0), (140.0, 535.0)] {
            assert!(!on_login_box(x, y), "{x},{y}");
        }
    }

    #[test]
    fn crashes_are_appended_to_the_log() {
        let dir = std::env::temp_dir().join(format!("hbeat-panic-{}", std::process::id()));
        let path = dir.join("panic.log");
        append_panic(&path, "first");
        append_panic(&path, "second");
        let log = std::fs::read_to_string(&path).unwrap();
        assert_eq!(log.lines().count(), 2);
        assert!(log.contains("first") && log.ends_with("second\n"));
        append_panic(&path, &"x".repeat(70_000));
        append_panic(&path, "after");
        let log = std::fs::read_to_string(&path).unwrap();
        assert_eq!(log.lines().count(), 1, "an oversized log starts again");
        assert!(log.ends_with("after\n"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn keys_fire_on_press_only() {
        assert_eq!(key_action(ElementState::Pressed, &ch("q"), false), Some(KeyAction::Quit));
        assert_eq!(key_action(ElementState::Released, &ch("q"), false), None);
        assert_eq!(key_action(ElementState::Released, &Key::Named(NamedKey::Escape), false), None);
        assert_eq!(key_action(ElementState::Released, &ch("m"), false), None);
    }

    #[test]
    fn system_shortcuts_are_not_ours() {
        for k in ["m", "t", "M"] {
            assert_eq!(key_action(ElementState::Pressed, &ch(k), true), None, "Cmd/Ctrl+{k}");
        }
        assert_eq!(key_action(ElementState::Pressed, &ch("q"), true), Some(KeyAction::Quit));
    }

    #[test]
    fn keys_ignore_caps_lock_and_shift() {
        for (k, want) in [("m", KeyAction::Mute), ("M", KeyAction::Mute), ("t", KeyAction::TestAlert), ("T", KeyAction::TestAlert), ("q", KeyAction::Quit), ("Q", KeyAction::Quit)] {
            assert_eq!(key_action(ElementState::Pressed, &ch(k), false), Some(want), "{k}");
        }
        assert_eq!(key_action(ElementState::Pressed, &Key::Named(NamedKey::Escape), false), Some(KeyAction::Quit));
        assert_eq!(key_action(ElementState::Pressed, &ch("x"), false), None);
        assert_eq!(key_action(ElementState::Pressed, &Key::Named(NamedKey::Enter), false), None);
    }
}
