//! Linux on X11 (Wayland sessions run it through XWayland, since Wayland lets
//! no window place itself or stay on top). An override-redirect window with
//! an ARGB visual, which no window manager moves, decorates or stacks: it
//! raises itself above everything, and takes the mouse only while the
//! pointer is on painted pixels, so clicks on transparent ones fall through.
//! Transparency needs a compositor, which every current desktop runs.

use super::{Point, Rect};
use std::sync::OnceLock;
use winit::{
    dpi::{PhysicalPosition, PhysicalSize},
    event_loop::ActiveEventLoop,
    platform::x11::WindowAttributesExtX11,
    raw_window_handle::{HasWindowHandle, RawWindowHandle},
    window::{CursorIcon, Window, WindowId, WindowLevel},
};
use x11rb::{
    connection::Connection,
    image::{BitsPerPixel, Image, ImageOrder, ScanlinePad},
    protocol::xproto::{AtomEnum, ConfigureWindowAux, ConnectionExt as _, CreateGCAux, StackMode},
    rust_connection::RustConnection,
};

pub struct Surface {
    window: Window,
    id: u32,
    gc: u32,
    depth: u8,
    size: (i32, i32),
    hittest: bool,
    click_through: bool,
}

fn x() -> Option<&'static (RustConnection, usize)> {
    static X: OnceLock<Option<(RustConnection, usize)>> = OnceLock::new();
    X.get_or_init(|| x11rb::connect(None).ok()).as_ref()
}

fn root() -> u32 {
    x().map_or(0, |(c, s)| c.setup().roots[*s].root)
}

impl Surface {
    pub fn new(el: &ActiveEventLoop) -> Result<Self, String> {
        let attrs = Window::default_attributes()
            .with_title("Milady Overlay")
            .with_decorations(false)
            .with_transparent(true)
            .with_resizable(false)
            .with_visible(false)
            .with_active(false)
            .with_window_level(WindowLevel::AlwaysOnTop)
            .with_inner_size(PhysicalSize::new(1, 1))
            .with_override_redirect(true);
        let window = el.create_window(attrs).map_err(|e| e.to_string())?;
        let id = match window.window_handle().map_err(|e| e.to_string())?.as_raw() {
            RawWindowHandle::Xlib(h) => h.window as u32,
            RawWindowHandle::Xcb(h) => h.window.get(),
            _ => return Err("the overlay needs X11 (XWayland on Wayland)".into()),
        };
        let (conn, _) = x().ok_or("cannot reach the X server")?;
        let depth = conn.get_geometry(id).map_err(|e| e.to_string())?.reply().map_err(|e| e.to_string())?.depth;
        let gc = conn.generate_id().map_err(|e| e.to_string())?;
        conn.create_gc(gc, id, &CreateGCAux::new()).map_err(|e| e.to_string())?;
        Ok(Surface { window, id, gc, depth, size: (0, 0), hittest: true, click_through: false })
    }

    /// No native menu attaches to an X11 window here; right-click opens the
    /// panel instead.
    pub fn handle(&self) -> isize {
        0
    }

    pub fn owns(&self, id: WindowId) -> bool {
        self.window.id() == id
    }

    pub fn scale(&self) -> f32 {
        self.window.scale_factor() as f32
    }

    pub fn rect(&self) -> Rect {
        let p = self.window.outer_position().unwrap_or_default();
        let s = self.window.outer_size();
        Rect::at(Point { x: p.x, y: p.y }, s.width as i32, s.height as i32)
    }

    pub fn visible(&self) -> bool {
        self.window.is_visible().unwrap_or(true)
    }

    pub fn set_visible(&mut self, on: bool) {
        self.window.set_visible(on);
    }

    pub fn set_click_through(&mut self, on: bool) {
        self.click_through = on;
        self.hittest = !on;
        let _ = self.window.set_cursor_hittest(!on);
    }

    pub fn set_hittest(&mut self, on: bool) {
        let on = on && !self.click_through;
        if on != self.hittest {
            self.hittest = on;
            let _ = self.window.set_cursor_hittest(on);
        }
    }

    pub fn set_resize_cursor(&mut self, on: bool) {
        self.window.set_cursor(if on { CursorIcon::NeswResize } else { CursorIcon::Default });
    }

    /// X keeps the pointer on the window it was pressed on until release.
    pub fn capture(&self, _: bool) {}

    pub fn cursor(&self) -> Point {
        let reply = x().and_then(|(c, _)| c.query_pointer(root()).ok()?.reply().ok());
        reply.map_or_else(Point::default, |r| Point { x: r.root_x as i32, y: r.root_y as i32 })
    }

    /// The desktop's work area (without panels and docks) on the screen
    /// nearest `at`.
    pub fn work_area(&self, at: Point) -> Rect {
        let screens: Vec<Rect> = self
            .window
            .available_monitors()
            .map(|m| {
                let (p, s) = (m.position(), m.size());
                Rect::at(Point { x: p.x, y: p.y }, s.width as i32, s.height as i32)
            })
            .collect();
        let screen =
            screens.into_iter().min_by_key(|s| s.distance(at)).unwrap_or(Rect::at(Point::default(), 1280, 800));
        let Some(work) = desktop_work_area() else { return screen };
        let r = Rect {
            left: screen.left.max(work.left),
            top: screen.top.max(work.top),
            right: screen.right.min(work.right),
            bottom: screen.bottom.min(work.bottom),
        };
        if r.w() > 0 && r.h() > 0 { r } else { screen }
    }

    pub fn home_area(&self) -> Rect {
        let main = self.window.primary_monitor().or_else(|| self.window.current_monitor());
        let at = main.map_or(Point::default(), |m| Point { x: m.position().x + 1, y: m.position().y + 1 });
        self.work_area(at)
    }

    /// The refresh rate of the screen the overlay is on, when the system
    /// reports one.
    pub fn refresh_millihertz(&self) -> Option<u32> {
        self.window.current_monitor()?.refresh_rate_millihertz()
    }

    pub fn present(&mut self, px: &[u8], w: i32, h: i32, at: Option<Point>) {
        if self.size != (w, h) {
            self.size = (w, h);
            let _ = self.window.request_inner_size(PhysicalSize::new(w as u32, h as u32));
        }
        if let Some(p) = at {
            self.window.set_outer_position(PhysicalPosition::new(p.x, p.y));
        }
        let Some((conn, _)) = x() else { return };
        let data = &px[..(w * h * 4) as usize];
        if let Ok(image) = Image::new(
            w as u16,
            h as u16,
            ScanlinePad::Pad32,
            self.depth,
            BitsPerPixel::B32,
            ImageOrder::LsbFirst,
            data.into(),
        ) {
            let _ = image.put(conn, self.id, self.gc, 0, 0);
            let _ = conn.flush();
        }
    }

    /// Raises the window over every other one, full-screen ones included,
    /// each frame: menus and new windows that map after it land on top.
    pub fn stay_on_top(&mut self) {
        if let Some((conn, _)) = x() {
            let _ = conn.configure_window(self.id, &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE));
            let _ = conn.flush();
        }
    }

    /// Frames are asked for through the event loop.
    pub fn waker<F: Fn() + Send + 'static>(&self, event_loop: F) -> F {
        event_loop
    }
}

/// `_NET_WORKAREA` for the first desktop, as the window manager publishes it.
fn desktop_work_area() -> Option<Rect> {
    let (conn, _) = x()?;
    let atom = conn.intern_atom(true, b"_NET_WORKAREA").ok()?.reply().ok()?.atom;
    let reply = conn.get_property(false, root(), atom, AtomEnum::CARDINAL, 0, 4).ok()?.reply().ok()?;
    let v: Vec<u32> = reply.value32()?.collect();
    let [x, y, w, h] = v[..] else { return None };
    Some(Rect::at(Point { x: x as i32, y: y as i32 }, w as i32, h as i32))
}
