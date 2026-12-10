//! macOS: a borderless, shadowless window at the pop-up menu level on every
//! space, full-screen ones included. The frame's pixels are the contents of
//! the view's layer, and the window takes the mouse only while the pointer is
//! on painted pixels, so clicks on transparent ones fall through.

use super::{Point, Rect};
use objc2::{MainThreadMarker, rc::Retained};
use objc2_app_kit::{NSEvent, NSPopUpMenuWindowLevel, NSScreen, NSView, NSWindowCollectionBehavior};
use objc2_core_foundation::{CFData, CGRect};
use objc2_core_graphics::{
    CGBitmapInfo, CGColorRenderingIntent, CGColorSpace, CGDataProvider, CGImage, CGImageAlphaInfo, CGImageByteOrderInfo,
};
use winit::{
    dpi::{PhysicalPosition, PhysicalSize},
    event_loop::ActiveEventLoop,
    platform::macos::WindowAttributesExtMacOS,
    raw_window_handle::{HasWindowHandle, RawWindowHandle},
    window::{CursorIcon, Window, WindowId, WindowLevel},
};

pub struct Surface {
    window: Window,
    view: Retained<NSView>,
    size: (i32, i32),
    hittest: bool,
    click_through: bool,
}

fn mtm() -> MainThreadMarker {
    MainThreadMarker::new().expect("the overlay runs on the main thread")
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
            .with_has_shadow(false)
            .with_accepts_first_mouse(true);
        let window = el.create_window(attrs).map_err(|e| e.to_string())?;
        let handle = window.window_handle().map_err(|e| e.to_string())?;
        let RawWindowHandle::AppKit(h) = handle.as_raw() else { return Err("not an AppKit window".into()) };
        let view: Retained<NSView> =
            unsafe { Retained::retain(h.ns_view.as_ptr().cast()) }.ok_or("the window has no view")?;
        view.setWantsLayer(true);
        if let Some(w) = view.window() {
            w.setLevel(NSPopUpMenuWindowLevel);
            w.setCollectionBehavior(
                NSWindowCollectionBehavior::CanJoinAllSpaces
                    | NSWindowCollectionBehavior::FullScreenAuxiliary
                    | NSWindowCollectionBehavior::Stationary
                    | NSWindowCollectionBehavior::IgnoresCycle,
            );
            w.setHidesOnDeactivate(false);
        }
        Ok(Surface { window, view, size: (0, 0), hittest: true, click_through: false })
    }

    /// The view, for the context menu.
    pub fn handle(&self) -> isize {
        Retained::as_ptr(&self.view) as isize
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
        self.window.is_visible().unwrap_or(false)
    }

    pub fn set_visible(&mut self, on: bool) {
        self.window.set_visible(on);
    }

    pub fn set_click_through(&mut self, on: bool) {
        self.click_through = on;
        self.hittest = !on;
        let _ = self.window.set_cursor_hittest(!on);
    }

    /// Takes the mouse or lets it through to the windows underneath.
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

    /// AppKit keeps sending a dragged view its mouse events already.
    pub fn capture(&self, _: bool) {}

    /// Points to this window's physical pixels, with the origin moved from
    /// the bottom-left of the main screen to its top-left.
    fn to_pixels(&self, x: f64, y: f64) -> Point {
        let k = self.window.scale_factor();
        let top = NSScreen::screens(mtm()).firstObject().map_or(0.0, |s| s.frame().size.height);
        Point { x: (x * k).round() as i32, y: ((top - y) * k).round() as i32 }
    }

    fn to_rect(&self, r: CGRect) -> Rect {
        let a = self.to_pixels(r.origin.x, r.origin.y + r.size.height);
        let b = self.to_pixels(r.origin.x + r.size.width, r.origin.y);
        Rect { left: a.x, top: a.y, right: b.x, bottom: b.y }
    }

    pub fn cursor(&self) -> Point {
        let p = NSEvent::mouseLocation();
        self.to_pixels(p.x, p.y)
    }

    /// The visible frame (without the menu bar and the Dock) of the screen
    /// nearest `at`.
    pub fn work_area(&self, at: Point) -> Rect {
        let screens = NSScreen::screens(mtm());
        let nearest = screens.iter().min_by_key(|s| self.to_rect(s.frame()).distance(at));
        nearest.map_or_else(|| self.home_area(), |s| self.to_rect(s.visibleFrame()))
    }

    pub fn home_area(&self) -> Rect {
        let main = NSScreen::screens(mtm()).firstObject();
        main.map_or(Rect::at(Point::default(), 1280, 800), |s| self.to_rect(s.visibleFrame()))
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
        let data = CFData::from_bytes(&px[..(w * h * 4) as usize]);
        let provider = CGDataProvider::with_cf_data(Some(&data));
        let space = CGColorSpace::new_device_rgb();
        let info = CGBitmapInfo(CGImageByteOrderInfo::Order32Little.0 | CGImageAlphaInfo::PremultipliedFirst.0);
        let image = unsafe {
            CGImage::new(
                w as usize,
                h as usize,
                8,
                32,
                w as usize * 4,
                space.as_deref(),
                info,
                provider.as_deref(),
                std::ptr::null(),
                false,
                CGColorRenderingIntent::RenderingIntentDefault,
            )
        };
        if let (Some(image), Some(layer)) = (image, self.view.layer()) {
            layer.setContentsScale(self.window.scale_factor());
            let contents: &objc2::runtime::AnyObject = unsafe { &*(&*image as *const CGImage).cast() };
            unsafe { layer.setContents(Some(contents)) };
        }
    }

    /// The pop-up menu level already keeps the window over other apps' windows.
    pub fn stay_on_top(&mut self) {}

    /// Frames are asked for through the event loop.
    pub fn waker<F: Fn() + Send + 'static>(&self, event_loop: F) -> F {
        event_loop
    }
}
