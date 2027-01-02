<p align="center">
  <img src="assets/icon.png" width="128" alt="SwitchHosts Lite">
</p>

<h1 align="center">SwitchHosts Lite</h1>

<p align="center">
  <a href="README.md">简体中文</a> | English
</p>

<p align="center">
  <a href="https://github.com/jarven97/SwitchHostsLite/actions/workflows/ci.yml"><img src="https://github.com/jarven97/SwitchHostsLite/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://github.com/jarven97/SwitchHostsLite/releases/latest"><img src="https://img.shields.io/github/v/release/jarven97/SwitchHostsLite?sort=semver" alt="Release"></a>
</p>

A lightweight native hosts switcher built with Rust and [gpui](https://www.gpui.rs/) / [gpui-component](https://github.com/longbridge/gpui-component) (via `gpui-kit`), inspired by [SwitchHosts](https://github.com/oldj/SwitchHosts) with no Electron or WebView. It runs on macOS, Windows, and Linux, writes toggled hosts entries automatically, and imports SwitchHosts backups.

## Screenshots

<table>
  <tr>
    <td><img src="assets/screenshots/main-light.png" width="100%" alt="Light theme"></td>
    <td><img src="assets/screenshots/main-dark.png" width="100%" alt="Dark theme"></td>
  </tr>
</table>

<details>
<summary>More screenshots</summary>

![Info panel](assets/screenshots/info-panel.png)

![Browser profiles](assets/screenshots/browser-profiles.png)

![Edit sheet](assets/screenshots/edit-sheet.png)

![Version history](assets/screenshots/history.png)

![Trashcan](assets/screenshots/trash.png)

![Preferences](assets/screenshots/preferences.png)

</details>

## Features

- **Lightweight and native**: a single native executable with far lower memory use and bundle size than Electron-based tools, supporting macOS, Windows, and Linux.
- **Flexible entries**: Local, Remote (with scheduled auto-refresh), nested Folders (default / single / multiple choice modes), and Groups, with drag-and-drop reordering and auto-apply on edit.
- **Browser profiles**: apply hosts rules per browser process via `--host-resolver-rules` for Chrome, Chromium, or Edge without modifying system hosts or needing admin rights; supports own profile, temporary incognito session, and default session, with profile colors, custom icons, and independent switches.
- **Safe and reversible**: manages only the `SWITCHHOSTS_LITE_CONTENT_*` block at the end of the system hosts file while leaving everything else intact; includes trashcan recovery and version history.
- **SwitchHosts compatible**: imports SwitchHosts v3 / v4 / v5 and legacy backups, and exports in the SwitchHosts v4 format.
- **Batteries included**: syntax highlighting, line-editing shortcuts, close-to-tray (with full UI memory release), launch at login, single-instance wake-up, 36 bundled light/dark themes (plus custom JSON themes), Simplified/Traditional Chinese & English UI, and in-app update checks.

## Download & Install

Download the package for your platform from [GitHub Releases](https://github.com/jarven97/SwitchHostsLite/releases/latest) (checksums in `SHA256SUMS.txt`):

| Platform | File |
| --- | --- |
| macOS, Apple silicon | `SwitchHostsLite-<version>-macos-aarch64.dmg` or `.zip` |
| macOS, Intel | `SwitchHostsLite-<version>-macos-x86_64.dmg` or `.zip` |
| Windows x64 | `SwitchHostsLite-<version>-windows-x86_64-setup.exe` |
| Windows ARM64 | `SwitchHostsLite-<version>-windows-aarch64-setup.exe` |
| Linux x64 (amd64) | `switchhost-lite_<version>_linux_amd64.deb` |
| Linux ARM64 (arm64) | `switchhost-lite_<version>_linux_arm64.deb` |

### macOS

- Requires macOS 11 or later; move the app to `/Applications` before running it.
- Not notarized by Apple: on first launch, **right-click the app in Applications → Open**, or run `xattr -dr com.apple.quarantine "/Applications/SwitchHosts Lite.app"`.
- The in-app updater downloads the `.dmg` into your chosen folder; click "Show in Finder", mount it, and drag the app into Applications to replace the old copy.

### Windows

- Run `-setup.exe` to install (defaults to `C:\Program Files\SwitchHostsLite`, uninstallable from Settings → Apps); in-app updates can silently install with elevation and restart on click.
- Unsigned binaries may trigger SmartScreen ("More info → Run anyway") or Defender false positives (add an exclusion or submit via [Microsoft file submission](https://www.microsoft.com/en-us/wdsi/filesubmission)).

### Linux

- On Debian/Ubuntu-based distributions, install the `.deb` package directly (installs dependencies and desktop entry automatically):
  ```sh
  sudo apt install ./switchhost-lite_<version>_linux_amd64.deb
  ```
  Uninstall with `sudo apt remove switchhost-lite`. Other distributions can build from source.
- Supports both Wayland and X11; requires Vulkan/OpenGL graphics libraries, `curl`, and `pkexec` (polkit).
- System tray uses the D-Bus StatusNotifierItem (`ksni`) protocol with no GTK3 or `libappindicator` dependency; on GNOME desktops, enable an AppIndicator extension (such as `gnome-shell-extension-appindicator`) if the tray icon is not shown. When no tray host is available, closing the window exits the app cleanly.
- Launch at login writes an XDG autostart entry to `~/.config/autostart/switch-hosts-lite.desktop`.
- The in-app updater downloads the `.deb` package to your chosen folder and reveals it in your file manager for manual installation via `apt` / `dpkg`.

## Usage Notes

### Browser profiles

- **Own profile**: launches with a dedicated profile directory so logins persist across restarts, and syncs profile name and color bidirectionally with the browser.
- **Temporary session**: launches in incognito/InPrivate mode with a temporary directory that is cleaned up after the browser exits.
- **Default session**: passes hosts flags to your everyday browser profile; quit that browser completely before launching, otherwise Chromium ignores the arguments.

### Key differences from SwitchHosts

- **Browser profiles**: isolates hosts rules per launched browser process without touching the system hosts file or requiring administrator rights.
- **Focused desktop scope**: no HTTP API, Alfred workflow, or CLI interface.
- **Folder switches always sync children**: toggling a folder cascades to its children (stopping at single-choice folders), and only the `SWITCHHOSTS_LITE_CONTENT_*` block is managed so manual or third-party hosts entries remain untouched.

### Permissions & Data Location

The app tries writing directly first; if elevated access is needed, macOS prompts once per run, Windows prompts via UAC per write, and Linux elevates via `pkexec` (polkit), flushing DNS automatically afterwards (via `resolvectl flush-caches` on `systemd-resolved` Linux distributions). Granting your user write access to the hosts file avoids prompts altogether.

| System | Data directory |
| --- | --- |
| macOS | `~/Library/Application Support/SwitchHostsLite/` |
| Windows | `%APPDATA%\SwitchHostsLite\` |
| Linux | `~/.config/SwitchHostsLite/` (or `$XDG_CONFIG_HOME/SwitchHostsLite/`) |

This directory stores `data.json`, `history.json`, `settings.json`, `profile-tiles/`, `profile-images/`, and `themes/`. To add custom themes, drop gpui-component `*.json` files into `themes/` and restart the app (see `assets/themes/` for examples).

## Building from Source

- Install [rustup](https://rustup.rs/) (the toolchain version is pinned in `rust-toolchain.toml`).
- **macOS** requires Xcode Command Line Tools (`xcode-select --install`); **Windows** requires Visual Studio Build Tools ("Desktop development with C++" and Windows SDK); **Linux** (Debian/Ubuntu) requires:
  ```sh
  sudo apt-get install -y pkg-config libfontconfig1-dev libfreetype-dev \
    libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev \
    libxcb1-dev libx11-dev libx11-xcb-dev
  ```

```sh
cargo run                                   # debug build & run
cargo test                                  # run unit tests
cargo clippy --all-targets -- -D warnings   # lint checks
cargo build --release                       # release build
scripts/bundle-macos.sh                     # bundle macOS .app
scripts/bundle-windows.sh                   # stage & package Windows installer
scripts/package-linux-deb.sh                # package Linux .deb installer
```

## Credits & License

- Workflow design and backup formats are inspired by [SwitchHosts](https://github.com/oldj/SwitchHosts) (Apache-2.0).
- UI built with [gpui](https://www.gpui.rs/) and [gpui-component](https://github.com/longbridge/gpui-component) (via `gpui-kit`); bundled theme license in [`assets/themes/LICENSE-gpui-component`](assets/themes/LICENSE-gpui-component).
- Icons by [Lucide](https://lucide.dev/) (ISC).
- Open source under the [Apache-2.0 License](LICENSE).
