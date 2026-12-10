//! The avatar on the desktop: a borderless window that stays above every
//! other one. It starts in the bottom-left corner of the screen. Dragging
//! moves it; scrolling, or dragging the grip that fades in at the top-right
//! corner, resizes it. It snaps to screen edges and never leaves the screen.
//! Clicks on transparent pixels fall through to whatever is underneath.

use crate::{
    assets::Files,
    cubism::Model,
    platform::{Point, Rect, Surface},
    render::{Renderer, framing},
    track::Face,
};
use std::time::{Duration, Instant};

/// What each pose value drives. Hologram's rigs bend the head with the `2`
/// angles, which their physics derives from the plain ones; until physics
/// runs here, both are set directly.
const PARAMS: [&[&str]; 11] = [
    &["ParamAngleX", "ParamAngleX2"],
    &["ParamAngleY", "ParamAngleY2"],
    &["ParamAngleZ", "ParamAngleZ2"],
    &["ParamBodyAngleX"],
    &["ParamBodyAngleY"],
    &["ParamBodyAngleZ"],
    &["ParamEyeLOpen"],
    &["ParamEyeROpen"],
    &["ParamMouthOpenY"],
    &["ParamMouthForm"],
    &["ParamBreath"],
];
/// Window height in pixels at 96 dpi and scale 1.
const HEIGHT: f32 = 420.0;
pub const SCALE: (f32, f32) = (0.3, 3.0);
/// Grip radius and inset, and the edge snapping distance, at 96 dpi.
const GRIP: f32 = 9.0;
const INSET: f32 = 5.0;
const SNAP: f32 = 16.0;
/// Spring smoothing times in seconds per channel: head angles, eyes, mouth,
/// smile. Tracking arrives at camera rate; the springs carry the avatar smoothly
/// between samples at display rate.
const SMOOTH: [f32; 7] = [0.09, 0.09, 0.09, 0.035, 0.035, 0.05, 0.12];

/// Where a size change is pinned: the home corner, or a point of the window
/// given as fractions of its width and height that stays where it is.
#[derive(Clone, Copy)]
pub enum Anchor {
    Home,
    Keep(f32, f32),
}

struct Avatar {
    model: Model,
    renderer: Renderer,
    ids: [Vec<usize>; 11],
}

struct Resize {
    anchor: Point,
    grab: Point,
    top: i32,
}

pub struct Overlay {
    surface: Surface,
    avatar: Option<Avatar>,
    pub scale: f32,
    pub mirror: bool,
    click_through: bool,
    start: Instant,
    blink_at: f32,
    image: Vec<u8>,
    size: (i32, i32),
    move_to: Option<Point>,
    relayout: Option<Anchor>,
    placed: bool,
    grip: f32,
    hover_at: f32,
    resizing: Option<Resize>,
    /// Where the pointer holds the overlay while it is dragged, on platforms
    /// where the app moves it itself.
    moving: Option<Point>,
    last: Instant,
    pose: [f32; 7],
    velocity: [f32; 7],
    frames: u32,
    counted: Instant,
    /// Frames presented in the last second.
    pub fps: u32,
}

/// Critically damped spring toward `target` (the SmoothDamp approximation):
/// no overshoot, and the velocity stays continuous when the target jumps.
fn smooth_damp(current: f32, target: f32, velocity: &mut f32, time: f32, dt: f32) -> f32 {
    let omega = 2.0 / time;
    let x = omega * dt;
    let decay = 1.0 / (1.0 + x + 0.48 * x * x + 0.235 * x * x * x);
    let change = current - target;
    let temp = (*velocity + omega * change) * dt;
    *velocity = (*velocity - omega * temp) * decay;
    target + (change + temp) * decay
}

fn param_ids(model: &Model) -> [Vec<usize>; 11] {
    PARAMS.map(|names| names.iter().filter_map(|n| model.param(n)).collect())
}

/// Frames a model in its renderer: wide and tall enough for every head pose,
/// with the bottom on the lowest row the art paints at rest.
pub fn frame(model: &mut Model, renderer: &mut Renderer) -> Result<(), String> {
    renderer.bounds = framing(reach(model, &param_ids(model)));
    renderer.fit_bottom(model)
}

/// The box the art can fill across every head pose, so turning and tilting
/// never cut it off at the sides or the top. The bottom stays at rest,
/// where the art is cut anyway.
fn reach(model: &mut Model, ids: &[Vec<usize>; 11]) -> [f32; 4] {
    let rest = model.extent();
    let mut e = rest;
    let swing = [-30.0, 0.0, 30.0];
    for x in swing {
        for y in swing {
            for z in swing {
                for (k, v) in [x, y, z, x / 3.0, y / 3.0, z / 3.0].into_iter().enumerate() {
                    for &i in &ids[k] {
                        model.set(i, Some(v));
                    }
                }
                model.update();
                let m = model.extent();
                e = [e[0].min(m[0]), e[1], e[2].max(m[2]), e[3].max(m[3])];
            }
        }
    }
    for &i in ids.iter().flatten() {
        model.set(i, None);
    }
    model.update();
    e
}

fn keep_inside(x: i32, y: i32, w: i32, h: i32, work: Rect) -> Point {
    Point { x: x.min(work.right - w).max(work.left), y: y.min(work.bottom - h).max(work.top) }
}

/// Edge snapping and screen clamping for a window at `r` in `work`, with
/// edges pulled in from `d` pixels away.
fn snap_to(r: Rect, work: Rect, d: i32) -> Rect {
    let (w, h) = (r.w(), r.h());
    let near = |v: i32, edge: i32| (v - edge).abs() < d;
    let x = if near(r.left, work.left) {
        work.left
    } else if near(r.right, work.right) {
        work.right - w
    } else {
        r.left
    };
    let y = if near(r.top, work.top) {
        work.top
    } else if near(r.bottom, work.bottom) {
        work.bottom - h
    } else {
        r.top
    };
    Rect::at(keep_inside(x, y, w, h, work), w, h)
}

/// Grip center and radius for a window `w` pixels wide at display scale `k`.
fn grip_at(w: i32, k: f32) -> (f32, f32, f32) {
    (w as f32 - (INSET + GRIP) * k, (INSET + GRIP) * k, GRIP * k)
}

fn segment_distance(px: f32, py: f32, (ax, ay): (f32, f32), (bx, by): (f32, f32)) -> f32 {
    let (dx, dy) = (bx - ax, by - ay);
    let t = (((px - ax) * dx + (py - ay) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
    (px - ax - t * dx).hypot(py - ay - t * dy)
}

/// Paints the grip, a light disc with a diagonal double arrow, over
/// premultiplied BGRA pixels.
fn paint_grip(px: &mut [u8], w: i32, h: i32, k: f32, alpha: f32) {
    let (cx, cy, r) = grip_at(w, k);
    let (a, head, pen) = (0.42 * r, 0.36 * r, 0.7 * k.max(1.0));
    let strokes = [
        ((-a, a), (a, -a)),
        ((a, -a), (a - head, -a)),
        ((a, -a), (a, -a + head)),
        ((-a, a), (-a + head, a)),
        ((-a, a), (-a, a - head)),
    ];
    let rows = (cy - r - 1.0).max(0.0) as i32..((cy + r + 2.0) as i32).min(h);
    for y in rows {
        for x in (cx - r - 1.0).max(0.0) as i32..((cx + r + 2.0) as i32).min(w) {
            let (dx, dy) = (x as f32 + 0.5 - cx, y as f32 + 0.5 - cy);
            let d = dx.hypot(dy);
            let cover = (r + 0.5 - d).clamp(0.0, 1.0);
            if cover <= 0.0 {
                continue;
            }
            let ring = 1.0 - (r - 0.5 - d).clamp(0.0, 1.0) / cover;
            let line = strokes.iter().map(|&(p, q)| (pen + 0.5 - segment_distance(dx, dy, p, q)).clamp(0.0, 1.0));
            let dark = line.fold(ring * 0.6, f32::max);
            let (sa, c) = (cover * 0.92 * alpha, 255.0 - 200.0 * dark);
            let at = (y * w + x) as usize * 4;
            for (i, v) in [c, c, c, 255.0].into_iter().enumerate() {
                px[at + i] = (v * sa + px[at + i] as f32 * (1.0 - sa)).round() as u8;
            }
        }
    }
}

impl Overlay {
    pub fn new(surface: Surface, scale: f32, mirror: bool) -> Self {
        Overlay {
            surface,
            avatar: None,
            scale,
            mirror,
            click_through: false,
            start: Instant::now(),
            blink_at: 3.0,
            image: Vec::new(),
            size: (0, 0),
            move_to: None,
            relayout: None,
            placed: false,
            grip: 0.0,
            hover_at: -10.0,
            resizing: None,
            moving: None,
            last: Instant::now(),
            pose: [0.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0],
            velocity: [0.0; 7],
            frames: 0,
            counted: Instant::now(),
            fps: 0,
        }
    }

    pub fn surface(&self) -> &Surface {
        &self.surface
    }

    pub fn cursor(&self) -> Point {
        self.surface.cursor()
    }

    pub fn loaded(&self) -> bool {
        self.avatar.is_some()
    }

    pub fn resizing(&self) -> bool {
        self.resizing.is_some()
    }

    pub fn load(&mut self, files: &Files) -> Result<(), String> {
        let mut model = Model::new(&files.moc)?;
        let mut renderer = Renderer::new(&model, &files.textures)?;
        frame(&mut model, &mut renderer)?;
        let ids = param_ids(&model);
        self.avatar = Some(Avatar { model, renderer, ids });
        self.request(Anchor::Keep(0.0, 1.0));
        Ok(())
    }

    /// Asks for a new size or place on the next frame. A pending return to
    /// the home corner wins over everything else.
    pub fn request(&mut self, anchor: Anchor) {
        if !matches!(self.relayout, Some(Anchor::Home)) {
            self.relayout = Some(anchor);
        }
    }

    fn place(&mut self, anchor: Anchor) {
        let (k, cur) = (self.surface.scale(), self.surface.rect());
        let (anchor, work) = match anchor {
            Anchor::Keep(fx, fy) if self.placed => {
                let middle = Point { x: (cur.left + cur.right) / 2, y: (cur.top + cur.bottom) / 2 };
                (Some((fx, fy)), self.surface.work_area(middle))
            }
            _ => (None, self.surface.home_area()),
        };
        let Some(a) = &mut self.avatar else { return };
        let base = HEIGHT * k;
        self.scale = self.scale.clamp(SCALE.0, SCALE.1.min(work.h() as f32 / base));
        let [_, _, bw, bh] = a.renderer.bounds;
        let h = (base * self.scale).round() as i32;
        let w = (h as f32 * bw / bh.max(1e-3)).round().max(1.0) as i32;
        if a.renderer.resize(w as u32, h as u32).is_err() {
            return;
        }
        let (x, y) = match anchor {
            Some((fx, fy)) => (
                (cur.left as f32 + fx * (cur.w() - w) as f32).round() as i32,
                (cur.top as f32 + fy * (cur.h() - h) as f32).round() as i32,
            ),
            None => (work.left, work.bottom - h),
        };
        self.move_to = Some(keep_inside(x, y, w, h, work));
        self.placed = true;
    }

    pub fn set_visible(&mut self, on: bool) {
        if on != self.surface.visible() {
            self.surface.set_visible(on);
        }
    }

    pub fn set_click_through(&mut self, on: bool) {
        self.click_through = on;
        self.surface.set_click_through(on);
    }

    /// Whether `at` is on the grip while it shows.
    pub fn on_grip(&self, at: Point) -> bool {
        let r = self.surface.rect();
        let (cx, cy, rad) = grip_at(r.w(), self.surface.scale());
        let near = ((at.x - r.left) as f32 - cx).hypot((at.y - r.top) as f32 - cy) <= rad + 2.0;
        near && (self.grip > 0.2 || self.resizing.is_some())
    }

    /// Whether `at` is on a painted pixel of the avatar.
    fn on_avatar(&self, at: Point) -> bool {
        let r = self.surface.rect();
        let (x, y, (w, h)) = (at.x - r.left, at.y - r.top, self.size);
        x >= 0 && y >= 0 && x < w && y < h && self.image.get((y * w + x) as usize * 4 + 3).is_some_and(|&a| a > 8)
    }

    /// Edge snapping and screen clamping while the overlay is dragged.
    pub fn snap(&self, r: Rect) -> Rect {
        let work = self.surface.work_area(self.surface.cursor());
        snap_to(r, work, (SNAP * self.surface.scale()) as i32)
    }

    /// Scroll to resize, `notches` up to grow: the feet stay on their line
    /// and the point under the cursor stays under it.
    pub fn wheel(&mut self, notches: f32, at: Point) {
        let r = self.surface.rect();
        let fx = ((at.x - r.left) as f32 / r.w().max(1) as f32).clamp(0.0, 1.0);
        self.scale = (self.scale * 1.1f32.powf(notches)).clamp(SCALE.0, SCALE.1);
        self.request(Anchor::Keep(fx, 1.0));
    }

    /// A press on the avatar: the grip starts a resize, anywhere else a move.
    /// Used where the app drags the window itself; Windows drags it by its
    /// caption.
    pub fn press(&mut self, at: Point) {
        if self.on_grip(at) {
            self.begin_resize(at);
        } else {
            let r = self.surface.rect();
            self.moving = Some(Point { x: at.x - r.left, y: at.y - r.top });
        }
    }

    pub fn release(&mut self) {
        self.moving = None;
        self.end_resize();
    }

    pub fn begin_resize(&mut self, at: Point) {
        let r = self.surface.rect();
        let top = self.surface.work_area(at).top;
        let grab = Point { x: r.right - at.x, y: at.y - r.top };
        self.resizing = Some(Resize { anchor: Point { x: r.left, y: r.bottom }, grab, top });
        self.surface.capture(true);
    }

    /// Grip drag: the bottom-left corner stays put and the aspect ratio holds.
    pub fn drag_resize(&mut self, at: Point) {
        let (Some(rs), Some(a)) = (&self.resizing, &self.avatar) else { return };
        let [_, _, bw, bh] = a.renderer.bounds;
        let w = (at.x + rs.grab.x - rs.anchor.x) as f32;
        let h = (rs.anchor.y - (at.y - rs.grab.y)) as f32;
        let h = h.max(w * bh / bw).min((rs.anchor.y - rs.top) as f32);
        self.scale = (h / (HEIGHT * self.surface.scale())).clamp(SCALE.0, SCALE.1);
        self.request(Anchor::Keep(0.0, 1.0));
    }

    pub fn end_resize(&mut self) {
        if self.resizing.take().is_some() {
            self.surface.capture(false);
        }
    }

    /// A blink every few seconds while no face drives the eyes.
    fn blink(&mut self, t: f32) -> f32 {
        if t > self.blink_at + 0.25 {
            self.blink_at = t + 2.5 + 3.0 * ((t * 12.9898).sin() * 43758.547).fract().abs();
        }
        match t - self.blink_at {
            d if !(0.0..0.25).contains(&d) => 1.0,
            d if d < 0.07 => 1.0 - d / 0.07,
            d if d < 0.13 => 0.0,
            d => (d - 0.13) / 0.12,
        }
    }

    /// Fades the grip in while the cursor is on the avatar (and a moment
    /// after, so it can be reached across transparent pixels), out otherwise.
    /// Where the app decides what the window takes, it takes the mouse on
    /// painted pixels and the grip.
    fn hover(&mut self, t: f32) {
        let at = self.surface.cursor();
        let on_avatar = self.on_avatar(at);
        if on_avatar || self.resizing.is_some() {
            self.hover_at = t;
        }
        let target = if !self.click_through && t - self.hover_at < 1.0 { 1.0 } else { 0.0 };
        self.grip += (target - self.grip).clamp(-0.1, 0.2);
        let grip = self.on_grip(at);
        let held = self.moving.is_some() || self.resizing.is_some();
        self.surface.set_hittest(on_avatar || grip || held);
        self.surface.set_resize_cursor(grip || self.resizing.is_some());
    }

    /// Follows the pointer while the overlay is dragged.
    fn follow(&mut self) {
        let at = self.surface.cursor();
        if let Some(grab) = self.moving {
            let r = self.surface.rect();
            let to = self.snap(Rect::at(Point { x: at.x - grab.x, y: at.y - grab.y }, r.w(), r.h()));
            if to.left != r.left || to.top != r.top {
                self.move_to = Some(Point { x: to.left, y: to.top });
            }
        } else if self.resizing.is_some() && cfg!(not(windows)) {
            self.drag_resize(at);
        }
    }

    /// Poses the model from the tracked face (or idles), renders, presents.
    pub fn tick(&mut self, face: Face) {
        if self.avatar.is_none() || !self.surface.visible() {
            return;
        }
        self.follow();
        if let Some(anchor) = self.relayout.take() {
            self.place(anchor);
        }
        let now = Instant::now();
        let dt = (now - self.last).as_secs_f32().clamp(1e-4, 0.1);
        let t = (now - self.start).as_secs_f32();
        self.last = now;
        self.frames += 1;
        if now - self.counted >= Duration::from_secs(1) {
            (self.fps, self.frames, self.counted) = (self.frames, 0, now);
        }
        self.hover(t);
        self.surface.stay_on_top();
        let flip = if self.mirror { -1.0 } else { 1.0 };
        let target = if face.found {
            let eyes = if self.mirror { face.eyes } else { [face.eyes[1], face.eyes[0]] };
            [flip * face.yaw, face.pitch, flip * face.roll, eyes[0], eyes[1], face.mouth, face.smile]
        } else {
            let b = self.blink(t);
            [6.0 * (t * 0.5).sin(), 3.0 * (t * 0.8).sin(), 2.0 * (t * 0.35).sin(), b, b, 0.0, 0.0]
        };
        for k in 0..7 {
            self.pose[k] = smooth_damp(self.pose[k], target[k], &mut self.velocity[k], SMOOTH[k], dt);
        }
        let [x, y, z, eye_l, eye_r, mouth, smile] = self.pose;
        let eyes = [eye_l, eye_r];
        let breath = 0.5 + 0.5 * (t * std::f32::consts::TAU / 3.5).sin();
        let (k, grip) = (self.surface.scale(), self.grip);
        let a = self.avatar.as_mut().unwrap();
        let left = if a.ids[7].is_empty() { (eyes[0] + eyes[1]) / 2.0 } else { eyes[0] };
        let values = [x, y, z, x / 3.0, y / 3.0, z / 3.0, left, eyes[1], mouth, smile, breath];
        for (ids, v) in a.ids.iter().zip(values) {
            for &i in ids {
                a.model.set(i, Some(v));
            }
        }
        a.model.update();
        let (image, size) = (&mut self.image, &mut self.size);
        let drawn = a.renderer.draw(&a.model, |px, pitch, w, h| {
            let row = w as usize * 4;
            image.resize(row * h as usize, 0);
            for (y, out) in image.chunks_mut(row).enumerate() {
                out.copy_from_slice(&px[y * pitch..][..row]);
            }
            *size = (w, h);
        });
        if drawn.is_err() || self.size.0 == 0 {
            return;
        }
        let (w, h) = self.size;
        if grip > 0.01 {
            paint_grip(&mut self.image, w, h, k, grip.min(1.0));
        }
        let at = self.move_to.take();
        self.surface.present(&self.image, w, h, at);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smooth_damp_settles_without_overshoot() {
        let (mut v, mut x) = (0.0, 0.0);
        let mut peak = 0.0f32;
        for _ in 0..240 {
            x = smooth_damp(x, 10.0, &mut v, 0.09, 1.0 / 60.0);
            peak = peak.max(x);
        }
        assert!((x - 10.0).abs() < 1e-3, "settled at {x}");
        assert!(peak <= 10.0 + 1e-4, "overshot to {peak}");
    }

    #[test]
    fn snapping_pulls_near_edges_and_keeps_the_avatar_on_screen() {
        let work = Rect { left: 0, top: 0, right: 1920, bottom: 1040 };
        let near = snap_to(Rect::at(Point { x: 10, y: 1030 - 400 }, 300, 400), work, 16);
        assert_eq!((near.left, near.bottom), (0, 1040));
        let off = snap_to(Rect::at(Point { x: 1800, y: -50 }, 300, 400), work, 16);
        assert_eq!((off.right, off.top), (1920, 0));
        let free = snap_to(Rect::at(Point { x: 500, y: 300 }, 300, 400), work, 16);
        assert_eq!((free.left, free.top), (500, 300));
    }

    #[test]
    fn grip_paints_only_its_corner() {
        let (w, h) = (100, 100);
        let mut px = vec![0u8; (w * h * 4) as usize];
        paint_grip(&mut px, w, h, 1.0, 1.0);
        let (cx, cy, _) = grip_at(w, 1.0);
        let center = ((cy as i32 * w + cx as i32) * 4 + 3) as usize;
        assert!(px[center] > 200);
        assert_eq!(px[((50 * w + 10) * 4 + 3) as usize], 0);
    }
}
