<p align="center"><img src="assets/readme/hero.png" alt="Milady Overlay" width="840"></p>

<p align="center">
  Any Milady on your desktop as a Live2D avatar that copies your face through the webcam, stays above every window and lives in the tray on Windows, macOS and Linux.
</p>

<p align="center">
  <a href="#install">Install</a> ·
  <a href="#use">Use</a> ·
  <a href="#privacy">Privacy</a> ·
  <a href="#build">Build</a> ·
  <a href="#license">License</a>
</p>

<p align="center"><img src="assets/readme/panel.png" alt="The panel: a token field with Load, toggles, camera and size, and a specs table" width="320"></p>

<a id="install"></a>
<img src="assets/readme/install.png" alt="Install" width="840">

Download the file for your system from the [releases page](../../releases) and run what is inside.

| System | File ending in |
|---|---|
| Windows 10 or 11, x64 | `windows-x64.zip` |
| macOS 11 or later | `macos-universal.zip` |
| Linux x64 | `linux-x64.tar.gz` |

On macOS, open the app once, then choose Open Anyway under System Settings > Privacy & Security, and allow the camera. Linux needs X11 or XWayland, a compositor and a tray that shows app icons.

<a id="use"></a>
<img src="assets/readme/use.png" alt="Use" width="840">

- Click the star in the tray, or double-click the avatar, to open the panel. Right-click either one for the menu.
- Type a token from 0 to 10005 and press Load. The first launch shows 6749.
- Drag the avatar to move it. Scroll over it, drag its corner, or type a size in the panel to resize it.
- Save all downloads every model, about 19 GB, so any Milady loads offline.

On Linux, right-clicking the avatar opens the panel instead. The avatar draws at your screen's own refresh rate.

<a id="privacy"></a>
<img src="assets/readme/privacy.png" alt="Privacy" width="840">

Camera frames are processed on your computer and never leave it. The app goes online for only two things: the Live2D core on first run, and each Milady's model the first time it loads. It keeps both. Everything lives in a `milady-overlay` folder under `%LOCALAPPDATA%` on Windows, `~/Library/Application Support` on macOS and `$XDG_DATA_HOME` (usually `~/.local/share`) on Linux, or wherever `MILADY_HOME` points.

<a id="build"></a>
<img src="assets/readme/build.png" alt="Build" width="840">

Install Rust from [rustup.rs](https://rustup.rs), then run:

```sh
git clone https://github.com/baairon/milady-overlay
cd milady-overlay
cargo build --release
```

The app lands in `target/release`. On Linux, install two build tools first: `sudo apt install libclang-dev pkg-config` on Debian or Ubuntu.

<a id="license"></a>
<img src="assets/readme/license.png" alt="License" width="840">

Milady Overlay is under the Viral Public License, see [LICENSE](LICENSE), the same license Remilia copylefts every Milady Maker asset under.

The look comes from Remilia's RemiliaNET pages and Miladycraft launcher. The star mark, the Hei face and Remilia Mincho are kept in `assets/remilia`, and Remilia Mincho is under the [SIL Open Font License](assets/remilia/Remilia-Mincho-OFL.txt).

The Live2D Cubism Core is downloaded from Live2D under the Live2D Proprietary Software License and is not part of this repository. The face tracking models come from OpenSeeFace under the [BSD 2-Clause license](assets/openseeface/LICENSE).
