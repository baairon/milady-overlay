#![windows_subsystem = "windows"]
//! Milady Overlay: any Milady as a face-tracked Live2D avatar on the desktop,
//! run from the tray.

mod app;
mod assets;
mod cubism;
mod deps;
mod overlay;
mod panel;
mod platform;
mod render;
mod theme;
mod track;

use std::{
    path::Path,
    sync::{Arc, atomic::Ordering::Relaxed},
    thread,
    time::Duration,
};

const USAGE: &str =
    "usage: milady-overlay [--snapshot <token> <out.png> [Param=value ...] | --track [seconds] | --archive | --quit]";

fn write_png(path: &Path, w: u32, h: u32, rgba: &[u8]) -> Result<(), String> {
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.write_header().and_then(|mut wr| wr.write_image_data(rgba)).map_err(|e| e.to_string())?;
    deps::write(path, &out)
}

fn cli(args: &[String]) -> Result<(), String> {
    let arg = |i: usize| args.get(i).map(String::as_str).ok_or(USAGE);
    match arg(1)? {
        "--snapshot" => {
            let id: u32 = arg(2)?.parse().map_err(|_| USAGE)?;
            cubism::load(&deps::core()?)?;
            let files = assets::load(id)?;
            let mut model = cubism::Model::new(&files.moc)?;
            let mut r = render::Renderer::new(&model, &files.textures)?;
            overlay::frame(&mut model, &mut r)?;
            for pair in args.get(4..).unwrap_or_default() {
                let (k, v) = pair.split_once('=').ok_or(USAGE)?;
                let i = model.param(k).ok_or(format!("this model has no {k}"))?;
                model.set(i, Some(v.parse().map_err(|_| USAGE)?));
            }
            model.update();
            let [_, _, bw, bh] = r.bounds;
            let (w, h) = ((900.0 * bw / bh) as u32, 900);
            r.resize(w, h)?;
            let mut rgba = Vec::with_capacity((w * h * 4) as usize);
            r.draw(&model, |px, pitch, w, h| {
                for y in 0..h as usize {
                    for p in px[y * pitch..y * pitch + w as usize * 4].chunks(4) {
                        let a = p[3] as u32;
                        let un = |c: u8| (c as u32 * 255).checked_div(a).map_or(0, |v| v.min(255) as u8);
                        rgba.extend([un(p[2]), un(p[1]), un(p[0]), p[3]]);
                    }
                }
            })?;
            write_png(Path::new(arg(3)?), w, h, &rgba)?;
            println!("#{id} written to {}", arg(3)?);
        }
        "--track" => {
            let secs: u64 = args.get(2).map_or(Ok(10), |s| s.parse()).map_err(|_| USAGE)?;
            let cameras = track::cameras();
            let camera = app::pick_camera(&cameras, &app::Settings::load().camera);
            println!("camera: {}", cameras.get(camera).map_or("none", String::as_str));
            let t = Arc::new(track::Tracker::default());
            t.camera.store(camera, Relaxed);
            t.on.store(true, Relaxed);
            let worker = t.clone();
            thread::spawn(move || track::run(worker));
            for _ in 0..secs * 2 {
                thread::sleep(Duration::from_millis(500));
                let f = *t.face.lock().unwrap();
                println!(
                    "{} | {} fps {} ms | face {} | yaw {:+5.1} pitch {:+5.1} roll {:+5.1} | eyes {:.2} {:.2} | mouth {:.2} smile {:+.2}",
                    t.status.lock().unwrap(),
                    t.fps.load(Relaxed),
                    t.ms.load(Relaxed),
                    f.found,
                    f.yaw,
                    f.pitch,
                    f.roll,
                    f.eyes[0],
                    f.eyes[1],
                    f.mouth,
                    f.smile
                );
            }
        }
        "--quit" => {
            if !platform::signal(platform::Remote::Quit) {
                println!("no overlay is running");
            }
        }
        "--archive" => {
            let job = thread::spawn(|| assets::archive_all(&app::ARCHIVE));
            while !job.is_finished() {
                thread::sleep(Duration::from_secs(5));
                let (saved, failed) = (app::ARCHIVE.saved.load(Relaxed), app::ARCHIVE.failed.load(Relaxed));
                println!("{saved} saved, {failed} failed, of {}", assets::LAST + 1);
            }
            println!("archive: {} models in {}", assets::archived(), deps::home().join("miladys").display());
        }
        _ => return Err(USAGE.into()),
    }
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let code = if args.len() > 1 {
        platform::attach_console();
        match cli(&args) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("{e}");
                1
            }
        }
    } else {
        match app::run() {
            Ok(()) => 0,
            Err(e) => {
                platform::alert(&e);
                1
            }
        }
    };
    platform::exit(code)
}
