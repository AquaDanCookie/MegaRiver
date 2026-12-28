# Changelog

## [0.5.1] (2026-12-28)

### Added

- On Windows, finished downloads are marked as coming from the internet, like files from a browser. Windows can then warn you before you open a downloaded program. A file joined from downloaded parts is marked too. The MEGA link is not stored in the mark.

## [0.5.0] (2026-12-28)

### Added

- MegaRiver runs on Windows 10 and 11 (64-bit). It is one program, `megariver.exe`, with nothing to install.
- On Windows, the tray icon, notifications, private browser windows and the search for mpv and VLC use what Windows offers. The key for saved accounts can be kept in Windows Credential Manager.
- Names from MEGA that Windows does not allow, such as `CON`, `what?.txt` or `setup.exe:hidden`, are changed when a file is saved on Windows.
- A settings backup made on Linux can be restored on Windows, and the other way round. Folders that do not exist on the new system are replaced by the ones in use there.

### Changed

- Downloads on the Releases page have new names: `MegaRiver-v0.5.0-x86_64-linux.tar.gz` and `MegaRiver-v0.5.0-x86_64-windows.zip`. The separate `.sha256` files are gone, because GitHub shows the SHA-256 of every file.

## [0.4.0] (2026-12-28)

### Added

- Right-click menus with Cut, Copy, Paste and Select All in every text field, and Copy and Paste in number boxes. Hidden passwords can be pasted but not copied.

### Changed

- All text is larger, and Ubuntu Regular and Medium replace the thin font. The text size setting now changes all text. A size below 1.00x goes back to 1.00x once.
- Solid icons replace the thin-line ones.
- Cards, buttons and fields are told apart by their color instead of outlines.
- Dialogs, the Appearance settings, the details panel, the sidebar and the transfer cards are tidier. Running transfers always show their full speed and remaining time.

### Fixed

- Uploading a file in parts with "delete the original" turned on kept the original.
- The saved queue could be replaced by an empty one while the vault was being unlocked.

## [0.3.0] (2026-12-27)

### Added

- MEGA accounts with two-factor codes: browse each drive, create folders, rename, move, copy between accounts, delete, and create or remove public links. Imports MegaDoctor profiles and MegaBasterd2 account backups.
- Uploads of files, whole folders and public MEGA links, with a choice of account or automatic placement by free space, split files, and unfinished uploads that continue.
- Downloads continue after a restart, a crash or a quota wait. Finished files are checked with MEGA's integrity code and never replace an existing file.
- HTTPS and SOCKS4a proxies, proxy lists that refresh themselves, a ranking by reliability and speed, and a separate general proxy.
- A history of every transfer with retry, and commands or web addresses that run when the quota is reached or work finishes.
- Encrypted storage for accounts, sessions, queue and history.
- Reordering by drag, a watched folder, joining of numbered parts, a tray icon, notifications and an encrypted settings backup.

### Fixed

- Uploads were marked Completed in 0.2.0 although the file never appeared in the MEGA drive.

## [0.2.0] (2026-12-19)

### Added

- First public release: a Rust rewrite of MegaBasterd in a single program, without Java.
- Downloads of MEGA files and folders with several connections per file, and a folder picker that keeps the folder structure.
- A queue that can be reordered and survives a restart.
- SmartProxy, which tests proxies against MEGA and switches to one when the download quota is reached.
- MegaCrypter, DLC and ELC links, streaming to VLC or mpv, uploads, splitting and joining files, and a clipboard monitor.
- Dark and light themes, accent colors, density and corner styles.
