//! The one file the app needs but may not ship: the Live2D Cubism Core, whose
//! license allows no redistribution outside an app's own release. It is
//! fetched from Live2D once, at a pinned version, checked against a hash on
//! every launch, and repaired from a local copy first, so a dead upstream only
//! matters on a machine that never had it.

use md5::Md5;
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::OnceLock,
    time::Duration,
};

/// The app's data folder: `MILADY_HOME`, else the platform's per-user data
/// folder.
pub fn home() -> PathBuf {
    if let Some(dir) = std::env::var_os("MILADY_HOME") {
        return dir.into();
    }
    let var = |k: &str| std::env::var_os(k).map(PathBuf::from).filter(|p| p.is_absolute());
    let base = if cfg!(windows) {
        var("LOCALAPPDATA").unwrap_or_default()
    } else if cfg!(target_os = "macos") {
        var("HOME").unwrap_or_default().join("Library/Application Support")
    } else {
        var("XDG_DATA_HOME").unwrap_or_else(|| var("HOME").unwrap_or_default().join(".local/share"))
    };
    base.join("milady-overlay")
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn sha256(data: &[u8]) -> String {
    hex(&Sha256::digest(data))
}

pub fn md5(data: &[u8]) -> String {
    hex(&Md5::digest(data))
}

/// Writes through a temporary file, so a crash never leaves half a file behind.
pub fn write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = path.with_extension("part");
    fs::create_dir_all(path.parent().unwrap_or(path))
        .and_then(|_| fs::write(&tmp, bytes))
        .and_then(|_| fs::rename(&tmp, path))
        .map_err(|e| format!("{}: {e}", path.display()))
}

fn agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        // Every system checks certificates against its own roots: Mozilla's
        // list stops at cross-signed chains, such as the one Live2D serves.
        let tls = ureq::tls::TlsConfig::builder().root_certs(ureq::tls::RootCerts::PlatformVerifier);
        #[cfg(any(windows, target_os = "macos"))]
        let tls = tls.provider(ureq::tls::TlsProvider::NativeTls);
        ureq::Agent::config_builder()
            .user_agent("milady-overlay")
            .timeout_global(Some(Duration::from_secs(600)))
            .tls_config(tls.build())
            .build()
            .into()
    })
}

/// HTTPS GET of a whole body.
pub fn get(url: &str) -> Result<Vec<u8>, String> {
    if !url.starts_with("https://") {
        return Err(format!("{url}: only https is supported"));
    }
    let fail = |e: ureq::Error| format!("{url}: {e}");
    let mut res = agent().get(url).call().map_err(fail)?;
    res.body_mut().with_config().limit(1 << 30).read_to_vec().map_err(fail)
}

/// A pinned file kept twice on disk. Either copy heals the other; `fetch` is
/// asked only when both are gone or damaged.
fn pinned(path: &Path, sha: &str, fetch: impl FnOnce() -> Result<Vec<u8>, String>) -> Result<(), String> {
    let spare = path.with_extension("spare");
    let good = |p: &Path| fs::read(p).is_ok_and(|b| sha256(&b) == sha);
    let copy = |from: &Path, to: &Path| write(to, &fs::read(from).map_err(|e| e.to_string())?);
    match (good(path), good(&spare)) {
        (true, true) => Ok(()),
        (true, false) => copy(path, &spare),
        (false, true) => copy(&spare, path),
        (false, false) => {
            let bytes = fetch()?;
            if sha256(&bytes) != sha {
                return Err(format!("{}: upstream file changed, refusing it", path.display()));
            }
            write(path, &bytes)?;
            write(&spare, &bytes)
        }
    }
}

const LIVE2D: &str = "https://cubism.live2d.com/sdk-native/bin/";
/// The SDK release the core comes from, and its zip's hash.
const SDK: (&str, &str) = ("5-r.5", "7ff3a4bbc19c0a8728965aa522ab77eb11b252916453e68a8a78d3b71188bb12");

/// This platform's core inside the SDK zip, its file name, and its hash in
/// the pinned release.
#[cfg(all(windows, target_arch = "x86_64"))]
const CORE: (&str, &str, &str) = (
    "Core/dll/windows/x86_64/Live2DCubismCore.dll",
    "Live2DCubismCore.dll",
    "d883c00d114fdf6cef61f439feb23e02d000fdf683e092803010470b80dfaf09",
);
#[cfg(target_os = "macos")]
const CORE: (&str, &str, &str) = (
    "Core/dll/macos/libLive2DCubismCore.dylib",
    "libLive2DCubismCore.dylib",
    "d6b029354e47e81c1e063ad2de3cfc63bdd0b7bf3fe8dd079de17c2a4b43b27f",
);
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
const CORE: (&str, &str, &str) = (
    "Core/dll/linux/x86_64/libLive2DCubismCore.so",
    "libLive2DCubismCore.so",
    "f741b043ae01a2821824412e3aa498b96564904fbf38cb40a9036f8372f3d77f",
);
#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
const CORE: (&str, &str, &str) = (
    "Core/dll/experimental/linux/arm64/libLive2DCubismCore.so",
    "libLive2DCubismCore.so",
    "3314987fd7d378cdfca785880384f87b5eece8c8e60336b6306ebee49f03a882",
);

/// The pinned Live2D core, fetched from Live2D's SDK release if this machine
/// has no good copy.
pub fn core() -> Result<PathBuf, String> {
    let path = home().join("deps").join("live2d").join(SDK.0).join(CORE.1);
    pinned(&path, CORE.2, || {
        let zip = get(&format!("{LIVE2D}CubismSdkForNative-{}.zip", SDK.0))?;
        if sha256(&zip) != SDK.1 {
            return Err(format!("Live2D SDK {}: download does not match its pinned hash", SDK.0));
        }
        let want = format!("CubismSdkForNative-{}/{}", SDK.0, CORE.0);
        let mut files = crate::assets::unzip(&zip, |name| name == want)?;
        files.pop().map(|(_, lib)| lib).ok_or(format!("Live2D SDK {}: no core for this platform inside", SDK.0))
    })?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_match_known_digests() {
        assert_eq!(sha256(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(md5(b""), "d41d8cd98f00b204e9800998ecf8427e");
    }

    #[test]
    fn pinned_files_heal_from_their_spare() {
        let dir = std::env::temp_dir().join(format!("milady-pinned-{}", std::process::id()));
        let path = dir.join("f.bin");
        let sha = sha256(b"core");
        pinned(&path, &sha, || Ok(b"core".to_vec())).unwrap();
        fs::write(&path, b"damaged").unwrap();
        pinned(&path, &sha, || Err("upstream asked".into())).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"core");
        fs::remove_file(&path).unwrap();
        fs::remove_file(path.with_extension("spare")).unwrap();
        assert!(pinned(&path, &sha, || Ok(b"changed".to_vec())).is_err());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn write_replaces_whole_files() {
        let dir = std::env::temp_dir().join(format!("milady-write-{}", std::process::id()));
        let path = dir.join("a.txt");
        write(&path, b"one").unwrap();
        write(&path, b"two").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"two");
        assert!(!path.with_extension("part").exists());
        let _ = fs::remove_dir_all(dir);
    }
}
