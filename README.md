<p align="center">
  <img src="assets/megariver-256.png?v=1" width="112" alt="MegaRiver icon">
</p>

<h1 align="center">MegaRiver</h1>

<p align="center">
  A native MEGA client for Linux and Windows, rewritten from
  <a href="https://github.com/tonikelope/megabasterd">MegaBasterd</a> and MegaBasterd2 in Rust
  with <a href="https://github.com/emilk/egui">egui</a>. It downloads, uploads and streams,
  manages your MEGA accounts, and can continue through SmartProxy when the download quota
  runs out, in one binary with no Java or Qt.
</p>

<p align="center">
  <img alt="Rust 1.89+" src="https://emblem.xdan.cc/badge.svg?label=rust&amp;message=1.89%2B&amp;look=connected&amp;labelColor=%233D3D3D&amp;color=%23BE3127&amp;icon=rust">
  <img alt="Platform: Linux and Windows" src="https://emblem.xdan.cc/badge.svg?label=platform&amp;message=Linux%20%7C%20Windows&amp;look=connected&amp;labelColor=%233D3D3D&amp;color=%23BE3127&amp;icon=linux">
  <img alt="License: GPL-3.0-or-later" src="https://emblem.xdan.cc/badge.svg?label=license&amp;message=GPL-3.0-or-later&amp;look=connected&amp;labelColor=%233D3D3D&amp;color=%23BE3127&amp;icon=material-symbols:license">
</p>

<p align="center">
  <img src="docs/screenshot.png?v=3" alt="MegaRiver transfer list with finished, running, paused and queued downloads">
</p>

---

## Features

### Downloads

- MEGA file and folder links, old and new formats, links found anywhere in pasted text, MegaCrypter (with password), DLC, ELC and text files.
- A folder picker that shows the shared folder as a tree, or add whole folders directly.
- Finished blocks are checked and kept, so a download continues after a restart, a crash or a quota wait. Finished files are verified with MEGA's integrity code and never overwrite an existing file.
- Queue control: reorder by drag or menu, hold and start later, pause, reconnect, retry. Speed limit, connections per download, a separate folder for unfinished files.
- Numbered parts (`film.mkv.part1-3`) are joined once all of them are there.
- A watched folder for text files with links, and a clipboard monitor.

### Uploads

- Files, whole folders or public MEGA links (copied by MEGA, nothing is downloaded), with a tree to leave things out.
- Choose the account, or let free space decide across all of them. Large files can be split over several accounts.
- Unfinished uploads continue where they stopped. Thumbnails and previews for photos and videos, resolution and HDR badges, optional technical details as a TXT, optional public links, optional deletion of the originals.

### Accounts

- Add any number of accounts, with two-factor codes. Import MegaDoctor profiles and MegaBasterd2 account backups (`.mb2accounts`), and export the same format.
- Browse each drive and create folders, rename, move, copy between accounts, delete, and create or remove public links.
- Check all accounts, search every drive by name or public link, show the recovery key, read Mail.tm mailboxes.

### SmartProxy and general proxy

- HTTP, HTTPS, SOCKS4, SOCKS4a and SOCKS5 proxies, typed in, from a file or from lists on the web that refresh themselves.
- Tests that really download from MEGA (when you have an account), a ranking by reliability and speed, and separate waits for quota, errors and refused logins.
- A general proxy for the parts of the app you choose: downloads, uploads, accounts, streaming or everything.

### Everything else

- **Streaming:** plays MEGA videos in mpv, VLC or any other player, including videos stored in parts.
- **History:** how every transfer, split and join ended, with links and retry.
- **Automation:** run a command or call a web address when the quota is reached or work finishes.
- **Security:** accounts, sessions, queue and history are encrypted on disk. The key is kept in the system keyring (Credential Manager on Windows), in a private file, or behind a master password.
- **Desktop:** tray icon, notifications, encrypted settings backup, a debug log without names or links.
- **Appearance:** light and dark themes, six accent colors or your own, row density, corner radius and text size.
- **Right-click menus** on transfers, accounts, files and every text field (Cut, Copy, Paste, Select All).

`ffmpeg` and `ffprobe` are used for video badges and previews if they are installed. On Windows, put `ffmpeg.exe` and `ffprobe.exe` next to `megariver.exe` or in a folder on your `PATH`.

### Coming from MegaRiver 0.2 or MegaBasterd2

Settings from 0.2 are carried over at the first start. Accounts from MegaBasterd2 can be imported from its account backup, but its full settings backup (`.mb2backup`) cannot be read. MegaRiver is in English only.

## Download

Both builds are on the [Releases](https://github.com/AquaDanCookie/MegaRiver/releases) page.

### Linux

Grab `MegaRiver-v<version>-x86_64-linux.tar.gz`, then:

```bash
tar xzf MegaRiver-v*-x86_64-linux.tar.gz
cd MegaRiver-v*-x86_64-linux
./install.sh
```

The prebuilt binary is for 64-bit Linux with glibc 2.35 or newer: Ubuntu 22.04+, Debian 12+, Fedora 36+, Arch, CachyOS and similar. On older systems, build from source instead.

### Windows

1. Grab `MegaRiver-v<version>-x86_64-windows.zip`.
2. Right-click it, choose **Extract All**, and open the extracted folder.
3. Double-click `megariver.exe`.

It needs 64-bit Windows 10 or 11 and a graphics driver with OpenGL 2.0 or newer. There is no installer: keep the folder anywhere you like, and right-click `megariver.exe` to pin it to Start.

The program is not signed, so SmartScreen may warn at the first start. Choose **More info**, then **Run anyway**.

Finished downloads are marked as coming from the internet, so Windows can warn before you open a downloaded program. Drives formatted as FAT32 or exFAT cannot keep that mark.

Settings, saved accounts and the queue are in `%APPDATA%\megariver`. To remove MegaRiver, delete its folder and, if you want, that one.

## Install From Source

Needs a Rust toolchain ([rustup.rs](https://rustup.rs)). On Linux:

```bash
./install.sh
```

This builds a release binary and installs it for your user only, with no root needed:

- `~/.local/bin/megariver`
- `~/.local/share/applications/megariver.desktop`, which adds MegaRiver to the app menu under Internet
- `~/.local/share/icons/hicolor/*/apps/megariver.{svg,png}`

The window sets its Wayland app ID to `megariver`, so KDE and GNOME match it to the launcher and show the MegaRiver icon in the taskbar. Run `./install.sh` again after changing the code. `./install.sh --uninstall` removes the files and leaves your settings alone.

On Windows, Rust also needs the C++ build tools that its installer offers. This builds `target\release\megariver.exe`, which runs on its own:

```powershell
cargo build --release
```

## Build and Run Without Installing

```bash
cargo run --release
```

Run the test suite:

```bash
cargo test
```

Live network tests are skipped by default. These resolve a public MEGA folder link, and download its largest file under 40 MB to measure speed:

```bash
MEGA_TEST_LINK='https://mega.nz/folder/...' cargo test --release -- --ignored --nocapture resolves_live_folder
MEGA_TEST_LINK='https://mega.nz/folder/...' MEGA_TEST_OUT=/tmp/mr cargo test --release -- --ignored --nocapture live_download
```

This one signs in to an account of yours, uploads a small file, checks it and deletes it again:

```bash
MEGA_TEST_EMAIL='...' MEGA_TEST_PASSWORD='...' cargo test --release -- --ignored --nocapture live_upload_round_trip
```

This one opens a Mail.tm mailbox of yours and reads its messages:

```bash
MAIL_TEST_ADDRESS='...' MAIL_TEST_PASSWORD='...' cargo test --release -- --ignored --nocapture live_mailbox
```

The normal test run clicks every button in the app against a local stand-in for MEGA. It takes a minute or two and needs `ffmpeg`. GitHub runs it on Linux and Windows for every change.

This one saves a picture of every page with example data, in both themes. It needs a display, and a virtual one works:

```bash
PICTURES=/tmp/pictures xvfb-run -s "-screen 0 1920x1200x24" cargo test --release -- --ignored take_pictures
```

## Screenshots

The pictures show example data.

The Accounts page with one drive open:

![Accounts page showing the files of a test account](docs/accounts.png?v=2)

The SmartProxy page:

![SmartProxy page with three example proxies](docs/smartproxy.png?v=3)

Appearance settings: light or dark mode, accent color, row density, corner radius and text size:

![Appearance settings](docs/settings.png?v=3)

## Known Limitations

- Signing in, uploading and managing drives are tested against a local stand-in for MEGA, not yet with an account on the real service. Try a small file first, and keep the originals until you have checked the upload. Downloading a public file from MEGA is tested.
- The Windows version has only been run in GitHub's Windows runner so far: the test suite, plus starting the program, hiding it in the tray and quitting.
- On Windows, a virtual machine or remote desktop without OpenGL 2.0 cannot show the window. MegaRiver says so and ends.
- The setting for folders that a group can read exists only on Linux. On Windows, unfinished downloads have the same access rules as the folder they are saved in.
- Mail.tm mailboxes only work while Mail.tm offers email domains. Its list was empty in late December 2026.

## Keyboard Shortcuts

- `Ctrl+N` or `Ctrl+L`: New Download
- `Ctrl+U`: New Upload
- `Ctrl+F`: Filter the accounts
- `Ctrl` with `+`, `-` or `0`: Zoom
- `Escape`: Close the open dialog

## License

GPL-3.0-or-later, the same license as [MegaBasterd](https://github.com/tonikelope/megabasterd) by tonikelope, which MegaRiver is based on. See [LICENSE](LICENSE).

The app includes the [Ubuntu](https://design.ubuntu.com/font) fonts (Ubuntu Font Licence 1.0) and icons from Google's [Material Icons](https://github.com/google/material-design-icons) (Apache License 2.0). Their licenses are in [assets/fonts](assets/fonts).
