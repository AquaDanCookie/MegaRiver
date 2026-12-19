<p align="center">
  <img src="assets/megariver-256.png?v=1" width="112" alt="MegaRiver icon">
</p>

<h1 align="center">MegaRiver</h1>

<p align="center">
  A native MEGA downloader for Linux, rewritten from
  <a href="https://github.com/tonikelope/megabasterd">MegaBasterd</a> in Rust with
  <a href="https://github.com/emilk/egui">egui</a>. It handles MEGA file and folder
  links, MegaCrypter, DLC and ELC containers, and SmartProxy rotation around MEGA's
  download quota, in one binary with no Java runtime.
</p>

<p align="center">
  <img alt="Rust 1.89+" src="https://emblem.xdan.cc/badge.svg?label=rust&amp;message=1.89%2B&amp;look=connected&amp;labelColor=%233D3D3D&amp;color=%23BE3127&amp;icon=rust">
  <img alt="Platform: Linux" src="https://emblem.xdan.cc/badge.svg?label=platform&amp;message=Linux&amp;look=connected&amp;labelColor=%233D3D3D&amp;color=%23BE3127&amp;icon=linux">
  <img alt="License: GPL-3.0-or-later" src="https://emblem.xdan.cc/badge.svg?label=license&amp;message=GPL-3.0-or-later&amp;look=connected&amp;labelColor=%233D3D3D&amp;color=%23BE3127&amp;icon=material-symbols:license">
</p>

<p align="center">
  <img src="docs/screenshot.png?v=1" alt="MegaRiver main window on first launch, with the transfer list empty">
</p>

---

## Features (MegaBasterd Parity)

- **MEGA Public File & Folder Downloads:** Resolves modern (`/file/`, `/folder/`) and legacy (`#!`, `#F!`) links with a MegaBasterd-style folder picker (the shared folder as a tree, sorted A to Z, with folders you can open and tick or untick as a whole; files keep their folder structure on disk), AES-128-CBC attribute decryption, parallel chunked slots (one kept-open connection per slot, MegaBasterd's 2.5 MB to 20 MB chunk sizes, decrypted straight to disk), concurrency limits, and on-the-fly AES-128-CTR decryption.
- **MegaBasterd-Style Queue:** New downloads join the bottom of the list and start from the top as slots free up. Queued downloads have Move to Top, Up, Down and Move to Bottom buttons that change what downloads next. Completed downloads are listed first. Unfinished downloads survive a restart and start again. Retry re-downloads a failed file in place, and **Cancel All** (top right, asks first) stops every unfinished transfer, deletes its partial file and removes it from the list.
- **SmartProxy Quota Bypass:**
  - Supports `IP:Port`, `IP:Port:User:Pass`, `http://...`, `socks4://...`, `socks5://...`, `.txt` file import, remote proxy list URLs, and embedded `#PROXY_LIST_URL` directives.
  - Paste proxies (`IP:Port`, `IP:Port:User:Pass`, `http://`, `socks4://`, `socks5://`) or proxy list links such as `https://raw.githubusercontent.com/TheSpeedX/SOCKS-List/master/socks5.txt` into the **Proxies** box on the SmartProxy page, one per line, and click **Save & Load Proxies**. A list's protocol comes from its file name (`socks5.txt`, `socks4.txt`, `http.txt`). Every proxy is then tested against MEGA in the background, and downloads use the fastest working ones first.
  - Direct-first mode (switches to SmartProxy automatically on MEGA HTTP 509 bandwidth quota errors) or **Force SmartProxy** mode from byte 0. Forcing it sends every download through free public proxies, which is usually much slower than a direct connection, so leave it off unless MEGA blocks you.
  - Configurable proxy timeout, HTTP 509 ban time, auto-refresh interval, concurrent **Test All Proxies** latency checker, and dead-proxy cleanup.
- **MegaCrypter, DLC, and ELC Containers:** Resolves password-optional MegaCrypter links and imports `.dlc`, `.elc`, and plain-text link lists.
- **Encrypted Uploads & Multi-Account Support:** Client-side AES-128-CTR encrypted chunked uploads with optional **Master Password** encryption for stored MEGA sessions.
- **Local Media Streaming:** Exposes a local HTTP `Range` server so you can stream MEGA video or audio directly in VLC or mpv.
- **Built-In Utilities:** Clipboard monitor (detects MEGA and MegaCrypter links automatically), File Splitter (`.part001`, `.part002`), File Merger, persistent transfer queue (`queue.json`), global custom proxy, and diagnostic log file (`megariver.log`).
- **Customizable Interface:** Light and Dark themes, 6 WCAG-verified accent presets (MegaBasterd red by default) plus custom RGB accent, row density, corner radius, text scale, and 60-second speed graph.

## Download

Grab `megariver-<version>-linux-x86_64.tar.gz` from the [Releases](https://github.com/AquaDanCookie/MegaRiver/releases) page, then:

```bash
tar xzf megariver-*-linux-x86_64.tar.gz
cd megariver-*-linux-x86_64
./install.sh
```

The prebuilt binary is for 64-bit Linux with glibc 2.35 or newer: Ubuntu 22.04+, Debian 12+, Fedora 36+, Arch, CachyOS and similar. On older systems, build from source instead.

## Install From Source

Needs a Rust toolchain ([rustup.rs](https://rustup.rs)).

```bash
./install.sh
```

This builds a release binary and installs it for your user only, with no root needed:

- `~/.local/bin/megariver`
- `~/.local/share/applications/megariver.desktop`, which adds MegaRiver to the app menu under Internet
- `~/.local/share/icons/hicolor/*/apps/megariver.{svg,png}`

The window sets its Wayland app ID to `megariver`, so KDE and GNOME match it to the launcher and show the MegaRiver icon in the taskbar. Run `./install.sh` again after changing the code. `./install.sh --uninstall` removes the files and leaves your settings alone.

## Build and Run Without Installing

```bash
cargo run --release
```

Run the test suite:

```bash
cargo test
```

Live network tests are skipped by default. These fetch the TheSpeedX SOCKS5, SOCKS4 and HTTP lists and probe every proxy against MEGA:

```bash
cargo test --release -- --ignored --nocapture --test-threads=1 live_http live_socks4 fetches_real
```

These resolve a public MEGA folder link, and download its largest file under 40 MB to measure speed:

```bash
MEGA_TEST_LINK='https://mega.nz/folder/...' cargo test --release -- --ignored --nocapture resolves_live_folder
MEGA_TEST_LINK='https://mega.nz/folder/...' MEGA_TEST_OUT=/tmp/mr cargo test --release -- --ignored --nocapture live_download
```

## Screenshots

The SmartProxy page after loading TheSpeedX's public HTTP list, while the proxies are tested against MEGA:

![SmartProxy page with a proxy list loaded](docs/smartproxy.png?v=1)

Appearance settings: light or dark mode, accent colour, row density, corner radius and text size:

![Appearance settings](docs/settings.png?v=1)

## Keyboard Shortcuts

- `Ctrl+N`: Open Add MEGA / MegaCrypter Download dialog
- `Ctrl+U`: Open Upload File dialog
- `Escape`: Close the active dialog or clear focused search

## License

GPL-3.0-or-later, the same license as [MegaBasterd](https://github.com/tonikelope/megabasterd) by tonikelope, which MegaRiver is based on. See [LICENSE](LICENSE).
