//! Milady models. Hologram Labs rigged every Milady for Live2D in 2022 and
//! left one public zip per token. The default Milady ships inside the app;
//! every other one comes from that bucket once and then from the local archive.

use crate::deps::{get, home, md5, write};
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed},
};

/// Highest token with a model; ids run from 0.
pub const LAST: u32 = 10005;
/// The model a first launch shows, built into the app so it needs no
/// download; it also stands in when the chosen one cannot be fetched.
pub const DEFAULT: u32 = 6749;
const DEFAULT_ZIP: &[u8] = include_bytes!("../assets/milady-6749.zip");
const BUCKET: &str = "https://hologramxyz.s3.amazonaws.com/partnerships/MIL/live2d/v1/";

pub fn local(id: u32) -> PathBuf {
    home().join("miladys").join(format!("{id}.zip"))
}

/// Decoded model: the moc bytes and premultiplied RGBA textures.
pub struct Files {
    pub moc: Vec<u8>,
    pub textures: Vec<(u32, u32, Vec<u8>)>,
}

/// A token's model: the built-in one, else the archive. A missing or
/// damaged copy is fetched again.
pub fn load(id: u32) -> Result<Files, String> {
    if id > LAST {
        return Err(format!("tokens go from 0 to {LAST}"));
    }
    if id == DEFAULT {
        return decode(DEFAULT_ZIP);
    }
    if let Some(files) = fs::read(local(id)).ok().and_then(|z| decode(&z).ok()) {
        return Ok(files);
    }
    decode(&fetch(id)?)
}

fn fetch(id: u32) -> Result<Vec<u8>, String> {
    let url = format!("{BUCKET}{}.zip", md5(format!("MIL-v1-{id}").as_bytes()));
    let zip = get(&url).map_err(|e| format!("#{id}: {e}"))?;
    entries(&zip)?;
    write(&local(id), &zip)?;
    Ok(zip)
}

/// The moc and textures a zip's model3.json names, by entry.
fn entries(zip: &[u8]) -> Result<(Vec<u8>, Vec<Vec<u8>>), String> {
    let files = unzip(zip, |_| true)?;
    let find = |name: &str| files.iter().find(|(n, _)| n == name).map(|(_, d)| d.clone());
    let (path, json) = files.iter().find(|(n, _)| n.ends_with(".model3.json")).ok_or("no model3.json")?;
    let dir = path.rsplit_once('/').map_or(String::new(), |(d, _)| format!("{d}/"));
    let json = String::from_utf8_lossy(json);
    let after = |key: &str| json.split_once(&format!("\"{key}\"")).map(|(_, rest)| rest);
    let moc = after("Moc").and_then(|r| r.split('"').nth(1)).ok_or("model3.json names no moc")?;
    let list = after("Textures").and_then(|r| r.split(']').next()).ok_or("model3.json names no textures")?;
    let moc = find(&format!("{dir}{moc}")).ok_or("moc missing from zip")?;
    let textures = list
        .split('"')
        .skip(1)
        .step_by(2)
        .map(|t| find(&format!("{dir}{t}")).ok_or(format!("{t} missing from zip")))
        .collect::<Result<_, _>>()?;
    Ok((moc, textures))
}

pub fn decode(zip: &[u8]) -> Result<Files, String> {
    let (moc, pngs) = entries(zip)?;
    let textures = pngs.iter().map(|p| png(p)).collect::<Result<_, _>>()?;
    Ok(Files { moc, textures })
}

/// PNG to premultiplied RGBA.
pub(crate) fn png(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    let mut dec = png::Decoder::new(std::io::Cursor::new(bytes));
    dec.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = dec.read_info().map_err(|e| format!("texture: {e}"))?;
    let mut buf = vec![0; reader.output_buffer_size().ok_or("texture: too large")?];
    let info = reader.next_frame(&mut buf).map_err(|e| format!("texture: {e}"))?;
    let (w, h) = (info.width, info.height);
    let channels = info.color_type.samples();
    let mut px = Vec::with_capacity((w * h * 4) as usize);
    for p in buf[..info.buffer_size()].chunks(channels) {
        let (rgb, a) = match *p {
            [g] => ([g; 3], 255),
            [g, a] => ([g; 3], a),
            [r, g, b] => ([r, g, b], 255),
            [r, g, b, a, ..] => ([r, g, b], a),
            _ => ([0; 3], 0),
        };
        let pre = |c: u8| ((c as u32 * a as u32 + 127) / 255) as u8;
        px.extend([pre(rgb[0]), pre(rgb[1]), pre(rgb[2]), a]);
    }
    Ok((w, h, px))
}

/// Minimal zip reader: stored and deflated entries, names with `/`.
pub fn unzip(z: &[u8], want: impl Fn(&str) -> bool) -> Result<Vec<(String, Vec<u8>)>, String> {
    let n16 = |o: usize| z.get(o..o + 2).map(|b| u16::from_le_bytes([b[0], b[1]]) as usize).ok_or("truncated zip");
    let n32 =
        |o: usize| z.get(o..o + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()) as usize).ok_or("truncated zip");
    let end = (0..z.len().saturating_sub(21)).rev().find(|&i| z[i..].starts_with(b"PK\x05\x06")).ok_or("not a zip")?;
    let (count, mut p) = (n16(end + 10)?, n32(end + 16)?);
    let mut out = Vec::new();
    for _ in 0..count {
        if n32(p)? != 0x0201_4b50 {
            return Err("damaged zip directory".into());
        }
        let (method, size, name_len, off) = (n16(p + 10)?, n32(p + 20)?, n16(p + 28)?, n32(p + 42)?);
        let name = String::from_utf8_lossy(z.get(p + 46..p + 46 + name_len).ok_or("truncated zip")?).replace('\\', "/");
        p += 46 + name_len + n16(p + 30)? + n16(p + 32)?;
        if name.ends_with('/') || !want(&name) {
            continue;
        }
        let start = off + 30 + n16(off + 26)? + n16(off + 28)?;
        let raw = z.get(start..start + size).ok_or("truncated zip")?;
        let data = match method {
            0 => raw.to_vec(),
            8 => miniz_oxide::inflate::decompress_to_vec(raw).map_err(|_| format!("{name}: bad deflate data"))?,
            m => return Err(format!("{name}: unsupported zip method {m}")),
        };
        out.push((name, data));
    }
    Ok(out)
}

pub struct Archive {
    pub running: AtomicBool,
    pub saved: AtomicU32,
    pub failed: AtomicU32,
}

impl Archive {
    pub const fn new() -> Self {
        Archive { running: AtomicBool::new(false), saved: AtomicU32::new(0), failed: AtomicU32::new(0) }
    }
}

/// Models usable offline: the archive plus the built-in one.
pub fn archived() -> u32 {
    let saved = |e: &fs::DirEntry| e.path().extension().is_some_and(|x| x == "zip") && e.path() != local(DEFAULT);
    1 + fs::read_dir(home().join("miladys")).map_or(0, |d| d.flatten().filter(saved).count() as u32)
}

/// Saves every Milady model not yet in the archive, six downloads at a time.
pub fn archive_all(a: &Archive) {
    if a.running.swap(true, Relaxed) {
        return;
    }
    a.saved.store(0, Relaxed);
    a.failed.store(0, Relaxed);
    let next = AtomicU32::new(0);
    std::thread::scope(|s| {
        for _ in 0..6 {
            s.spawn(|| {
                loop {
                    let id = next.fetch_add(1, Relaxed);
                    if id > LAST {
                        break;
                    }
                    let ok = id == DEFAULT || local(id).exists() || fetch(id).is_ok();
                    if ok { &a.saved } else { &a.failed }.fetch_add(1, Relaxed);
                }
            });
        }
    });
    a.running.store(false, Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A zip of stored entries, as a model zip would hold them.
    fn zip(files: &[(&str, &[u8])]) -> Vec<u8> {
        let (mut out, mut dir) = (Vec::new(), Vec::new());
        for (name, data) in files {
            let off = out.len() as u32;
            out.extend(0x0403_4b50u32.to_le_bytes());
            out.extend([0u8; 22]);
            out.extend((name.len() as u16).to_le_bytes());
            out.extend(0u16.to_le_bytes());
            out.extend(name.as_bytes());
            out.extend(*data);
            dir.extend(0x0201_4b50u32.to_le_bytes());
            dir.extend([0u8; 16]);
            dir.extend((data.len() as u32).to_le_bytes());
            dir.extend((data.len() as u32).to_le_bytes());
            dir.extend((name.len() as u16).to_le_bytes());
            dir.extend([0u8; 12]);
            dir.extend(off.to_le_bytes());
            dir.extend(name.as_bytes());
        }
        let start = out.len() as u32;
        out.extend(&dir);
        out.extend(0x0605_4b50u32.to_le_bytes());
        out.extend([0u8; 4]);
        out.extend((files.len() as u16).to_le_bytes());
        out.extend((files.len() as u16).to_le_bytes());
        out.extend((dir.len() as u32).to_le_bytes());
        out.extend(start.to_le_bytes());
        out.extend([0u8; 2]);
        out
    }

    fn one_pixel_png(rgba: [u8; 4]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut enc = png::Encoder::new(&mut out, 1, 1);
        enc.set_color(png::ColorType::Rgba);
        enc.write_header().unwrap().write_image_data(&rgba).unwrap();
        out
    }

    #[test]
    fn unzip_reads_stored_entries() {
        let z = zip(&[("a/b.txt", b"hi"), ("c.bin", b"\x00\x01")]);
        let files = unzip(&z, |n| n.ends_with(".txt")).unwrap();
        assert_eq!(files, [("a/b.txt".to_string(), b"hi".to_vec())]);
        assert!(unzip(b"not a zip at all, no", |_| true).is_err());
    }

    #[test]
    fn decode_finds_moc_and_textures_from_model3_json() {
        let json = br#"{"FileReferences":{"Moc":"m.moc3","Textures":["t/0.png"]}}"#;
        let tex = one_pixel_png([200, 100, 50, 128]);
        let z = zip(&[("x/m.model3.json", json), ("x/m.moc3", b"MOC3"), ("x/t/0.png", &tex)]);
        let files = decode(&z).unwrap();
        assert_eq!(files.moc, b"MOC3");
        assert_eq!(files.textures, [(1, 1, vec![100, 50, 25, 128])]);
    }

    #[test]
    fn bucket_names_are_md5_of_the_token() {
        assert_eq!(md5(b"MIL-v1-0").len(), 32);
        assert!(load(LAST + 1).is_err());
    }

    #[test]
    fn the_default_milady_is_built_in_and_whole() {
        assert_eq!(
            crate::deps::sha256(DEFAULT_ZIP),
            "44d3aabd2016681debc5830b231581f0475627709b48fff019ff6015c7426eb7"
        );
        let files = load(DEFAULT).unwrap();
        assert!(files.moc.len() > 100_000);
        assert_eq!(files.textures.iter().map(|t| (t.0, t.1)).collect::<Vec<_>>(), [(2048, 2048)]);
    }
}
