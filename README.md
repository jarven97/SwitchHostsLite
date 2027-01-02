<p align="center">
  <img src="assets/icon.png" width="128" alt="SwitchHosts Lite">
</p>

<h1 align="center">SwitchHosts Lite</h1>

<p align="center">
  简体中文 | <a href="README.en.md">English</a>
</p>

<p align="center">
  <a href="https://github.com/jarven97/SwitchHostsLite/actions/workflows/ci.yml"><img src="https://github.com/jarven97/SwitchHostsLite/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://github.com/jarven97/SwitchHostsLite/releases/latest"><img src="https://img.shields.io/github/v/release/jarven97/SwitchHostsLite?sort=semver" alt="Release"></a>
</p>

基于 Rust 与 [gpui](https://www.gpui.rs/) / [gpui-component](https://github.com/longbridge/gpui-component)（通过 `gpui-kit`）构建的轻量原生桌面应用，参考 [SwitchHosts](https://github.com/oldj/SwitchHosts) 设计，不依赖 Electron 或 WebView。支持 macOS、Windows 与 Linux，可按方案开关自动写入系统 hosts，并兼容导入 SwitchHosts 备份。

## 界面预览

<table>
  <tr>
    <td><img src="assets/screenshots/main-light.png" width="100%" alt="浅色主题"></td>
    <td><img src="assets/screenshots/main-dark.png" width="100%" alt="深色主题"></td>
  </tr>
</table>

<details>
<summary>更多界面截图</summary>

![信息面板](assets/screenshots/info-panel.png)

![浏览器方案](assets/screenshots/browser-profiles.png)

![编辑方案](assets/screenshots/edit-sheet.png)

![历史版本](assets/screenshots/history.png)

![回收站](assets/screenshots/trash.png)

![偏好设置](assets/screenshots/preferences.png)

</details>

## 特性

- **轻量原生**：单个原生可执行文件，内存占用与安装包体积远小于 Electron 版，支持 macOS、Windows 与 Linux。
- **多种方案**：支持本地、远程（可配置定时自动刷新）、可嵌套文件夹（默认 / 单选 / 多选）、组合四种类型，支持拖拽排序与编辑后自动应用。
- **浏览器方案**：不修改系统 hosts、无需管理员权限；将选中的规则作为 `--host-resolver-rules` 启动 Chrome / Chromium / Edge，支持独立实例、临时无痕会话与默认会话，支持方案色与自定义图标区分窗口，开关与系统 hosts 相互独立。
- **安全可回溯**：仅维护系统 hosts 末尾的 `SWITCHHOSTS_LITE_CONTENT_*` 区块，原样保留其余内容；删除的方案与配置进入回收站，系统 hosts 写入与浏览器方案变更均保留历史版本。
- **兼容 SwitchHosts**：可导入 SwitchHosts v3 / v4 / v5 及旧版备份，导出为通用 SwitchHosts v4 格式。
- **开箱即用**：语法高亮与行编辑快捷键、系统托盘（关窗常驻托盘并释放窗口内存）与开机启动、单实例唤醒、内置 36 套浅色/深色主题（支持自定义 JSON 主题）、简/繁/英三语，以及应用内更新检查与下载。

## 下载安装

从 [GitHub Releases](https://github.com/jarven97/SwitchHostsLite/releases/latest) 下载对应平台的安装包（附带 `SHA256SUMS.txt` 校验和）：

| 平台 | 文件 |
| --- | --- |
| macOS Apple 芯片 | `SwitchHostsLite-<版本>-macos-aarch64.dmg` 或 `.zip` |
| macOS Intel | `SwitchHostsLite-<版本>-macos-x86_64.dmg` 或 `.zip` |
| Windows x64 | `SwitchHostsLite-<版本>-windows-x86_64-setup.exe` |
| Windows ARM64 | `SwitchHostsLite-<版本>-windows-aarch64-setup.exe` |
| Linux x64 (amd64) | `switchhost-lite_<版本>_linux_amd64.deb` |
| Linux ARM64 (arm64) | `switchhost-lite_<版本>_linux_arm64.deb` |

### macOS

- 要求 macOS 11 及以上；请先将应用移入「应用程序」文件夹再运行。
- 未经过 Apple 公证：首次打开请在「应用程序」中**右键 → 打开**，或执行 `xattr -dr com.apple.quarantine "/Applications/SwitchHosts Lite.app"`。
- 应用内更新仅下载 `.dmg` 到你选择的目录，完成后点击「在 Finder 中显示」，自行挂载并拖入「应用程序」覆盖即可。

### Windows

- 运行 `-setup.exe` 安装（默认安装到 `C:\Program Files\SwitchHostsLite`，支持在「设置 → 应用」中卸载）；应用内更新下载完成后可点击「重启更新」以管理员权限静默安装并重启。
- 安装包未做代码签名，可能触发 SmartScreen（点击「更多信息 → 仍要运行」）或 Defender 误报（可加入排除项或向 [Microsoft 提交文件分析](https://www.microsoft.com/en-us/wdsi/filesubmission)）。

### Linux

- Debian / Ubuntu 系发行版可直接安装 `.deb` 包（自动处理依赖并注册桌面入口）：
  ```sh
  sudo apt install ./switchhost-lite_<版本>_linux_amd64.deb
  ```
  卸载可执行 `sudo apt remove switchhost-lite`；其他发行版可从源码构建。
- 支持 Wayland 与 X11，运行依赖 Vulkan / OpenGL 图形库、`curl` 与 `pkexec`（polkit）。
- 系统托盘通过 D-Bus StatusNotifierItem（`ksni`）实现，无需 GTK3 或 `libappindicator`；在 GNOME 桌面下若未显示托盘图标，需启用 AppIndicator 扩展（如 `gnome-shell-extension-appindicator`）。若当前桌面无托盘宿主，关闭主窗口将直接退出应用。
- 开机启动会在 `~/.config/autostart/switch-hosts-lite.desktop` 写入 XDG 自启动项。
- 应用内更新仅下载 `.deb` 到你选择的目录，完成后在文件管理器中定位该文件，自行通过 `apt` / `dpkg` 安装覆盖即可。

## 使用要点

### 浏览器方案

- **独立实例**：使用专属配置目录启动，登录态在重启后保留，并支持与浏览器双向同步方案名称与颜色。
- **临时会话**：以无痕模式配合临时目录启动，浏览器退出后自动清理临时目录。
- **默认会话**：为日常使用的浏览器添加 hosts 启动参数；启动前需先完全退出该浏览器，否则 Chromium 会忽略参数。

### 与 SwitchHosts 的主要差异

- **新增浏览器方案**：按进程隔离 hosts 规则，无需修改系统 hosts，也不需要管理员权限。
- **聚焦桌面端核心功能**：不提供 HTTP API、Alfred 集成或命令行接口。
- **文件夹开关始终同步子项**：开关文件夹会联动子项（遇到单选模式文件夹时停止向下传递），且受管理区块使用 `SWITCHHOSTS_LITE_CONTENT_*` 标记，不影响其他工具或手动写入的 hosts 内容。

### 权限与数据位置

应用会先尝试直接写入系统 hosts；若无权限，macOS 每次运行只需授权一次密码（后续静默写入），Windows 每次写入弹出 UAC 提示，Linux 通过 `pkexec`（polkit）提权写入，并在写入后自动刷新 DNS（Linux 在使用 `systemd-resolved` 的发行版上通过 `resolvectl flush-caches` 刷新）。给当前用户授予 hosts 文件写权限即可免除弹窗。

| 系统 | 数据目录 |
| --- | --- |
| macOS | `~/Library/Application Support/SwitchHostsLite/` |
| Windows | `%APPDATA%\SwitchHostsLite\` |
| Linux | `~/.config/SwitchHostsLite/`（或 `$XDG_CONFIG_HOME/SwitchHostsLite/`） |

数据目录保存 `data.json`、`history.json`、`settings.json`、`profile-tiles/`、`profile-images/` 与 `themes/`。如需自定义配色，将 gpui-component 格式的 `*.json` 主题文件放入 `themes/` 并重启应用即可（格式可参考 `assets/themes/`）。

## 从源码构建

- 安装 [rustup](https://rustup.rs/)（工具链版本固定在 `rust-toolchain.toml`）。
- **macOS** 需 Xcode Command Line Tools（`xcode-select --install`）；**Windows** 需 Visual Studio Build Tools（含「使用 C++ 的桌面开发」与 Windows SDK）；**Linux**（以 Debian / Ubuntu 为例）需安装开发依赖：
  ```sh
  sudo apt-get install -y pkg-config libfontconfig1-dev libfreetype-dev \
    libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev \
    libxcb1-dev libx11-dev libx11-xcb-dev
  ```

```sh
cargo run                                   # 调试运行
cargo test                                  # 运行单元测试
cargo clippy --all-targets -- -D warnings   # 静态检查
cargo build --release                       # 发布构建
scripts/bundle-macos.sh                     # 打包 macOS .app
scripts/bundle-windows.sh                   # 打包 Windows 目录与安装包
scripts/package-linux-deb.sh                # 打包 Linux .deb 安装包
```

## 致谢与许可

- 功能设计与备份格式参考了 [SwitchHosts](https://github.com/oldj/SwitchHosts)（Apache-2.0）。
- UI 基于 [gpui](https://www.gpui.rs/) 与 [gpui-component](https://github.com/longbridge/gpui-component)（通过 `gpui-kit`），内置配色许可见 [`assets/themes/LICENSE-gpui-component`](assets/themes/LICENSE-gpui-component)。
- 图标来自 [Lucide](https://lucide.dev/)（ISC）。
- 本项目基于 [Apache-2.0 许可证](LICENSE)开源。
