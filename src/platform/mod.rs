//! What differs per desktop: the overlay window and how it is shown, the
//! pointer, the screens' work areas, the frame clock and the single running
//! copy. Positions are physical pixels with the origin at the top-left of the
//! main screen.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
pub use linux::*;
#[cfg(target_os = "macos")]
pub use macos::*;
#[cfg(windows)]
pub use windows::*;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub fn at(p: Point, w: i32, h: i32) -> Rect {
        Rect { left: p.x, top: p.y, right: p.x + w, bottom: p.y + h }
    }
    pub fn w(&self) -> i32 {
        self.right - self.left
    }
    pub fn h(&self) -> i32 {
        self.bottom - self.top
    }
    /// How far `p` is outside, squared; 0 inside.
    #[cfg(any(unix, test))]
    pub fn distance(&self, p: Point) -> i64 {
        let dx = (self.left - p.x).max(p.x - self.right + 1).max(0) as i64;
        let dy = (self.top - p.y).max(p.y - self.bottom + 1).max(0) as i64;
        dx * dx + dy * dy
    }
}

/// Requests a running copy can get from another launch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Remote {
    Panel,
    Quit,
}

impl Remote {
    pub fn code(self) -> u8 {
        match self {
            Remote::Panel => b'p',
            Remote::Quit => b'q',
        }
    }
    pub fn from_code(c: u8) -> Option<Remote> {
        match c {
            b'p' => Some(Remote::Panel),
            b'q' => Some(Remote::Quit),
            _ => None,
        }
    }
}

/// The single running copy on macOS and Linux: a lock file says one runs,
/// and a socket next to it takes requests from later launches.
#[cfg(unix)]
mod instance {
    use super::Remote;
    use crate::deps::home;
    use std::{
        fs,
        io::{Read, Write},
        os::unix::net::{UnixListener, UnixStream},
        path::PathBuf,
        sync::OnceLock,
    };

    fn socket() -> PathBuf {
        home().join("instance.sock")
    }

    /// Takes the lock for this process, or says another copy holds it.
    pub fn claim() -> bool {
        static LOCK: OnceLock<Option<fs::File>> = OnceLock::new();
        let lock = LOCK.get_or_init(|| {
            fs::create_dir_all(home()).ok()?;
            let file = fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .open(home().join("instance.lock"))
                .ok()?;
            file.try_lock().ok().map(|_| file)
        });
        lock.is_some()
    }

    /// Hands a request to the running copy.
    pub fn signal(r: Remote) -> bool {
        UnixStream::connect(socket()).and_then(|mut s| s.write_all(&[r.code()])).is_ok()
    }

    /// Passes each request from a later launch to `f`, on a thread of its own.
    pub fn listen(f: impl Fn(Remote) + Send + 'static) {
        let path = socket();
        let _ = fs::remove_file(&path);
        let Ok(listener) = UnixListener::bind(&path) else { return };
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut code = [0u8];
                if stream.read_exact(&mut code).is_ok()
                    && let Some(r) = Remote::from_code(code[0])
                {
                    f(r);
                }
            }
        });
    }
}

#[cfg(unix)]
pub use instance::{claim, listen, signal};

/// The refresh rate of the overlay's screen in millihertz, which the frame
/// clock follows.
#[cfg(unix)]
static REFRESH: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(60_000);

/// Sets the rate the frame clock runs at, from the screen the overlay is on;
/// a rate the system does not report leaves it where it was (60 Hz at first).
#[cfg(unix)]
pub fn follow_refresh(millihertz: Option<u32>) {
    if let Some(m) = millihertz.filter(|m| *m >= 1_000) {
        REFRESH.store(m, std::sync::atomic::Ordering::Relaxed);
    }
}

/// One frame at the followed refresh rate.
#[cfg(unix)]
fn period() -> std::time::Duration {
    let millihertz = REFRESH.load(std::sync::atomic::Ordering::Relaxed).max(1_000) as u64;
    std::time::Duration::from_nanos(1_000_000_000_000 / millihertz)
}

/// Waits one frame of the overlay's screen, so the avatar moves at 60, 120,
/// 144 Hz or whatever that screen runs at.
#[cfg(unix)]
pub fn wait_frame() {
    std::thread::sleep(period());
}

#[cfg(unix)]
pub fn attach_console() {}

/// Tells the person something went wrong.
#[cfg(unix)]
pub fn alert(text: &str) {
    eprintln!("milady-overlay: {text}");
}

/// Ends the process.
#[cfg(unix)]
pub fn exit(code: i32) -> ! {
    std::process::exit(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_measures_distance_from_outside_points() {
        let r = Rect::at(Point { x: 0, y: 0 }, 10, 10);
        assert_eq!(r.distance(Point { x: 9, y: 9 }), 0);
        assert_eq!(r.distance(Point { x: 10, y: 0 }), 1);
        assert_eq!(r.distance(Point { x: 5, y: 5 }), 0);
        assert_eq!(r.distance(Point { x: 12, y: 5 }), 9);
        assert_eq!(r.distance(Point { x: -3, y: -4 }), 25);
    }

    #[test]
    fn remote_codes_round_trip() {
        for r in [Remote::Panel, Remote::Quit] {
            assert_eq!(Remote::from_code(r.code()), Some(r));
        }
        assert_eq!(Remote::from_code(b'x'), None);
    }

    #[cfg(unix)]
    #[test]
    fn the_frame_clock_follows_the_screen_rate() {
        follow_refresh(Some(144_000));
        assert_eq!(period().as_micros(), 6_944);
        follow_refresh(None);
        follow_refresh(Some(0));
        assert_eq!(period().as_micros(), 6_944, "an unreported rate keeps the last one");
        follow_refresh(Some(60_000));
        assert_eq!(period().as_micros(), 16_666);
    }
}
