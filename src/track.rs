//! Face tracking: OpenSeeFace's detection and 66-point landmark models
//! (BSD-2-Clause, emilianavt/OpenSeeFace) on camera frames, and a small
//! solver that turns landmarks into head angles, blinks and mouth shape. On
//! Windows, Media Foundation reads the camera and Windows ML runs the models;
//! elsewhere nokhwa reads it and tract runs them.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering::Relaxed},
    },
    thread::sleep,
    time::{Duration, Instant},
};

#[cfg_attr(windows, path = "track/windows.rs")]
#[cfg_attr(not(windows), path = "track/portable.rs")]
mod sys;

pub use sys::cameras;
use sys::{Camera, Net};

/// OpenSeeFace's models at commit 50c0974, built into the app.
const DETECT: (&str, &[u8]) =
    ("mnv3_detection_opt.onnx", include_bytes!("../assets/openseeface/mnv3_detection_opt.onnx"));
const LANDMARKS: (&str, &[u8]) = ("lm_model3_opt.onnx", include_bytes!("../assets/openseeface/lm_model3_opt.onnx"));
const SIZE: usize = 224;

/// Head pose in degrees as the camera sees it, eyes 0 (shut) to 1 (open) in
/// image order, mouth 0 to 1, smile -1 to 1.
#[derive(Clone, Copy, Default)]
pub struct Face {
    pub found: bool,
    pub yaw: f32,
    pub pitch: f32,
    pub roll: f32,
    pub eyes: [f32; 2],
    pub mouth: f32,
    pub smile: f32,
}

#[derive(Default)]
pub struct Tracker {
    pub on: AtomicBool,
    pub camera: AtomicUsize,
    pub recenter: AtomicBool,
    pub fps: AtomicU32,
    /// Milliseconds the face models took on the last frame.
    pub ms: AtomicU32,
    pub face: Mutex<Face>,
    pub status: Mutex<String>,
}

/// A camera frame, top-down BGRX.
#[derive(Default)]
pub struct Frame {
    pub w: usize,
    pub h: usize,
    pub px: Vec<u8>,
}

impl Frame {
    /// Bilinear crop of `[x1, y1, x2, y2]` into a normalized 224x224 RGB tensor.
    fn sample(&self, [x1, y1, x2, y2]: [f32; 4], out: &mut [f32]) {
        const MEAN: [f32; 3] = [0.485, 0.456, 0.406];
        const STD: [f32; 3] = [0.229, 0.224, 0.225];
        let (sx, sy) = ((x2 - x1) / SIZE as f32, (y2 - y1) / SIZE as f32);
        let axis = |start: f32, step: f32, o: usize, max: usize| {
            let f = (start + (o as f32 + 0.5) * step - 0.5).clamp(0.0, (max - 1) as f32);
            (f as usize, (f as usize + 1).min(max - 1), f.fract())
        };
        for oy in 0..SIZE {
            let (ya, yb, ty) = axis(y1, sy, oy, self.h);
            for ox in 0..SIZE {
                let (xa, xb, tx) = axis(x1, sx, ox, self.w);
                for c in 0..3 {
                    let at = |x: usize, y: usize| self.px[(y * self.w + x) * 4 + 2 - c] as f32;
                    let top = at(xa, ya) + (at(xb, ya) - at(xa, ya)) * tx;
                    let bottom = at(xa, yb) + (at(xb, yb) - at(xa, yb)) * tx;
                    out[c * SIZE * SIZE + oy * SIZE + ox] = ((top + (bottom - top) * ty) / 255.0 - MEAN[c]) / STD[c];
                }
            }
        }
    }
}

/// OpenSeeFace's face detector: the strongest peak of a 56x56 heatmap.
fn detect(net: &Net, cam: &Frame, input: &mut [f32]) -> Option<[f32; 4]> {
    cam.sample([0.0, 0.0, cam.w as f32, cam.h as f32], input);
    let out = net.run(input).ok()?;
    let (heat, peaks) = (out.first()?, out.get(1)?);
    let best = (0..56 * 56).filter(|&i| heat[i] == peaks[i]).max_by(|&a, &b| heat[a].total_cmp(&heat[b]))?;
    if heat[best] < 0.6 {
        return None;
    }
    let r = heat[56 * 56 + best] * 112.0;
    let (x, y) = ((best % 56) as f32 * 4.0, (best / 56) as f32 * 4.0);
    let (fx, fy) = (cam.w as f32 / SIZE as f32, cam.h as f32 / SIZE as f32);
    Some([(x - r) * fx, (y - r) * fy, 2.0 * r * fx, 2.0 * r * fy])
}

/// 66 landmarks inside a face box, or `None` when confidence drops below 0.6.
fn landmarks(net: &Net, cam: &Frame, [x, y, w, h]: [f32; 4], input: &mut [f32]) -> Option<[[f32; 2]; 66]> {
    let (cw, ch) = (cam.w as f32, cam.h as f32);
    let (px, py) = ((w * 0.1).trunc(), (h * 0.125).trunc());
    let crop =
        [(x - px).clamp(0.0, cw), (y - py).clamp(0.0, ch), (x + w + px).clamp(0.0, cw), (y + h + py).clamp(0.0, ch)];
    if crop[2] - crop[0] < 4.0 || crop[3] - crop[1] < 4.0 {
        return None;
    }
    cam.sample(crop, input);
    let out = net.run(input).ok()?;
    let t = out.first()?;
    let (cells, side) = (28 * 28, 28);
    let (sx, sy) = ((crop[2] - crop[0]) / SIZE as f32, (crop[3] - crop[1]) / SIZE as f32);
    let logit = |p: f32| {
        let p = p.clamp(1e-7, 1.0 - 1e-7);
        (p / (1.0 - p)).ln() / 16.0
    };
    let (mut pts, mut conf) = ([[0.0; 2]; 66], 0.0);
    for (i, pt) in pts.iter_mut().enumerate() {
        let (m, c) = t[i * cells..(i + 1) * cells]
            .iter()
            .enumerate()
            .fold((0, f32::MIN), |a, (k, &v)| if v > a.1 { (k, v) } else { a });
        conf += c / 66.0;
        *pt = [
            crop[0] + sx * (223.0 * (m % side) as f32 / 27.0 + 223.0 * logit(t[(132 + i) * cells + m])),
            crop[1] + sy * (223.0 * (m / side) as f32 / 27.0 + 223.0 * logit(t[(66 + i) * cells + m])),
        ];
    }
    (conf >= 0.6).then_some(pts)
}

/// One Euro filter (Casiez et al., 2012): heavy smoothing while a value
/// holds still, little lag while it moves.
#[derive(Clone, Copy, Default)]
struct OneEuro {
    x: f32,
    dx: f32,
    primed: bool,
}

impl OneEuro {
    fn step(&mut self, v: f32, dt: f32, (min_cutoff, beta): (f32, f32)) -> f32 {
        let alpha = |cutoff: f32| 1.0 / (1.0 + 1.0 / (std::f32::consts::TAU * cutoff * dt));
        if !self.primed {
            *self = OneEuro { x: v, dx: 0.0, primed: true };
            return v;
        }
        self.dx += ((v - self.x) / dt - self.dx) * alpha(1.0);
        self.x += (v - self.x) * alpha(min_cutoff + beta * self.dx.abs());
        self.x
    }
}

/// Frames averaged into the facing-front pose when tracking starts or the
/// face is recentered.
const CALIBRATION: usize = 15;
/// Filter tuning per channel: yaw, pitch, roll, both eyes, mouth, smile.
const TUNING: [(f32, f32); 7] = [(1.0, 0.03), (1.0, 0.03), (1.0, 0.03), (4.0, 0.6), (4.0, 0.6), (3.0, 0.6), (1.0, 0.2)];

#[derive(Default)]
struct Solver {
    neutral: [f32; 3],
    samples: Vec<[f32; 3]>,
    calibrated: bool,
    open: [f32; 2],
    filters: [OneEuro; 7],
}

impl Solver {
    fn recenter(&mut self) {
        self.calibrated = false;
        self.samples.clear();
    }

    /// Head pose relative to the facing-front pose, with eyes, mouth and smile.
    fn solve(&mut self, p: &[[f32; 2]; 66], dt: f32) -> Face {
        let mean = |pts: &[[f32; 2]]| {
            let n = pts.len() as f32;
            pts.iter().fold([0.0; 2], |a, v| [a[0] + v[0] / n, a[1] + v[1] / n])
        };
        let (right, left) = (mean(&p[36..42]), mean(&p[42..48]));
        let roll = (left[1] - right[1]).atan2(left[0] - right[0]);
        let (s, c) = (-roll).sin_cos();
        let q: Vec<[f32; 2]> = p
            .iter()
            .map(|v| {
                let (x, y) = (v[0] - p[27][0], v[1] - p[27][1]);
                [x * c - y * s, x * s + y * c]
            })
            .collect();
        let span = (q[45][0] - q[36][0]).abs().max(1.0);
        let eye_line = mean(&q[36..48])[1];
        // Yaw from where the nose sits between the jaw edges, pitch from how
        // far the nose tip drops below the eyes (not the chin, which moves
        // when talking), roll from the eye line.
        let raw =
            [(q[30][0] - q[0][0]) / (q[16][0] - q[0][0]).abs().max(1.0) - 0.5, (q[30][1] - eye_line) / span, roll];
        if !self.calibrated {
            self.samples.push(raw);
            for k in 0..3 {
                let mut v: Vec<f32> = self.samples.iter().map(|s| s[k]).collect();
                v.sort_by(f32::total_cmp);
                self.neutral[k] = v[v.len() / 2];
            }
            self.calibrated = self.samples.len() >= CALIBRATION;
        }
        let gain = [110.0, -150.0, 57.3];
        let pose: [f32; 3] = std::array::from_fn(|k| ((raw[k] - self.neutral[k]) * gain[k]).clamp(-30.0, 30.0));
        // Small offsets held for a while become the new front, so the camera
        // angle and posture drift out on their own; real turns are left alone.
        if self.calibrated && pose.iter().all(|a| a.abs() < 6.0) {
            let rate = (dt / 20.0).min(1.0);
            for (n, r) in self.neutral.iter_mut().zip(raw) {
                *n += (r - *n) * rate;
            }
        }
        let lid = |a: usize, b: usize, c: usize, d: usize| (q[c][1] + q[d][1] - q[a][1] - q[b][1]) / 2.0 / span;
        let lids = [lid(37, 38, 41, 40), lid(43, 44, 47, 46)];
        let mut eyes = [0.0; 2];
        for k in 0..2 {
            self.open[k] = (self.open[k] * 0.999).max(lids[k]);
            eyes[k] = ((lids[k] / self.open[k].max(1e-3) - 0.45) / 0.35).clamp(0.0, 1.0);
        }
        // The far eye foreshortens as the head turns: lean on the near one.
        let turn = (pose[0] / 15.0).clamp(-1.0, 1.0);
        let near = if turn > 0.0 { eyes[0] } else { eyes[1] };
        for e in &mut eyes {
            *e += (near - *e) * turn.abs();
        }
        let gap = (q[63][1] + q[64][1] + q[65][1] - q[59][1] - q[60][1] - q[61][1]) / 3.0 / span;
        let width = (q[62][0] - q[58][0]).abs() / (q[16][0] - q[0][0]).abs().max(1.0);
        let values = [
            pose[0],
            pose[1],
            pose[2],
            eyes[0],
            eyes[1],
            ((gap - 0.03) / 0.2).clamp(0.0, 1.0),
            ((width - 0.36) * 8.0).clamp(-1.0, 1.0),
        ];
        let f: [f32; 7] = std::array::from_fn(|k| self.filters[k].step(values[k], dt, TUNING[k]));
        if std::env::var_os("MILADY_TRACE").is_some() {
            eprintln!(
                "raw yaw {:.3} pitch {:.3} roll {:.3} lids {:.3} {:.3} gap {gap:.3} width {width:.3}",
                raw[0], raw[1], raw[2], lids[0], lids[1]
            );
        }
        Face { found: true, yaw: f[0], pitch: f[1], roll: f[2], eyes: [f[3], f[4]], mouth: f[5], smile: f[6] }
    }
}

fn bounds(pts: &[[f32; 2]; 66]) -> [f32; 4] {
    let (mut lo, mut hi) = ([f32::MAX; 2], [f32::MIN; 2]);
    for p in pts {
        lo = [lo[0].min(p[0]), lo[1].min(p[1])];
        hi = [hi[0].max(p[0]), hi[1].max(p[1])];
    }
    [lo[0], lo[1], hi[0] - lo[0], hi[1] - lo[1]]
}

/// The tracking thread: holds the camera only while tracking is on.
pub fn run(t: Arc<Tracker>) {
    let say = |s: String| *t.status.lock().unwrap() = s;
    sys::init();
    let net = |(name, model): (&str, &[u8])| Net::new(name, model).map_err(|e| format!("{name}: {e}"));
    let (det, lm) = match net(DETECT).and_then(|d| Ok((d, net(LANDMARKS)?))) {
        Ok(n) => n,
        Err(e) => return say(format!("tracking unavailable: {e}")),
    };
    let (mut cam, mut face_box, mut solver) = (None::<(usize, Camera)>, None, Solver::default());
    let (mut input, mut frames, mut tick) = (vec![0.0; 3 * SIZE * SIZE], 0, Instant::now());
    let (mut last, mut lost_at, mut frame) = (Instant::now(), None::<Instant>, Frame::default());
    loop {
        if !t.on.load(Relaxed) {
            if cam.take().is_some() {
                *t.face.lock().unwrap() = Face::default();
                t.fps.store(0, Relaxed);
                say("camera off".into());
            }
            sleep(Duration::from_millis(200));
            continue;
        }
        let want = t.camera.load(Relaxed);
        if cam.as_ref().is_none_or(|c| c.0 != want) {
            cam = None;
            match Camera::open(want) {
                Ok(c) => {
                    say(format!("camera {}x{}", c.w, c.h));
                    (cam, solver, face_box) = (Some((want, c)), Solver::default(), None);
                }
                Err(e) => {
                    say(format!("camera unavailable: {e}"));
                    sleep(Duration::from_secs(2));
                    continue;
                }
            }
        }
        match cam.as_mut().unwrap().1.read(&mut frame) {
            Ok(true) => {}
            Ok(false) => continue,
            Err(e) => {
                say(format!("camera stopped: {e}"));
                cam = None;
                continue;
            }
        }
        let now = Instant::now();
        let dt = (now - last).as_secs_f32().clamp(0.005, 0.25);
        last = now;
        if face_box.is_none() {
            face_box = detect(&det, &frame, &mut input);
        }
        let pts = face_box.and_then(|b| landmarks(&lm, &frame, b, &mut input));
        face_box = pts.as_ref().map(bounds);
        t.ms.store(now.elapsed().as_millis() as u32, Relaxed);
        if t.recenter.swap(false, Relaxed) {
            solver.recenter();
        }
        match pts {
            Some(p) => {
                *t.face.lock().unwrap() = solver.solve(&p, dt);
                lost_at = None;
            }
            // A dropped frame or two keeps the last pose instead of snapping
            // to idle.
            None if lost_at.get_or_insert(now).elapsed() > Duration::from_millis(400) => {
                *t.face.lock().unwrap() = Face::default();
            }
            None => {}
        }
        frames += 1;
        if tick.elapsed() >= Duration::from_secs(1) {
            t.fps.store(frames, Relaxed);
            (frames, tick) = (0, Instant::now());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_euro_holds_still_values_and_follows_moves() {
        let mut f = OneEuro::default();
        assert_eq!(f.step(1.0, 0.033, (1.0, 0.03)), 1.0);
        let still = (0..30).map(|i| f.step(1.0 + 0.01 * (i % 2) as f32, 0.033, (1.0, 0.03))).last().unwrap();
        assert!((still - 1.0).abs() < 0.01);
        let moved = (0..60).map(|_| f.step(5.0, 0.033, (1.0, 0.03))).last().unwrap();
        assert!((moved - 5.0).abs() < 0.05);
    }

    #[test]
    fn sampling_a_flat_frame_gives_flat_channels() {
        let frame = Frame { w: 8, h: 6, px: [10u8, 20, 30, 0].repeat(48) };
        let mut out = vec![0.0; 3 * SIZE * SIZE];
        frame.sample([0.0, 0.0, 8.0, 6.0], &mut out);
        let red = (30.0 / 255.0 - 0.485) / 0.229;
        assert!(out[..SIZE * SIZE].iter().all(|v| (v - red).abs() < 1e-4));
        let blue = (10.0 / 255.0 - 0.406) / 0.225;
        assert!(out[2 * SIZE * SIZE..].iter().all(|v| (v - blue).abs() < 1e-4));
    }

    #[test]
    fn a_level_face_solves_to_facing_front() {
        let mut pts = [[0.0f32; 2]; 66];
        for (i, p) in pts.iter_mut().enumerate() {
            *p = [100.0 + (i % 17) as f32 * 10.0, 100.0 + (i / 17) as f32 * 10.0];
        }
        let mut s = Solver::default();
        let face = (0..CALIBRATION).map(|_| s.solve(&pts, 0.033)).last().unwrap();
        assert!(face.found);
        assert!(face.yaw.abs() < 1e-3 && face.pitch.abs() < 1e-3 && face.roll.abs() < 1e-3);
    }
}
