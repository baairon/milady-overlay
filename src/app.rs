//! The running app: settings, the overlay, the panel, and the tray with its
//! menu, on winit's event loop. A loader thread fetches models, a tracking
//! thread reads the camera, and a frame clock asks for one frame per display
//! refresh while the overlay shows.

use crate::{
    assets, cubism, deps,
    overlay::{Anchor, Overlay},
    panel::{Action, Panel, Specs, Toggle, View},
    platform::{self, Remote, Surface},
    render, track,
};
use std::{
    cell::RefCell,
    fs,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering::Relaxed},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use tray_icon::{
    MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
    menu::{CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem},
};
use winit::{
    application::ApplicationHandler,
    event::{ElementState, MouseButton as Button, MouseScrollDelta, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy},
    window::{Icon, WindowId},
};

pub enum UserEvent {
    Frame,
    Loaded,
    Menu(MenuId),
    Tray(TrayIconEvent),
    Remote(Remote),
}

static STATUS: Mutex<String> = Mutex::new(String::new());
static CORE: Mutex<String> = Mutex::new(String::new());
static LOADED: Mutex<Option<(u32, Result<assets::Files, String>)>> = Mutex::new(None);
pub static ARCHIVE: assets::Archive = assets::Archive::new();
static SHOWN: AtomicBool = AtomicBool::new(false);
static FRAME_PENDING: AtomicBool = AtomicBool::new(false);
static PROXY: OnceLock<EventLoopProxy<UserEvent>> = OnceLock::new();

fn send(e: UserEvent) {
    if let Some(p) = PROXY.get() {
        let _ = p.send_event(e);
    }
}

fn say(s: impl Into<String>) {
    *STATUS.lock().unwrap() = s.into();
}

pub struct Settings {
    pub token: u32,
    pub camera: String,
    pub scale: f32,
    pub mirror: bool,
    pub click_through: bool,
    pub tracking: bool,
    pub show: bool,
}

impl Settings {
    fn path() -> std::path::PathBuf {
        deps::home().join("settings.txt")
    }

    pub fn load() -> Self {
        Self::parse(&fs::read_to_string(Self::path()).unwrap_or_default())
    }

    fn parse(text: &str) -> Self {
        let mut s = Settings {
            token: assets::DEFAULT,
            camera: String::new(),
            scale: 1.0,
            mirror: true,
            click_through: false,
            tracking: true,
            show: true,
        };
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            let (v, on) = (v.trim(), v.trim() == "true");
            match k.trim() {
                "token" => s.token = v.parse().unwrap_or(s.token),
                "camera" => s.camera = v.into(),
                "scale" => s.scale = v.parse().unwrap_or(s.scale),
                "mirror" => s.mirror = on,
                "click_through" => s.click_through = on,
                "tracking" => s.tracking = on,
                "show" => s.show = on,
                _ => {}
            }
        }
        s
    }

    fn text(&self) -> String {
        format!(
            "token={}\ncamera={}\nscale={:.3}\nmirror={}\nclick_through={}\ntracking={}\nshow={}\n",
            self.token, self.camera, self.scale, self.mirror, self.click_through, self.tracking, self.show
        )
    }

    fn save(&self) {
        let _ = deps::write(&Self::path(), self.text().as_bytes());
    }
}

/// The saved camera, else the first one that is not an infrared sensor.
pub fn pick_camera(cameras: &[String], saved: &str) -> usize {
    let not_ir = || cameras.iter().position(|c| !c.contains(" IR "));
    cameras.iter().position(|c| c == saved).or_else(not_ir).unwrap_or(0)
}

/// Sets up the Live2D core once, then loads whichever token was asked for
/// last.
fn loader(jobs: mpsc::Receiver<u32>) {
    while let Ok(mut id) = jobs.recv() {
        while let Ok(next) = jobs.try_recv() {
            id = next;
        }
        if CORE.lock().unwrap().is_empty() {
            say("Setting up the Live2D core...");
            match deps::core().and_then(|lib| cubism::load(&lib)) {
                Ok(v) => *CORE.lock().unwrap() = v.to_string(),
                Err(e) => {
                    say(format!("Live2D core unavailable: {e}"));
                    continue;
                }
            }
        }
        say(format!("Loading #{id}..."));
        *LOADED.lock().unwrap() = Some((id, assets::load(id)));
        send(UserEvent::Loaded);
    }
}

/// Remilia's star mark, from RemiliaNET's favicon.
const LOGO: &[u8] = include_bytes!("../assets/remilia/logo.png");

/// The tray and window icon: Remilia's star mark, 32 px square, straight RGBA.
fn logo() -> Vec<u8> {
    let (_, _, mut px) = assets::png(LOGO).unwrap_or((32, 32, vec![0; 32 * 32 * 4]));
    for p in px.chunks_mut(4).filter(|p| p[3] > 0) {
        let a = p[3] as u32;
        for c in &mut p[..3] {
            *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
        }
    }
    px
}

struct Items {
    show: CheckMenuItem,
    tracking: CheckMenuItem,
    click: CheckMenuItem,
    reset: MenuItem,
    panel: MenuItem,
    quit: MenuItem,
}

pub struct App {
    s: Settings,
    pub overlay: Overlay,
    panel: Option<Panel>,
    menu: Menu,
    items: Items,
    tray: Option<TrayIcon>,
    tracker: Arc<track::Tracker>,
    loader: mpsc::Sender<u32>,
    cameras: Vec<String>,
    saved: Option<u32>,
    quit: bool,
    pressed_at: Option<Instant>,
    refreshed: Instant,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

/// Runs `f` on the app unless it is already busy, as when a message arrives
/// from inside a menu it opened.
pub fn with<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|a| a.try_borrow_mut().ok().and_then(|mut a| a.as_mut().map(f)))
}

/// One frame of the avatar, asked for by the frame clock.
pub fn frame() -> Option<()> {
    FRAME_PENDING.store(false, Relaxed);
    with(|a| a.tick())
}

/// A request from a later launch.
pub fn remote(r: Remote) {
    send(UserEvent::Remote(r));
}

/// The menu at the pointer over the overlay. It runs outside the app borrow, so
/// the avatar keeps moving while it is open; Linux has no menu to attach to an X11
/// window here and opens the panel instead.
pub fn context_menu() {
    let Some((menu, _handle)) = with(|a| {
        a.sync();
        (a.menu.clone(), a.overlay.surface().handle())
    }) else {
        return;
    };
    #[cfg(windows)]
    unsafe {
        use tray_icon::menu::ContextMenu;
        menu.show_context_menu_for_hwnd(_handle, None);
    }
    #[cfg(target_os = "macos")]
    unsafe {
        use tray_icon::menu::ContextMenu;
        menu.show_context_menu_for_nsview(_handle as *const std::ffi::c_void, None);
    }
    #[cfg(target_os = "linux")]
    {
        drop(menu);
        with(|a| a.show_panel());
    }
}

impl App {
    fn start(el: &ActiveEventLoop) -> Result<App, String> {
        let mut s = Settings::load();
        let cameras = track::cameras();
        let camera = pick_camera(&cameras, &s.camera);
        if let Some(name) = cameras.get(camera) {
            s.camera = name.clone();
        }
        let surface = Surface::new(el)?;
        let wake = surface.waker(|| send(UserEvent::Frame));
        thread::spawn(move || {
            loop {
                if !SHOWN.load(Relaxed) {
                    thread::sleep(Duration::from_millis(100));
                    continue;
                }
                platform::wait_frame();
                if !FRAME_PENDING.swap(true, Relaxed) {
                    wake();
                }
            }
        });
        let panel = match Panel::new(el, Icon::from_rgba(logo(), 32, 32).ok()) {
            Ok(p) => Some(p),
            Err(e) => {
                say(format!("panel unavailable: {e}"));
                None
            }
        };

        let items = Items {
            show: CheckMenuItem::new("Show", true, s.show, None),
            tracking: CheckMenuItem::new("Camera tracking", true, s.tracking, None),
            click: CheckMenuItem::new("Click-through", true, s.click_through, None),
            reset: MenuItem::new("Reset position", true, None),
            panel: MenuItem::new("Open panel", true, None),
            quit: MenuItem::new("Quit", true, None),
        };
        let menu = Menu::new();
        let separator = PredefinedMenuItem::separator();
        let all: [&dyn tray_icon::menu::IsMenuItem; 7] =
            [&items.show, &items.tracking, &items.click, &items.reset, &separator, &items.panel, &items.quit];
        menu.append_items(&all).map_err(|e| e.to_string())?;
        let tray = tray_icon::Icon::from_rgba(logo(), 32, 32).ok().and_then(|icon| {
            TrayIconBuilder::new()
                .with_menu(Box::new(menu.clone()))
                .with_menu_on_left_click(false)
                .with_tooltip("Milady Overlay")
                .with_icon(icon)
                .build()
                .map_err(|e| say(format!("no tray icon: {e}")))
                .ok()
        });

        let tracker = Arc::new(track::Tracker::default());
        tracker.camera.store(camera, Relaxed);
        let t = tracker.clone();
        thread::spawn(move || track::run(t));
        let (jobs, rx) = mpsc::channel();
        thread::spawn(move || loader(rx));
        let _ = jobs.send(s.token);

        let overlay = Overlay::new(surface, s.scale, s.mirror);
        Ok(App {
            s,
            overlay,
            panel,
            menu,
            items,
            tray,
            tracker,
            loader: jobs,
            cameras,
            saved: None,
            quit: false,
            pressed_at: None,
            refreshed: Instant::now(),
        })
    }

    /// Pushes the settings to the overlay, the tracker, the file, the menu
    /// and the panel.
    fn apply(&mut self) {
        let s = &self.s;
        self.overlay.mirror = s.mirror;
        self.overlay.set_click_through(s.click_through);
        let shown = s.show && self.overlay.loaded();
        self.overlay.set_visible(shown);
        SHOWN.store(shown, Relaxed);
        self.tracker.on.store(s.tracking && s.show, Relaxed);
        s.save();
        self.sync();
    }

    /// Matches the menu's checks to the settings.
    fn sync(&mut self) {
        self.items.show.set_checked(self.s.show);
        self.items.tracking.set_checked(self.s.tracking);
        self.items.click.set_checked(self.s.click_through);
        if cfg!(target_os = "linux")
            && let Some(tray) = &self.tray
        {
            tray.set_menu(Some(Box::new(self.menu.clone())));
        }
        if let Some(p) = &self.panel {
            p.refresh();
        }
    }

    pub fn show_panel(&mut self) {
        self.saved = None;
        self.cameras = track::cameras();
        let area = self.overlay.surface().home_area();
        if let Some(p) = &mut self.panel {
            p.show(area, self.s.token);
        }
    }

    fn quit(&mut self) {
        self.quit = true;
        self.tray = None;
    }

    fn act(&mut self, a: Action) {
        match a {
            Action::Load(id) => {
                self.s.token = id;
                let _ = self.loader.send(id);
            }
            Action::BadToken => return say(format!("Type a token from 0 to {}", assets::LAST)),
            Action::Toggle(t) => match t {
                Toggle::Show => self.s.show ^= true,
                Toggle::ClickThrough => self.s.click_through ^= true,
                Toggle::Tracking => self.s.tracking ^= true,
                Toggle::Mirror => self.s.mirror ^= true,
            },
            Action::Camera(i) => {
                if let Some(name) = self.cameras.get(i) {
                    self.tracker.camera.store(i, Relaxed);
                    self.s.camera = name.clone();
                }
            }
            Action::Scale(scale) => {
                self.s.scale = scale;
                self.overlay.scale = scale;
                self.overlay.request(Anchor::Keep(0.5, 1.0));
            }
            Action::Reset => {
                self.s.show = true;
                self.overlay.request(Anchor::Home);
            }
            Action::Recenter => return self.tracker.recenter.store(true, Relaxed),
            Action::Archive => {
                thread::spawn(|| assets::archive_all(&ARCHIVE));
                return;
            }
            Action::Hide => {
                if let Some(p) = &mut self.panel {
                    p.hide();
                }
                return;
            }
        }
        self.apply();
    }

    fn menu_command(&mut self, id: MenuId) {
        let i = &self.items;
        let action = if id == *i.show.id() {
            Action::Toggle(Toggle::Show)
        } else if id == *i.tracking.id() {
            Action::Toggle(Toggle::Tracking)
        } else if id == *i.click.id() {
            Action::Toggle(Toggle::ClickThrough)
        } else if id == *i.reset.id() {
            Action::Reset
        } else if id == *i.panel.id() {
            return self.show_panel();
        } else if id == *i.quit.id() {
            return self.quit();
        } else {
            return;
        };
        self.act(action);
    }

    fn tick(&mut self) {
        let face = *self.tracker.face.lock().unwrap();
        self.overlay.tick(face);
        if !self.overlay.resizing() && (self.overlay.scale - self.s.scale).abs() > 1e-3 {
            self.s.scale = self.overlay.scale;
            self.s.save();
            self.sync();
        }
    }

    fn loaded(&mut self) {
        let Some((id, files)) = LOADED.lock().unwrap().take() else { return };
        match files.and_then(|f| self.overlay.load(&f)) {
            Ok(()) => {
                say(format!("#{id} loaded"));
                self.apply();
            }
            // With nothing on screen yet, the built-in model stands in, for
            // this run only.
            Err(e) if !self.overlay.loaded() && id != assets::DEFAULT => {
                say(format!("#{id}: {e}. Showing #{} instead", assets::DEFAULT));
                let _ = self.loader.send(assets::DEFAULT);
            }
            Err(e) => say(format!("#{id}: {e}")),
        }
        self.sync();
    }

    fn specs(&self) -> Specs {
        let t = &self.tracker;
        let on = t.on.load(Relaxed);
        let camera = t.status.lock().unwrap().clone();
        let live = camera.strip_prefix("camera ").filter(|c| c.starts_with(|c: char| c.is_ascii_digit()));
        let (camera, face) = match live {
            Some(size) if on => {
                let (fps, ms) = (t.fps.load(Relaxed), t.ms.load(Relaxed));
                let face = if t.face.lock().unwrap().found { "found" } else { "searching" };
                (format!("{size} · {fps} fps · {ms} ms"), face)
            }
            _ if on => (camera, "idle"),
            _ => ("off".into(), "idle"),
        };
        Specs {
            headline: STATUS.lock().unwrap().clone(),
            render: if SHOWN.load(Relaxed) { format!("{} fps", self.overlay.fps) } else { "hidden".into() },
            camera,
            face: face.into(),
        }
    }

    fn redraw_panel(&mut self) {
        let total = assets::LAST + 1;
        let archiving = ARCHIVE.running.load(Relaxed);
        let saved = if archiving {
            self.saved = None;
            let failed = ARCHIVE.failed.load(Relaxed);
            let failed = if failed > 0 { format!(", {failed} failed") } else { String::new() };
            format!("{} of {total} saved{failed}", ARCHIVE.saved.load(Relaxed))
        } else {
            format!("{} of {total} saved", *self.saved.get_or_insert_with(assets::archived))
        };
        let specs = self.specs();
        let s = &self.s;
        let view = View {
            show: s.show,
            click_through: s.click_through,
            tracking: s.tracking,
            mirror: s.mirror,
            scale: s.scale,
            cameras: &self.cameras,
            camera: self.tracker.camera.load(Relaxed),
            specs: &specs,
            saved: &saved,
            archiving,
        };
        let actions = self.panel.as_mut().map(|p| p.redraw(&view)).unwrap_or_default();
        for a in actions {
            self.act(a);
        }
    }

    /// Mouse input on the overlay where the app, not the system, drags it.
    /// Returns whether it asked for the menu.
    fn overlay_event(&mut self, ev: &WindowEvent) -> bool {
        match ev {
            WindowEvent::MouseInput { state: ElementState::Pressed, button: Button::Left, .. } => {
                let at = self.overlay.cursor();
                let double = self.pressed_at.is_some_and(|t| t.elapsed() < Duration::from_millis(400));
                self.pressed_at = Some(Instant::now());
                if double {
                    self.pressed_at = None;
                    self.show_panel();
                } else {
                    self.overlay.press(at);
                }
            }
            WindowEvent::MouseInput { state: ElementState::Released, button: Button::Left, .. } => {
                self.overlay.release()
            }
            WindowEvent::MouseInput { state: ElementState::Released, button: Button::Right, .. } => return true,
            WindowEvent::MouseWheel { delta, .. } => {
                let notches = match delta {
                    MouseScrollDelta::LineDelta(_, y) => *y,
                    MouseScrollDelta::PixelDelta(p) => p.y as f32 / 40.0,
                };
                let at = self.overlay.cursor();
                self.overlay.wheel(notches, at);
            }
            WindowEvent::ScaleFactorChanged { .. } => self.overlay.request(Anchor::Keep(0.0, 1.0)),
            _ => {}
        }
        false
    }

    /// Returns whether the overlay asked for the menu.
    fn window_event(&mut self, id: WindowId, ev: WindowEvent) -> bool {
        if self.panel.as_ref().is_some_and(|p| p.id() == id) {
            if matches!(ev, WindowEvent::RedrawRequested) {
                self.redraw_panel();
            } else if let Some(p) = &mut self.panel {
                p.event(&ev);
            }
            return false;
        }
        self.overlay.surface().owns(id) && self.overlay_event(&ev)
    }
}

#[derive(Default)]
struct Handler {
    started: bool,
}

impl Handler {
    fn after(&self, el: &ActiveEventLoop) {
        if with(|a| a.quit).unwrap_or(false) {
            el.exit();
        }
    }
}

impl ApplicationHandler<UserEvent> for Handler {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if std::mem::replace(&mut self.started, true) {
            return;
        }
        match App::start(el) {
            Ok(app) => {
                APP.with(|a| *a.borrow_mut() = Some(app));
                with(|a| a.apply());
            }
            Err(e) => {
                platform::alert(&e);
                el.exit();
            }
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, id: WindowId, ev: WindowEvent) {
        if with(|a| a.window_event(id, ev)).unwrap_or(false) {
            context_menu();
        }
        self.after(el);
    }

    fn user_event(&mut self, el: &ActiveEventLoop, ev: UserEvent) {
        match ev {
            UserEvent::Frame => {
                frame();
            }
            UserEvent::Loaded => {
                with(|a| a.loaded());
            }
            UserEvent::Menu(id) => {
                with(|a| a.menu_command(id));
            }
            UserEvent::Tray(TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            }) => {
                with(|a| a.show_panel());
            }
            UserEvent::Tray(_) => {}
            UserEvent::Remote(Remote::Panel) => {
                with(|a| a.show_panel());
            }
            UserEvent::Remote(Remote::Quit) => {
                with(|a| a.quit());
            }
        }
        self.after(el);
    }

    /// Twice a second, refreshes the panel's status and follows the refresh
    /// rate of the overlay's screen.
    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        let next = with(|a| {
            if a.refreshed.elapsed() >= Duration::from_millis(500) {
                a.refreshed = Instant::now();
                platform::follow_refresh(a.overlay.surface().refresh_millihertz());
                if let Some(p) = &a.panel {
                    p.refresh();
                }
            }
            a.refreshed + Duration::from_millis(500)
        });
        el.set_control_flow(next.map_or(ControlFlow::Wait, ControlFlow::WaitUntil));
        self.after(el);
    }
}

/// Runs the app until Quit, or hands the request to the copy that runs.
pub fn run() -> Result<(), String> {
    if !platform::claim() {
        platform::signal(Remote::Panel);
        return Ok(());
    }
    let mut builder = EventLoop::<UserEvent>::with_user_event();
    #[cfg(target_os = "linux")]
    {
        use winit::platform::x11::EventLoopBuilderExtX11;
        builder.with_x11();
    }
    #[cfg(target_os = "macos")]
    {
        use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
        builder.with_activation_policy(ActivationPolicy::Accessory).with_default_menu(false);
    }
    let el = builder.build().map_err(|e| e.to_string())?;
    render::init(Some(Box::new(el.owned_display_handle())))?;
    let _ = PROXY.set(el.create_proxy());
    MenuEvent::set_event_handler(Some(Arc::new(|e: MenuEvent| send(UserEvent::Menu(e.id)))));
    TrayIconEvent::set_event_handler(Some(|e| send(UserEvent::Tray(e))));
    platform::listen(remote);
    el.run_app(&mut Handler::default()).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip_and_ignore_junk() {
        let s = Settings::parse("token=42\nscale=1.5\nmirror=false\nnonsense\nshow=true\ncamera=Cam A\n");
        assert_eq!((s.token, s.scale, s.mirror, s.show, s.camera.as_str()), (42, 1.5, false, true, "Cam A"));
        let again = Settings::parse(&s.text());
        assert_eq!((again.token, again.scale, again.mirror), (42, 1.5, false));
        let fresh = Settings::parse("");
        assert_eq!(fresh.token, assets::DEFAULT);
    }

    #[test]
    fn camera_choice_prefers_saved_then_not_infrared() {
        let cams = ["Front IR Camera".to_string(), "USB Cam".to_string()];
        assert_eq!(pick_camera(&cams, "USB Cam"), 1);
        assert_eq!(pick_camera(&cams, "gone"), 1);
        assert_eq!(pick_camera(&[], ""), 0);
    }

    #[test]
    fn the_logo_is_a_whole_32_px_icon() {
        let px = logo();
        assert_eq!(px.len(), 32 * 32 * 4);
        assert_eq!(px[(16 * 32 + 16) * 4 + 3], 255, "the star's center is opaque");
        assert_eq!(px[3], 0, "the corners are clear");
    }
}
