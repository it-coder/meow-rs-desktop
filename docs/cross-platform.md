# 跨平台支持需求（`feat/cross-platform`）

> 基线：`main @ 2dd0b04`（tag `v0.1.0`）
> 需求分支：`feat/cross-platform`
> 范围：macOS / Windows / Linux 的源码、核心能力与打包脚本跨平台化；macOS Phase 1 菜单栏托盘已加入。不包含新的网络协议、TUN/helper、Windows/Linux 托盘或自启。

## 1. 平台能力矩阵

| 能力 | macOS | Windows | Linux |
|---|---|---|---|
| GPUI Kit 桌面 UI | arm64 已验证；x86_64/Universal 已交叉构建并校验架构，Intel 运行未在本机验收 | GPUI/GPUI Kit 上游支持；本机未实机验收 | GPUI/GPUI Kit 上游支持；本机未实机验收 |
| 常驻 `meow` 内核、档案/节点/规则/连接/日志 | 已验证 | 同一 Rust Core；核心 crate 已通过 Windows 目标交叉检查 | 同一 Rust Core；核心 crate 已通过 Linux 目标交叉检查 |
| 随包 sidecar 解析 | 同目录 `meow` | 同目录 `meow.exe` | 同目录 `meow` |
| 内置 geodata 种子 | `Contents/Resources/geodata` 或同目录 `geodata` | 同目录 `geodata` | 同目录 `geodata` |
| 系统代理后端 | `networksetup`（HTTP/HTTPS/SOCKS + bypass，多网络服务，真实写入/恢复已在 arm64 未启用服务验证；Intel 使用同一后端代码） | WinINET 注册表（`ProxyEnable`/`ProxyServer`/`ProxyOverride`，单用户） | GNOME `gsettings`（`org.gnome.system.proxy` + 子 schema，原始键值快照） |
| 系统代理快照/恢复/手动修改保护/崩溃恢复 | 已验证 | 核心控制器共用；WinINET 解析/构建有跨平台单元测试，真实注册表 I/O 未在 Windows 运行 | 核心控制器共用；GSettings 解析/构建有跨平台单元测试，真实 `gsettings` 未在 Linux 运行 |
| 菜单栏 / 系统托盘 | **Phase 1 已实现并冒烟验证**：`tray-icon 0.27` 原生 `NSStatusItem`、模板图标、动态中文菜单、关窗隐藏、显示主窗口与托盘退出 | 未实现 | 未实现 |
| 退出信号 | SIGINT/SIGTERM | 控制台 Ctrl+C/Ctrl+Break（`tokio::signal::ctrl_c`）+ 窗口关闭 | SIGINT/SIGTERM |
| 窗口关闭 / 真正退出 | 关窗隐藏应用，内核与系统代理保持；托盘“退出”或 Cmd+Q 等真正退出时恢复系统代理并停止内核（已验证关窗→隐藏→显示、托盘退出清理） | 共用 GPUI 关闭钩子：关窗即退出并清理 | 共用 GPUI 关闭钩子：关窗即退出并清理 |
| 文件选择导入 YAML | GPUI `prompt_for_paths` | 同一 GPUI API | 同一 GPUI API |
| 开发启动脚本 | `scripts/dev.sh` | `scripts/dev.ps1` 或 Git Bash `scripts/dev.sh` | `scripts/dev.sh` |
| 发布构建/打包 | `scripts/build-release.sh` → `.app` | `scripts/build-release.ps1` → `.zip` | `scripts/build-release.sh` → `.tar.gz` |

## 2. 核心设计

### 2.1 统一的 `SystemProxyBackend`

`meow-desktop-core/src/system_proxy.rs` 中已有的 `SystemProxyController`（快照、持久化、应用失败回滚、关闭时校验是否被手动修改、退出/启动恢复）保持平台无关；各平台只实现：

```rust
pub trait SystemProxyBackend: Send + Sync {
    fn list_services(&self) -> Result<Vec<String>, String>;
    fn read_service(&self, service: &str) -> Result<ServiceProxySnapshot, String>;
    fn write_service(&self, service: &str, desired: &ServiceProxyDesired) -> Result<(), String>;
    fn restore_service(&self, snapshot: &ServiceProxySnapshot) -> Result<(), String>;
}
```

`ServiceProxySnapshot` 增加可选的 `raw_backend_state`（serde default，向后兼容旧快照），用于保存无法由统一 HTTP/HTTPS/SOCKS 字段表达的原始平台状态：

- **macOS**：仍使用按网络服务的原始字段与 `bypass` 列表恢复；`raw_backend_state = None`。
- **Windows**：保存 `ProxyEnable`、`ProxyServer`、`ProxyOverride` 的原始存在性与字符串（含未知协议条目），恢复时逐值写回/删除；`AutoConfigURL`、`AutoDetect` 不被修改，仅用于提示 PAC/自动发现启用。
- **Linux GNOME**：保存 `gsettings list-recursively` 读到的所有键与原始 GVariant 文本；恢复时先恢复子 schema，再恢复 `mode`，不会残留 `manual`。

### 2.2 Windows WinINET 后端（`cfg(target_os = "windows")`）

- 依赖：`winreg = "0.56"`（仅 Windows 目标）。
- 读取：`HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings`。
- `ProxyServer` 解析（平台无关解析器、处处单测）：
  - 分协议：`http=127.0.0.1:7890;https=127.0.0.1:7890;socks=127.0.0.1:7891`
  - 共享端点：`127.0.0.1:7890`（应用到 HTTP/HTTPS/SOCKS）
  - 支持 IPv6 `[::1]:port` 形式与 `socks4/socks5` 别名。
- 写入：按配置生成上述分协议 `ProxyServer`，`ProxyEnable=1`；`ProxyOverride` 为合并后的 bypass（`;` 分隔）；随后调用 `InternetSetOptionW(INTERNET_OPTION_SETTINGS_CHANGED / INTERNET_OPTION_REFRESH)` 通知 WinINET 立即读取注册表。
- 服务模型：WinINET 是当前用户全局设置，`list_services` 返回一个伪服务 `Windows (WinINET)`，因此控制器对它是一对一快照/恢复。
- 若 `ProxyEnable` 原本不存在，恢复会删除该值；原始 `ProxyServer` 中的未知协议条目（例如 `ftp=`）不会丢失，因为恢复使用原始字符串。

### 2.3 Linux GNOME 后端（`cfg(target_os = "linux")`）

- 依赖：系统 `gsettings`（GLib）与 GNOME 的 `org.gnome.system.proxy` schema；不引入额外 Rust 依赖。
- 读取：对 `org.gnome.system.proxy`、`.http`、`.https`、`.socks` 调用 `gsettings list-recursively`，保存所有 `(schema, key, value)` 原始文本。
- 写入：
  - `org.gnome.system.proxy mode 'manual'`
  - `ignore-hosts` 设为合并后的 bypass
  - `use-same-proxy false`（若该 key 存在）
  - `org.gnome.system.proxy.{http,https,socks}` 的 `host=127.0.0.1`、`port=<映射端口>`；不存在对应端口时清空 host、port=0，并将存在 `enabled` key 的协议设为 false；
  - 仅设置 schema 中实际存在的 key，兼容不同 GNOME 版本的 schema 差异。
- 恢复：按原始快照逐项写回，`mode` 最后恢复。
- 服务模型：GNOME 桌面会话全局设置，服务名 `GNOME Desktop`。
- **仅支持 GNOME**：KDE/XFCE 等其他桌面、无 `gsettings` 或缺少 GNOME schema 时返回明确错误（“当前 Linux 会话没有 GNOME 系统代理 schema…”），不会误写或假装开启；本地端口仍可用于手动代理。后续可各自扩展后端。

### 2.4 默认后端分发

```rust
#[cfg(target_os = "macos")]   -> MacOsSystemProxyBackend
#[cfg(target_os = "windows")] -> WindowsSystemProxyBackend
#[cfg(target_os = "linux")]   -> LinuxGnomeSystemProxyBackend
其他桌面/移动目标              -> UnsupportedSystemProxyBackend（明确报错）
```

`system_proxy_platform_label()` 用于运行时通知/概览文案（macOS / Windows / GNOME），UI 文案不再写死 “macOS 系统代理”。

### 2.5 其他跨平台适配

- `main.rs` 信号监听：Unix 保持 SIGINT/SIGTERM；Windows 使用 `tokio::signal::ctrl_c()`（控制台 Ctrl+C/Ctrl+Break）；非 macOS 或托盘不可用时窗口关闭仍由 GPUI 关闭观察器触发退出与恢复，macOS 托盘可用时关窗改为隐藏，详见 2.8。
- Windows release 构建增加 `#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]`，避免发布版弹出控制台窗口；debug 构建保留终端日志。
- `resolve_core_binary` / `resolve_geodata_dir` 均按可执行文件同目录解析：Windows 为 `meow.exe`，Linux 为 `meow`；geodata 在可执行文件旁 `geodata/` 或 macOS Bundle `../Resources/geodata`、开发时 `assets/geodata`。
- 字体：等宽字体在 macOS/Linux/Windows 分别选用 Menlo / DejaVu Sans Mono / Consolas，其余字体由 GPUI 平台默认系统字体解析。
- 数据目录/单实例锁/原子写/权限逻辑沿用跨平台 `std` + `directories`；Unix 额外设置 0600/0700，Windows 走 ACL 继承。

### 2.6 脚本与打包

| 脚本 | 平台 | 用途 |
|---|---|---|
| `scripts/dev.sh` | macOS / Linux / Git Bash | 构建 debug sidecar 并启动桌面端 |
| `scripts/dev.ps1` | Windows PowerShell | 同上 |
| `scripts/build-release.sh` | macOS / Linux / Git Bash | 构建 release sidecar + 桌面端，复制 geodata/licenses/通知/图标；按 `uname` 调对应打包脚本 |
| `scripts/package-macos.sh` | macOS | 生成 `dist/Meow Desktop.app` 并 ad-hoc 签名 |
| `scripts/package-linux.sh` | Linux | 生成 `dist/meow-desktop-<version>-linux-<arch>.tar.gz`，内含 `.desktop` 启动项（`io.meow.desktop.desktop`）、PNG 图标、二进制、geodata 与许可 |
| `scripts/build-release.ps1` + `scripts/package-windows.ps1` | Windows PowerShell | 构建并生成 `dist/meow-desktop-<version>-windows-x64.zip`（exe、geodata、licenses、通知、PNG 图标） |
| `scripts/fetch-geodata.sh` | 开发机（bash） | 刷新 geodata 资源 |

Linux 启动项 `Exec=meow-desktop` 要求 `meow-desktop` 在 `PATH` 中或从解包目录直接运行（`./meow-desktop`）；`StartupWMClass=io.meow.desktop` 与窗口 `app_id` 一致。Windows/Linux 打包脚本均未在本机（macOS）实际执行过目标平台构建，属于交付到对应 CI/开发机后的验收项。

### 2.7 macOS Intel（x86_64）与 Universal

- **代码层没有 arm64 专属假设**：根工程 `rust-toolchain.toml` 只固定版本 `1.100.1` 不固定架构；`meow-rs` 的上游 CI 构建矩阵本身包含 `x86_64-apple-darwin` 与 `aarch64-apple-darwin`；GPUI Kit / GPUI 0.3 为通用 macOS 依赖；系统代理使用 `networksetup`，无 `aarch64` 汇编或 Apple Silicon 专属 API。
- **在 Intel Mac 上原生构建**：直接运行 `./scripts/build-release.sh`（或 `./scripts/dev.sh`）即用本机 `x86_64-apple-darwin` 生成 Intel 内核、桌面端与 `.app`；`package-macos.sh` 通过 `lipo -archs` 自动生成 `meow-desktop-<version>-macos-x64.zip`。
- **在 Apple Silicon 上原生构建**：现有流程输出 arm64，生成 `-macos-arm64.zip`。
- **Universal（同时包含 arm64 + x86_64）**：

  ```bash
  rustup target add x86_64-apple-darwin   # Intel Mac 上改为 aarch64-apple-darwin
  ./scripts/build-macos-universal.sh
  # 或：MEOW_DESKTOP_MACOS_UNIVERSAL=1 ./scripts/build-release.sh
  ```

  `build-macos-universal.sh` 分别对两个目标构建 `meow` 与 `meow-desktop`，用 `lipo -create` 合并两个二进制（sidecar 与桌面端均须同时含两种架构），随后调用 `package-macos.sh`。`package-macos.sh` 会校验 `meow` 与 `meow-desktop` 的架构集合一致，避免出现“主程序 Universal、sidecar 单架构”的坏包，并输出 `meow-desktop-<version>-macos-universal.zip`。
- **最低系统版本**：GPUI Kit 1.2 官方安装文档要求 macOS 15 or later；Bundle `LSMinimumSystemVersion` 相应为 15.0。因此支持可运行 macOS 15+ 的 Intel Mac 及 Apple Silicon；无法升级到 macOS 15 的较老 Intel 机型不在当前支持范围（如需要支持旧系统需评估旧版 GPUI 或降级依赖并另行测试）。
- **签名**：ad-hoc 签名会同时覆盖 Universal 内的两个架构 slice；正式分发仍需 Developer ID 签名 + 公证与 Universal 二进制。

### 2.8 macOS 菜单栏托盘（Phase 1）

- **实现位置**：`crates/meow-desktop/src/tray.rs`（macOS 专用，通过 `#[cfg(target_os = "macos")]` 接入 `main.rs` / `app.rs`）；依赖仅在 macOS 目标启用：`tray-icon 0.27`（关闭默认 Linux AppIndicator 特性）、`png 0.18`（解码内置模板 PNG）、`objc2 0.6` / `objc2-app-kit 0.3.2`（仅用于取消应用隐藏）。
- **模板图标**：`assets/tray-icon.png` 为 36×36 RGBA 单色猫形模板（18 pt @2x），运行时以 `Icon::from_rgba_with_scale(..., 2.0)` 载入并通过 `with_icon_templated` 标记为 macOS template，系统按深浅色菜单栏自动着色；不依赖彩色应用图标。
- **菜单结构**：

  ```text
  显示主窗口
  ─────────
  内核：运行中 / 正在启动… / 正在停止… / 已停止 / 启动异常     （只读，禁用）
  系统代理：已开启 / 已关闭 / 正在开启… / 正在关闭… / 需要恢复 （只读，禁用）
  开启代理 / 关闭代理 / 恢复系统代理 / 正在开启… / 正在关闭… / 内核加载中… / 内核处理中… / 内核未就绪
  ─────────
  退出 Meow Desktop
  ```

  可点击的代理菜单项启用条件与顶部主按钮一致：仅 `CorePhase::Running` 且 `ProxyPhase::Off` 时发 `EnableProxy`，`Running + On/Error` 时发 `DisableProxy`，其余禁用；菜单状态由 `AppView::apply_event` 收到结构性 `CoreEvent::Snapshot` 后调用 `TrayController::sync` 更新，无额外轮询。
- **事件通路**：`muda::MenuEvent::set_event_handler` 将菜单动作发送到 Tokio 无界通道，`AppView` 的 GPUI foreground task 在主线程消费并执行 `TrayAction::{ShowWindow, ToggleProxy, Quit}`；`ToggleProxy` 在处理时按最新 `AppSnapshot` 解析为 `EnableProxy`/`DisableProxy`，避免陈旧动作。
- **关窗隐藏而不销毁**：托盘安装成功时不再注册旧的 `on_window_closed -> cx.quit()`，改为在 `gpui_kit::open_window` 回调中注册 `window.on_window_should_close(cx, |_, cx| { cx.hide(); false })`；窗口、`AppView`、`DesktopHandle` 与常驻内核保持存活，系统代理状态不变。托盘创建失败时自动回退旧的关窗退出逻辑，避免没有托盘可用时窗口消失后无法恢复。
- **显示主窗口**：`show_main_window` 先调用 `NSApplication::unhide`，再 `cx.activate(true)` 并对现有窗口调用 `activate_window()`；`Application::on_reopen` 复用同一函数，点击 Dock 图标也能恢复隐藏窗口。不会创建第二个 `AppView`/`DesktopHandle`。
- **真正退出**：托盘“退出 Meow Desktop”只调用 `cx.quit()`，因此仍由现有 `on_app_quit` 调用 `DesktopHandle::shutdown_blocking(8s)`，依次恢复系统代理并停止 `meow` sidecar；不绕过清理直接 `std::process::exit`。Dock 仍在（`ActivationPolicy::Regular`），本阶段不做仅菜单栏模式。
- **单测**：`cargo test -p meow-desktop` 增加 4 个测试，覆盖 Core/Proxy 阶段映射、菜单动作启用条件与标签、`MenuId` 路由，以及模板 PNG 尺寸/透明通道/眼睛镂空和 `tray_icon::Icon` 构造。

## 3. 验证记录

### 3.1 已执行并通过

- **macOS 本机单元/集成测试**：`cargo test --workspace`（macOS arm64，Rust 1.100.1）—— **39 个通过、1 个 ignored**（ignored 为 macOS 真实 `networksetup` 未启用服务手工往返测试，之前已单独执行通过）；含新增的 4 个 macOS 托盘单测（状态映射、菜单路由、模板 PNG/Icon），以及 Windows `ProxyServer` 解析、WinINET 快照构建、GNOME GSettings/GVariant 解析与快照构建 4 个跨平台单测。`cargo fmt --all -- --check`、`cargo metadata --locked --offline` 与 `cargo clippy --workspace --all-targets -- -D warnings` 通过。
- **核心 crate Windows 交叉检查**：

```bash
cargo check -p meow-desktop-core --target x86_64-pc-windows-gnu --all-targets
```

通过（零 warning）。验证了 `WindowsSystemProxyBackend`、`winreg` 读写代码、`tokio::signal` 相关 Core 路径及所有 Core 集成测试源码的类型正确性。

- **核心 crate Linux 交叉检查**：

```bash
cargo check -p meow-desktop-core --target x86_64-unknown-linux-gnu --all-targets
```

通过（零 warning）。验证了 `LinuxGnomeSystemProxyBackend` 与 Linux 条件编译路径。

- **macOS 回归**：已有系统代理/常驻内核/UI 测试继续通过；macOS 后端真实读写恢复仅在未启用的 Thunderbolt Bridge 上执行且已恢复（见 `always-on-validation.md`）。
- **macOS 托盘 Phase 1（本机 arm64，debug driver + 模拟系统代理）**：
  - `tray-icon 0.27` 在真实 GPUI/AppKit 主线程创建 `NSStatusItem`；CoreGraphics 窗口列表可见菜单栏项（layer 25、菜单栏区域 on-screen）。
  - 程序调用原生 `performClose:` 关闭主窗口后：`lsappinfo` 显示应用 `Hidden=true`，主窗口不再 on-screen，菜单栏项继续 on-screen；`ShowWindow` 后 `Hidden=false`、主窗口恢复 on-screen。
  - 通过托盘动作通道连续执行两次 `ToggleProxy`：截图 OCR 显示模拟后端先进入“系统代理 · 已开启”，再恢复“系统代理 · 已关闭”（期间内核保持运行）；`Quit` 动作后进程退出码 0、无 sidecar 残留、runtime 目录为空、无残留系统代理快照。
  - driver 的 `quit` 也验证了现有 `cx.quit()` 清理流程。
  - 说明：本机未授予终端辅助功能权限，未用真实鼠标点击菜单栏菜单项；`MenuEvent` 路由映射由单测覆盖，原生关闭/隐藏/显示/代理动作/退出由 driver 与临时调试钩子实机验证，建议在普通使用中人工点一次菜单栏里的“开启/关闭代理”“显示主窗口”“退出 Meow Desktop”确认交互。
- **release 构建与启动冒烟**：`cargo build --release --locked -p meow-desktop` 通过（本机自定义工具链仍只有不影响产物运行的 `rust-objcopy` 可选 strip 警告）；隔离数据目录冷启动 release 二进制后，CoreGraphics 窗口列表显示菜单栏 `NSStatusItem`（layer 25）与主窗口均 on-screen，自动拉起同包解析到的 release `meow` sidecar；`SIGTERM` 后进程退出、无 sidecar/runtime 实例残留、无 `system_proxy_state.json`（未触碰真实系统代理）。
- **Intel macOS 交叉构建与 Universal 产物（本机 Apple Silicon，Rust 1.100.1）**：

  ```text
  cargo check -p meow-desktop-core --target x86_64-apple-darwin --all-targets   # 通过，0 warning
  cargo build --release --locked --target x86_64-apple-darwin -p meow-app --bin meow        # 通过（BoringSSL/quiche 等完整 release）
  cargo build --release --locked --target x86_64-apple-darwin -p meow-desktop               # 通过（GPUI Kit 完整 release）
  lipo -create target/release/meow-desktop target/x86_64-apple-darwin/release/meow-desktop  -> x86_64 + arm64
  lipo -create meow-rs/target/release/meow meow-rs/target/x86_64-apple-darwin/release/meow  -> x86_64 + arm64
  lipo -archs "dist/Meow Desktop.app/Contents/MacOS/meow"          -> x86_64 arm64
  lipo -archs "dist/Meow Desktop.app/Contents/MacOS/meow-desktop"  -> x86_64 arm64
  codesign --verify --deep --strict --arch arm64  "dist/Meow Desktop.app"  -> ok
  codesign --verify --deep --strict --arch x86_64 "dist/Meow Desktop.app"  -> ok
  产物：dist/meow-desktop-0.1.0-macos-universal.zip（约 48 MB）；dist/meow-desktop-0.1.0-macos-arm64.zip（约 29 MB）
  Universal App 在 arm64 主机实机启动：应用存活、自动拉起同包内 arm64 slice 的常驻 meow、退出无残留
  ```

  说明：本机未安装 Rosetta，`arch -x86_64` 返回 `Bad CPU type in executable`，因此 x86_64 slice 只完成了完整构建、lipo 架构校验与 x86_64 代码签名校验，未在本机实际执行；仍建议在一台实体 Intel Mac（macOS 15+）上执行一次启动、代理开关与节点页冒烟。
- **脚本语法**：`bash -n` 校验 `scripts/build-release.sh`、`scripts/package-linux.sh`、`scripts/package-macos.sh`、`scripts/dev.sh`、`scripts/fetch-geodata.sh`。

### 3.2 未在本次环境验证 / 已知限制

- **Windows GUI 交叉检查未能完成**：`cargo check -p meow-desktop --target x86_64-pc-windows-gnu` 在 `gpui 0.3.0` 的 build script 处因本机缺少 `x86_64-w64-mingw32-windres`（GPUI 的 Windows manifest 资源编译工具）失败；这是宿主要求，不是本项目代码错误。需在 Windows 开发机（MSVC 或带 windres 的 MinGW）上完整构建并运行。
- **Linux GUI 交叉检查未执行**：GPUI 的 Linux 后端需要 `x11`/`wayland`、`xkbcommon` 等系统开发库与目标链接器；本机仅为 macOS，没有 Linux 交叉 sysroot。需在 Linux 开发机/CI 上完整构建与运行。
- **Windows 系统代理真实写入**：注册表 I/O 与 `InternetSetOptionW` 刷新需在 Windows 上实测（包括恢复、管理员/受限账户、已有 PAC 设置、UAC 上下文）；当前只验证了平台无关解析与构建和交叉类型检查。
- **Linux GNOME 系统代理真实写入**：`gsettings` 读取/写入/恢复需在 GNOME 会话实机测试；不同 GNOME 版本的 `org.gnome.system.proxy.*` key 集合可能不同，后端已按 schema 实际存在 key 适配，但仍需实机验收。KDE/XFCE 暂不支持自动系统代理。
- **Windows/Linux 打包脚本**未在目标系统执行；Windows 包未做代码签名，Linux 包未做 AppImage/deb/rpm/Flatpak。
- **macOS Intel 运行验收**：本机为 Apple Silicon 且无 Rosetta，Intel slice 的 GPU/Metal 渲染、原生文件选择器、`networksetup` 系统代理实际切换需在实体 Intel Mac 上确认；架构与签名层面已通过上述检查。
- 保留原有平台限制：无 TUN、开机自启；Windows/Linux 暂无托盘；不遵守系统代理的应用（终端等）不会自动被接管；**关闭代理后本地端口仍监听**（方案 A 语义）。
- **macOS 托盘人工验收项**：本阶段保留 Dock 图标（未切换 Accessory）；真实菜单栏鼠标点击、深浅色菜单栏图标观感与“退出后 Dock 图标消失”待人工确认；Intel 架构上的托盘同属编译/架构校验范围，未在实体 Intel Mac 运行。
- Windows/Linux 的 UI 文案、图标（Windows exe 资源图标未嵌入）、文件选择器体验需实机确认。

## 4. 后续建议

1. 在 macOS 上人工确认菜单栏菜单项点击与深浅色模板图标；后续可增加状态变化时更新模板图标/角标、快速切换配置档案子菜单、Accessory 仅菜单栏模式等增强。
2. 在 Windows 与 Linux GNOME CI/开发机执行 `cargo test --workspace`、`scripts/build-release.*` 与真实系统代理开关验收；Windows 增加 MSVC 资源构建与 exe 图标资源，并为 Windows/Linux 设计各自托盘后端。
3. 增加 Windows/Linux 的 GPUI 无头 UI 集成测试与安装包安装/卸载测试。
4. 按需增加 KDE（`kwriteconfig`/`kioslaverc`）等其他桌面系统代理后端。
5. TUN 模式各自需要平台特权 helper：Windows Wintun/WinTun、Linux `/dev/net/tun`+策略路由、macOS NetworkExtension/utun；另行立项与安全评审。
6. 为三个平台加入代码签名/公证/包管理器分发与自动更新通道。
