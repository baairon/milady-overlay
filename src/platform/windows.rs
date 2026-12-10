//! Windows: a layered topmost window. Windows hit-tests it per pixel, so
//! clicks on transparent pixels fall through, drags it by its caption, and
//! asks before each move, which is where it snaps.

use super::{Point, Rect, Remote};
use crate::{app, overlay::Anchor};
use std::time::{Duration, Instant};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::{
            Dwm::{DWMWA_CLOAKED, DwmFlush, DwmGetWindowAttribute},
            Gdi::*,
        },
        System::{
            Console::{ATTACH_PARENT_PROCESS, AttachConsole},
            LibraryLoader::GetModuleHandleW,
            Threading::{CreateMutexW, GetCurrentProcess, GetCurrentProcessId, TerminateProcess},
        },
        UI::{
            HiDpi::GetDpiForWindow,
            Input::KeyboardAndMouse::{ReleaseCapture, SetCapture},
            WindowsAndMessaging::*,
        },
    },
    core::{PCWSTR, w},
};
use winit::{event_loop::ActiveEventLoop, window::WindowId};

const CLASS: PCWSTR = w!("MiladyOverlay");
const WM_FRAME: u32 = WM_APP + 1;
const WM_REMOTE: u32 = WM_APP + 2;

pub struct Surface {
    hwnd: HWND,
    dc: HDC,
    bitmap: HBITMAP,
    bits: *mut u8,
    size: (i32, i32),
}

fn rect(r: RECT) -> Rect {
    Rect { left: r.left, top: r.top, right: r.right, bottom: r.bottom }
}

fn work(m: HMONITOR) -> Rect {
    let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    let _ = unsafe { GetMonitorInfoW(m, &mut mi) };
    rect(mi.rcWork)
}

/// Whether `w` is a shown window of another program that overlaps `r`.
fn covers(w: HWND, r: &RECT) -> bool {
    let (mut pid, mut cloaked, mut wr) = (0, 0u32, RECT::default());
    unsafe {
        IsWindowVisible(w).as_bool()
            && GetWindowThreadProcessId(w, Some(&mut pid)) != 0
            && pid != GetCurrentProcessId()
            && DwmGetWindowAttribute(w, DWMWA_CLOAKED, (&raw mut cloaked).cast(), 4).is_ok()
            && cloaked == 0
            && GetWindowRect(w, &mut wr).is_ok()
            && wr.left < r.right
            && r.left < wr.right
            && wr.top < r.bottom
            && r.top < wr.bottom
    }
}

impl Surface {
    pub fn new(_: &ActiveEventLoop) -> Result<Self, String> {
        unsafe {
            let inst: HINSTANCE = GetModuleHandleW(None).map_err(|e| e.message())?.into();
            RegisterClassW(&WNDCLASSW {
                style: CS_DBLCLKS,
                lpfnWndProc: Some(proc),
                hInstance: inst,
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: CLASS,
                ..Default::default()
            });
            let ex = WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE;
            let hwnd =
                CreateWindowExW(ex, CLASS, w!("Milady Overlay"), WS_POPUP, 0, 0, 0, 0, None, None, Some(inst), None)
                    .map_err(|e| e.message())?;
            let dc = CreateCompatibleDC(None);
            Ok(Surface { hwnd, dc, bitmap: HBITMAP::default(), bits: std::ptr::null_mut(), size: (0, 0) })
        }
    }

    /// The window handle, for the context menu.
    pub fn handle(&self) -> isize {
        self.hwnd.0 as isize
    }

    /// Whether a winit event is for this window; Windows sends its own.
    pub fn owns(&self, _: WindowId) -> bool {
        false
    }

    /// Display scale, 1 at 96 dpi.
    pub fn scale(&self) -> f32 {
        (unsafe { GetDpiForWindow(self.hwnd) }) as f32 / 96.0
    }

    pub fn rect(&self) -> Rect {
        let mut r = RECT::default();
        let _ = unsafe { GetWindowRect(self.hwnd, &mut r) };
        rect(r)
    }

    pub fn visible(&self) -> bool {
        unsafe { IsWindowVisible(self.hwnd) }.as_bool()
    }

    pub fn set_visible(&mut self, on: bool) {
        let _ = unsafe { ShowWindow(self.hwnd, if on { SW_SHOWNOACTIVATE } else { SW_HIDE }) };
    }

    pub fn set_click_through(&mut self, on: bool) {
        unsafe {
            let ex = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE);
            let flag = WS_EX_TRANSPARENT.0 as isize;
            SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, if on { ex | flag } else { ex & !flag });
        }
    }

    /// Windows hit-tests layered windows by their pixels already.
    pub fn set_hittest(&mut self, _: bool) {}

    pub fn set_resize_cursor(&mut self, _: bool) {}

    /// Keeps mouse input on the window while the grip is dragged.
    pub fn capture(&self, on: bool) {
        unsafe {
            if on {
                SetCapture(self.hwnd);
            } else {
                let _ = ReleaseCapture();
            }
        }
    }

    pub fn cursor(&self) -> Point {
        let mut p = POINT::default();
        let _ = unsafe { GetCursorPos(&mut p) };
        Point { x: p.x, y: p.y }
    }

    /// The work area of the screen nearest `at`.
    pub fn work_area(&self, at: Point) -> Rect {
        work(unsafe { MonitorFromPoint(POINT { x: at.x, y: at.y }, MONITOR_DEFAULTTONEAREST) })
    }

    /// The work area of the main screen.
    pub fn home_area(&self) -> Rect {
        work(unsafe { MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY) })
    }

    /// Windows paces frames on desktop composition instead, which already
    /// runs at the screen's own rate.
    pub fn refresh_millihertz(&self) -> Option<u32> {
        None
    }

    /// Shows premultiplied BGRA pixels, `w` by `h`, moving the window to `at`.
    pub fn present(&mut self, px: &[u8], w: i32, h: i32, at: Option<Point>) {
        unsafe {
            if self.size != (w, h) {
                if !self.bitmap.is_invalid() {
                    let _ = DeleteObject(self.bitmap.into());
                }
                let info = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: w,
                        biHeight: -h,
                        biPlanes: 1,
                        biBitCount: 32,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let mut p = std::ptr::null_mut();
                self.bitmap =
                    CreateDIBSection(Some(self.dc), &info, DIB_RGB_COLORS, &mut p, None, 0).unwrap_or_default();
                SelectObject(self.dc, self.bitmap.into());
                (self.bits, self.size) = (p.cast(), (w, h));
            }
            if self.bits.is_null() {
                return;
            }
            let n = (w * h * 4) as usize;
            std::ptr::copy_nonoverlapping(px.as_ptr(), self.bits, n.min(px.len()));
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
                ..Default::default()
            };
            let at = at.map(|p| POINT { x: p.x, y: p.y });
            let _ = UpdateLayeredWindow(
                self.hwnd,
                None,
                at.as_ref().map(|p| p as *const POINT),
                Some(&SIZE { cx: w, cy: h }),
                Some(self.dc),
                Some(&POINT::default()),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
        }
    }

    /// Keeps the window above every other one. Other programs push it down
    /// now and then, and windows that make themselves topmost after it (the
    /// taskbar, menus, popups) land on top, so each frame it rises again over
    /// any window of another program that overlaps it. Only the system's own
    /// layers, such as Start and Alt+Tab, stay above it.
    pub fn stay_on_top(&mut self) {
        let mut me = RECT::default();
        let _ = unsafe { GetWindowRect(self.hwnd, &mut me) };
        let mut above = unsafe { GetWindow(self.hwnd, GW_HWNDPREV) };
        while let Ok(w) = above {
            if covers(w, &me) {
                let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
                let _ = unsafe { SetWindowPos(self.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, flags) };
                return;
            }
            above = unsafe { GetWindow(w, GW_HWNDPREV) };
        }
    }

    /// What the frame clock calls to ask for a frame: a message to this
    /// window, which also arrives while a menu is open.
    pub fn waker(&self, _: impl Fn() + Send + 'static) -> impl Fn() + Send + 'static {
        let hwnd = self.hwnd.0 as isize;
        move || {
            let _ = unsafe { PostMessageW(Some(HWND(hwnd as _)), WM_FRAME, WPARAM(0), LPARAM(0)) };
        }
    }
}

/// The frame clock follows composition here, so there is no rate to set.
pub fn follow_refresh(_: Option<u32>) {}

/// Waits for the next desktop composition, so the avatar moves at the screen's own
/// refresh rate.
pub fn wait_frame() {
    let start = Instant::now();
    let _ = unsafe { DwmFlush() };
    if start.elapsed() < Duration::from_micros(500) {
        std::thread::sleep(Duration::from_millis(4));
    }
}

/// Takes the single-copy lock, or says another copy holds it.
pub fn claim() -> bool {
    unsafe {
        let lock = CreateMutexW(None, false, w!("Local\\milady-overlay"));
        lock.is_ok() && GetLastError() != ERROR_ALREADY_EXISTS
    }
}

/// Hands a request to the running copy.
pub fn signal(r: Remote) -> bool {
    unsafe {
        FindWindowW(CLASS, PCWSTR::null()).is_ok_and(|w| {
            // This launch has the foreground; lending it lets the running
            // copy bring its panel to the front.
            let mut pid = 0;
            GetWindowThreadProcessId(w, Some(&mut pid));
            let _ = AllowSetForegroundWindow(pid);
            PostMessageW(Some(w), WM_REMOTE, WPARAM(r.code() as usize), LPARAM(0)).is_ok()
        })
    }
}

/// Requests from later launches arrive as messages to the overlay window.
pub fn listen(_: impl Fn(Remote) + Send + 'static) {}

/// Tells the person something went wrong when there is no console.
pub fn alert(text: &str) {
    let text = windows::core::HSTRING::from(text);
    unsafe { MessageBoxW(None, &text, w!("Milady Overlay"), MB_ICONERROR) };
}

/// Lets command-line runs print to the console they were started from.
pub fn attach_console() {
    let _ = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
}

/// Ends the process without DLL teardown, which raised an exception on
/// every quit. Settings and downloads are already on disk by then.
pub fn exit(code: i32) -> ! {
    let _ = std::io::Write::flush(&mut std::io::stdout());
    unsafe {
        let _ = TerminateProcess(GetCurrentProcess(), code as u32);
    }
    std::process::exit(code)
}

unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let at = Point { x: (lp.0 & 0xffff) as i16 as i32, y: ((lp.0 >> 16) & 0xffff) as i16 as i32 };
    let done = match msg {
        WM_FRAME => app::frame(),
        WM_NCHITTEST => {
            let grip = app::with(|a| a.overlay.on_grip(at)).unwrap_or(false);
            return LRESULT(if grip { HTCLIENT } else { HTCAPTION } as isize);
        }
        WM_SETCURSOR if (lp.0 & 0xffff) as u32 == HTCLIENT => {
            unsafe { SetCursor(LoadCursorW(None, IDC_SIZENESW).ok()) };
            return LRESULT(1);
        }
        WM_LBUTTONDOWN => app::with(|a| {
            let p = a.overlay.cursor();
            a.overlay.begin_resize(p);
        }),
        WM_MOUSEMOVE => app::with(|a| {
            let p = a.overlay.cursor();
            a.overlay.drag_resize(p);
        }),
        WM_LBUTTONUP | WM_CAPTURECHANGED => app::with(|a| a.overlay.end_resize()),
        WM_MOUSEWHEEL => app::with(|a| a.overlay.wheel((wp.0 >> 16) as i16 as f32 / 120.0, at)),
        WM_MOVING => {
            let r = unsafe { &mut *(lp.0 as *mut RECT) };
            if let Some(s) = app::with(|a| a.overlay.snap(rect(*r))) {
                *r = RECT { left: s.left, top: s.top, right: s.right, bottom: s.bottom };
            }
            return LRESULT(1);
        }
        WM_NCLBUTTONDBLCLK => app::with(|a| a.show_panel()),
        WM_NCRBUTTONUP | WM_RBUTTONUP => {
            app::context_menu();
            Some(())
        }
        WM_DPICHANGED | WM_DISPLAYCHANGE | WM_SETTINGCHANGE => app::with(|a| a.overlay.request(Anchor::Keep(0.0, 1.0))),
        WM_REMOTE => {
            if let Some(r) = Remote::from_code(wp.0 as u8) {
                app::remote(r);
            }
            Some(())
        }
        _ => None,
    };
    if done.is_some() { LRESULT(0) } else { unsafe { DefWindowProcW(h, msg, wp, lp) } }
}
