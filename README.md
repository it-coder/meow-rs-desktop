# Meow Desktop

基于 [meow-rs](meow-rs/) 内核与 Rust + [GPUI Kit](https://gpui-kit.com) 的跨平台原生桌面代理，支持 macOS（Apple Silicon 与 Intel，可构建 Universal）、Windows 与 Linux（GNOME 系统代理）。
没有 WebView、没有 Electron：界面由原生 GPU 渲染路径绘制，代理数据面完全复用 `meow-rs`。

> 平台验证状态见 [跨平台支持说明](docs/cross-platform.md)：macOS arm64 已完成实机验证，Intel（x86_64）与 Universal 产物在本机完成交叉构建/架构校验；Windows / Linux 已完成核心代码交叉编译检查，尚未在对应系统上做运行时验收。

![Meow Desktop 概览](docs/screenshot-overview.png)

内核常驻、系统代理关闭时（概览仍展示代理组/节点入口与本地端口）：上图。开启系统代理后界面见 [screenshot-proxy-on.png](docs/screenshot-proxy-on.png)。

## 已实现

- **常驻内核**：应用启动后自动拉起随包发布的 `meow` 子进程并保持运行，使用 `127.0.0.1:0` 临时端口、`--secret-file` 随机鉴权、独立数据目录和运行时目录。应用运行期间代理组、节点、规则、日志始终可见可操作；正常退出会清理子进程与临时实例目录。`StartCore/StopCore` 降级为测试/维护动作，不再是主界面开关语义。
- **系统代理开关（跨平台）**：顶部栏与概览页主开关为“开启代理 / 关闭代理”，通过操作系统系统代理（HTTP/HTTPS/SOCKS）控制系统流量是否生效，**不会停止或重启内核**。关闭时恢复开启前的系统代理快照；退出应用也会自动恢复；上次异常退出残留的接管状态会在下次启动时自动恢复。主开关内核异常时才出现“重载内核”。
  - **macOS**：`networksetup` 写入所有启用的网络服务（Wi-Fi、以太网等）的 HTTP/HTTPS/SOCKS 与 bypass；需要管理员权限，直接执行失败时调用系统授权对话框。
  - **Windows**：写入当前用户 WinINET 注册表 `HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings` 的 `ProxyEnable` / `ProxyServer` / `ProxyOverride` 并刷新 WinINET；保留完整原始值快照，不修改 `AutoConfigURL` / `AutoDetect`。
  - **Linux**：通过 `gsettings` 写入 GNOME 桌面代理（`org.gnome.system.proxy` 及 http/https/socks 子 schema），快照并恢复完整原始 GSettings 值；仅支持 GNOME 会话，KDE/XFCE/无 `gsettings` 的环境会给出明确错误并保留本地端口手动代理方式。
- **系统代理安全细节**：写入前快照完整原始状态并以 `0600` 持久化（`system_proxy_state.json`）；bypass 合入 `127.0.0.1`、`localhost`、`*.local` 与私有网段；若检测到已有认证代理则拒绝接管；若用户在开启后手动改过某服务的代理，关闭时不会覆盖用户修改；对 PAC/自动发现有提示。
- **随包地理数据库**：内置 `Country.mmdb`、`GeoLite2-ASN.mmdb` 与 `geosite.dat`（约 21 MB），首次运行时复制到应用自己的内核数据目录；含 `GEOIP` / `GEOSITE` / `IP-ASN` 规则的 Clash 配置无需先访问 GitHub 下载即可启动。已有文件不会被覆盖。
- **概览**：顶部状态徽标显示“系统代理 · 已开启/已关闭/处理中/需要恢复”，hero 标题、说明、主按钮与侧栏展示系统代理状态，内核运行态显示在侧栏状态卡；主按钮控制系统代理是否生效；当前配置/模式、实际代理端口（自动识别 `mixed-port`、`port`(HTTP)、`socks-port`）、上下行速度、活动连接、内核内存与实时流量柱状图。系统代理关闭时仍可看到已加载的配置与端口信息。
- **代理**：代理组列表、节点选择（Selector）、单节点测速、整组延迟测试、当前出口、TCP/UDP 能力与延迟徽标。
- **连接**：实时连接表、TCP/UDP/全部筛选、单条关闭与全部关闭。
- **规则**：只读规则视图、搜索、类型/策略/命中次数展示。
- **日志**：内核 `/logs` WebSocket 实时日志、级别筛选、搜索、暂停/继续、清空显示。
- **配置档案**：标准 Clash / meow YAML 多行粘贴导入或**原生文件选择器导入 `.yml`/`.yaml` 文件**、离线校验、切换当前档案、删除非活动档案、最近一次成功启动的 `last-good` 自动备份与恢复。切换档案时自动重载/重启内核；若系统代理处于开启状态，会先恢复旧代理设置，在新内核就绪后按新配置端口重新开启系统代理（失败时保持关闭，不会留下悬空指向）。使用 `port` + `socks-port` 的 Clash 配置与使用 `mixed-port` 的配置同样支持。
- **macOS 菜单栏托盘（Phase 1）**：应用启动后在菜单栏显示单色猫形模板图标（随系统深浅色自动着色），菜单提供 **显示主窗口**、只读 **内核状态** / **系统代理状态**、与顶部栏一致的 **开启代理 / 关闭代理 / 恢复系统代理** 动作以及 **退出 Meow Desktop**。点击主窗口关闭按钮仅隐藏应用到菜单栏，内核、系统代理和界面状态保持存活；通过菜单栏“显示主窗口”或点击 Dock 图标可重新显示。托盘图标创建失败时自动回退为原来的关窗即退出行为。Windows / Linux 暂未启用托盘。
- **安全默认值**：仅回环 API、随机 secret、日志中的 secret 脱敏、文件 0600/目录 0700；拒绝 `script`、`module`、`mitm`、`tun`、自定义 `listeners`、额外控制端口及外部界面。
- **桌面基础**：单实例锁（同一数据目录第二个实例退出，不启动第二份内核）、Unix SIGINT/SIGTERM 与 Windows Ctrl+C 清理；macOS 关闭主窗口隐藏到菜单栏并保持内核与系统代理，只有托盘“退出 Meow Desktop”等真正退出操作才恢复系统代理并回收内核；Windows / Linux 仍是窗口关闭即退出并清理。通知自动消失（成功/提示 4 秒、警告 8 秒、错误保留至手动关闭）。

## 快速开始

### 环境要求

通用要求：

- Rust 工具链 `1.100.1`（根目录与 `meow-rs` 均已固定；`rustup` 会自动安装/切换）；Windows 可使用 `x86_64-pc-windows-msvc` 或 `-gnu` 工具链，Linux 使用发行版对应的 GNU 工具链。
- `cmake` 与 C++ 编译器：`meow-rs` 的 BoringSSL 依赖。
- 首次构建 `meow-rs` 与 GPUI Kit 依赖需要数分钟；后续为增量构建。

平台差异：

- **macOS 15+**（遵循 GPUI Kit 1.2 的官方要求，已验证 macOS 15.7.1 arm64）：Xcode Command Line Tools；支持 Apple Silicon（arm64）与可运行 macOS 15+ 的 Intel（x86_64）。Intel Mac 上直接运行 `scripts/build-release.sh` 会构建本机 x86_64 包；Apple Silicon 上可用 `MEOW_DESKTOP_MACOS_UNIVERSAL=1 ./scripts/build-release.sh` 构建同时包含 arm64 + x86_64 的 Universal `.app`/zip（需先 `rustup target add` 另一架构）。
- **Windows 10/11 x64**：Visual Studio Build Tools（MSVC C++ 工作负载）或 MinGW-w64；GPUI on Windows 源码构建需要资源编译器（MSVC 下 `rc.exe`，MinGW 下 `windres`）。建议使用 PowerShell 脚本。
- **Linux**：可用的图形会话及 GPUI/GPUI Kit 依赖的 X11/Wayland 开发库（如 `libxkbcommon`、`fontconfig`、Wayland/X11 相关开发包）；系统代理自动切换需要 GNOME 桌面与 `gsettings`（`glib2` 提供）。

### 开发运行

```bash
# 构建 debug sidecar（若尚未构建）并启动 Meow Desktop
./scripts/dev.sh
```

Windows PowerShell：

```powershell
.\scripts\dev.ps1
```

或分步执行：

```bash
(cd meow-rs && cargo build -p meow-app --bin meow)
cargo run -p meow-desktop
```

首次启动会创建一个只监听回环的起始配置（`mixed-port` 自动选一个空闲端口、`rules: [MATCH,DIRECT]`）。内核会自动启动并进入“运行中”；**系统代理默认关闭**，因此不会自动接管系统流量。需要生效时在顶部或概览点击 **开启代理**（macOS 可能需要管理员授权；“系统代理设置”修改在 Windows/Linux 同样会改变当前用户/桌面会话的代理）；关闭时点击 **关闭代理**，内核继续运行。

### macOS 菜单栏托盘

启动后会看到菜单栏里的单色猫形图标：

- **显示主窗口**：取消隐藏并聚焦已有窗口；直接点击 Dock 图标也会恢复窗口。
- **内核 / 系统代理状态**：只读显示运行中、正在启动/停止、启动异常或已停止，以及当前系统代理状态；随主界面状态实时更新。
- **开启代理 / 关闭代理 / 恢复系统代理**：与顶部主按钮语义一致，只切换系统代理，不停止或重启内核；处理中或内核未就绪时菜单项禁用。
- **退出 Meow Desktop**：真正退出应用，先恢复系统代理并停止常驻 `meow` 内核，再回收临时目录。

点击主窗口红色关闭按钮不会退出应用：窗口被隐藏，菜单栏图标保留；从菜单栏或 Dock 重新显示即可继续使用，内核 PID 与系统代理状态保持不变。Windows / Linux 当前不显示托盘图标，关闭窗口仍然退出。

### 发布构建与平台打包

```bash
./scripts/build-release.sh
```

Windows PowerShell：

```powershell
.\scripts\build-release.ps1
```

产物：

- **macOS**：`dist/Meow Desktop.app`（bundle 内含同目录 `meow`、geodata、许可与 `THIRD_PARTY_NOTICES.md`），本机 ad-hoc 签名；按二进制架构生成 `dist/meow-desktop-<version>-macos-arm64.zip`、`-macos-x64.zip` 或 `-macos-universal.zip`。Universal 构建：

  ```bash
  rustup target add x86_64-apple-darwin   # Apple Silicon 上需要额外安装；Intel 上改为 aarch64-apple-darwin
  MEOW_DESKTOP_MACOS_UNIVERSAL=1 ./scripts/build-release.sh
  # 或直接：./scripts/build-macos-universal.sh
  lipo -archs "dist/Meow Desktop.app/Contents/MacOS/meow-desktop"   # 应输出 x86_64 arm64
  ```
- **Linux**：`dist/meow-desktop-<version>-linux-<arch>.tar.gz`（含 `meow-desktop`、`meow`、`geodata/`、`licenses/`、`.desktop` 启动项与 PNG 图标）。
- **Windows**：`dist/meow-desktop-<version>-windows-x64.zip`（含 `meow-desktop.exe`、`meow.exe`、`geodata/`、`licenses/`、通知文件与 PNG 图标）。
- 构建脚本都会将 `meow` 与 `meow-desktop` 放在同一目录，桌面端启动时会自动找到同目录的 sidecar 与 geodata。

对外分发仍需对应平台的代码签名/公证或信誉积累与更新通道；当前脚本产物仅适合本机/开发使用。

## 使用方式

1. 启动应用：内核自动加载当前档案；无需任何点击，代理组/节点已经可见。
2. **配置档案** → 点击 **选择 YAML 文件…** 导入 `dist` 或其他目录下的 `.yml`/`.yaml`，或粘贴 YAML 后点击 **导入到档案库**（也可直接使用起始配置），再点击 **使用此配置**（内核会自动重载）。
3. 在 **代理** 页选择节点、组策略、测速；这些操作在“关闭代理”时也可以进行，开启后立即按当前选择生效。
4. 点击顶部/概览的 **开启代理** 控制系统流量是否经代理：此时写入当前平台的系统代理——`mixed-port` 配置把 HTTP/HTTPS/SOCKS 都指向该端口；分开的 `port` + `socks-port` 配置把 HTTP/HTTPS 指向 `port`、SOCKS 指向 `socks-port`。
5. 点击 **关闭代理** 恢复开启前的系统代理设置；内核不停止，代理组仍可见。手动把软件指向本地端口的用法在“关闭代理”时仍可工作（界面会明确提示系统代理已关闭、本地端口仍在监听）。
6. 在 **连接/日志/规则** 页观察运行情况。命令行等不遵守系统代理的应用需要后续 TUN 模式才能自动接管。

如果配置中的某个监听端口已被其他程序占用，内核仍可能启动控制面；概览会显示黄色“部分代理端口未能监听”警告并列出具体端口。此时不要开启系统代理（会把流量指向未监听的端口），请更换配置端口或关闭占用程序后点击“重载内核”。其他成功监听的端口仍可使用。

如果系统代理开关写入失败（例如管理员授权被拒绝），概览会显示红色“系统代理没有生效 / 需要恢复”提示；解决权限后点击“恢复系统代理/重试”即可。若开启后你用系统设置手动改过代理，应用在关闭时不会覆盖你的修改。

`allow-lan: true` 配置会被允许导入和运行，但运行时概览会用醒目徽标提示“局域网可见”；请确认网络环境可信。

### 环境变量

| 变量 | 用途 |
|---|---|
| `MEOW_DESKTOP_HOME` | 覆盖应用数据目录（适合测试/多档案隔离） |
| `MEOW_DESKTOP_CORE_BIN` | 指定 `meow` sidecar 可执行文件 |
| `MEOW_DESKTOP_SIMULATE_PROXY=1` | **仅 debug 构建**：使用内存模拟系统代理后端做 UI 自动化，不改真实系统配置 |

默认数据目录由平台标准应用数据位置决定（macOS 通常为 `~/Library/Application Support/io.meow.Meow-Desktop`，Windows 为 `%APPDATA%\meow\Meow Desktop\data` 一类目录，Linux 遵循 XDG 数据目录）。首次运行后将生成：

```text
<data>/
├── settings.json
├── desktop.lock                  # 单实例锁
├── system_proxy_state.json       # 仅系统代理开启期间存在：接管前快照（0600），恢复后删除
├── profiles/<uuid>/
│   ├── profile.yaml
│   ├── meta.json
│   └── last-good.yaml            # 成功启动后自动保留
├── core/                         # meow -d：logbook、traffic ledger、缓存
└── runtime/instance-…/           # 仅本次运行：secret 与 kernel.json，退出后删除
```

## 架构

```text
GPUI Kit / GPUI 主线程                后台 Tokio 运行时
页面 / 组件 / Input      ← 事件 ←     DesktopCore actor
      │ 命令 mpsc ───────────────────→  Supervisor（内核常驻） / ApiClient / ProfileStore
      │                                         │ 回环 REST + WebSocket（Bearer）
      │                               ┌─────────▼─────────┐
      │                               │ meow 子进程        │
      │                               │ meow-tunnel / …   │
      │                               └───────────────────┘
      │ 命令 mpsc ───────────────────→  SystemProxyController（接管前快照/恢复）
      │                                         │ 仅在开启时写入、关闭/退出/启动恢复
      │                               ┌─────────▼─────────┐
      │                               │ 系统代理后端        │
      │                               │ macOS/WinINET/GNOME│
      └───────────────────────────────┴───────────────────┘
```

| Crate | 说明 |
|---|---|
| [`meow-desktop-core`](crates/meow-desktop-core/) | 无 GPUI 依赖：档案存储与校验、常驻内核 supervisor、鉴权 REST/WS 客户端、系统代理控制器（快照/恢复/冲突保护）、领域快照、命令/事件通道、实例锁 |
| [`meow-desktop`](crates/meow-desktop/) | GPUI Kit 界面：主题、概览、代理、连接、规则、日志、配置档案页 |
| [`meow-rs`](meow-rs/) | 上游内核检查点（`0.33.3 @ 8dc9bfd5`）；桌面端**不修改**它，仅以子进程集成 |

更完整的设计、阶段与风险见 [实施方案](docs/desktop-plan.md)、[内核常驻与系统代理开关方案](docs/always-on-kernel-plan.md)、[系统代理实现验证](docs/always-on-validation.md)、[跨平台支持说明](docs/cross-platform.md)；Phase 0 实测记录与之前的 Clash 配置修复见 [Phase 0 验证](docs/phase0-validation.md)。
第三方数据/组件许可见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。

## GitHub Actions 发布流程

- **CI**：`.github/workflows/ci.yml` 在 PR / `main` / `feat/**` 上运行 Linux 构建、`fmt`、`clippy -D warnings`、`cargo test --workspace`（含真实 sidecar 集成测试），并做 Core 的 Windows GNU / Intel macOS 交叉检查。
- **Release**：推送 `v*` tag（且必须与根 `Cargo.toml` 版本一致）触发 `.github/workflows/release.yml`，并行构建 macOS Universal、Linux x86_64、Windows x64，生成 `SHA256SUMS.txt` 并用 `GITHUB_TOKEN` 创建 GitHub Release；`workflow_dispatch` 可只构建 artifacts 做演练。
- 版本升级、tag 推送、签名限制（当前 macOS 为 ad-hoc、Windows 未 Authenticode 签名）与首次接入检查清单见 [发布流程文档](docs/release.md)。

## 测试与质量

```bash
# 单元测试（core）
cargo test -p meow-desktop-core --lib

# 真实 sidecar 集成测试：导入/拒绝不安全配置/启动/停止/运行中切换配置/PID 与目录清理
# 需要先构建 meow： (cd meow-rs && cargo build -p meow-app --bin meow)
cargo test -p meow-desktop-core --test sidecar_lifecycle -- --nocapture

# 常驻内核 + 系统代理开关（模拟后端）：关闭/开启不改变内核 PID，代理组始终可见，切换配置重新应用，退出/残留恢复
cargo test -p meow-desktop-core --test proxy_switch -- --nocapture

# 真实 macOS 系统代理后端的可选手工验证（只操作指定未启用网络服务并恢复；不要指向 Wi-Fi）
MEOW_TEST_INACTIVE_SERVICE='Thunderbolt Bridge' \
  cargo test -p meow-desktop-core --lib macos_backend_roundtrip_on_named_inactive_service -- --ignored --nocapture

# 整个 workspace
cargo test --workspace
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings

# 核心 crate 的 Windows / Linux 交叉类型检查（本机 macOS 交叉验证；需先 rustup target add 对应目标）
cargo check -p meow-desktop-core --target x86_64-pc-windows-gnu --all-targets
cargo check -p meow-desktop-core --target x86_64-unknown-linux-gnu --all-targets
cargo check -p meow-desktop-core --target x86_64-apple-darwin --all-targets
```

### 用 GPUI Kit driver 做启动验证

GPUI Kit 自带窗口驱动可从进程内部点击真实按钮并截图，不需要系统“屏幕录制/辅助功能”权限；不抢焦点、不移动系统鼠标。

```bash
cargo build -p meow-desktop --features driver
MEOW_DESKTOP_SIMULATE_PROXY=1 GPUI_KIT_DRIVER=socket:/tmp/meow-desktop.sock \
  MEOW_DESKTOP_HOME=/tmp/meow-desktop-test \
  ./target/debug/meow-desktop &
python3 - <<'PY'
import socket
s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
s.connect('/tmp/meow-desktop.sock')
f = s.makefile('rwb')
for command in ['wait 2500', 'click id:proxy-toggle', 'wait 500', 'screenshot /tmp/meow.png']:
    f.write((command + '\n').encode()); f.flush()
    print(f.readline().decode().strip())
PY
```

`driver` feature 仅用于开发构建，发布时**不要**启用 `driver` 或 `driver-in-release`。`MEOW_DESKTOP_SIMULATE_PROXY` 只在 `debug_assertions` 构建里被识别，release 构建始终使用当前平台真实系统代理后端。

## 当前边界与后续

当前版本有意不包含以下内容：

- **TUN 透明代理、开机自启**：需要独立平台适配/特权 helper 与额外权限评审，后续阶段实现。当前 macOS 关闭主窗口只隐藏到菜单栏；真正退出应用后仍会停止内核并恢复系统代理。
- **不遵守系统代理的应用**：终端工具、部分游戏/客户端不会自动走系统代理；需要后续 TUN 模式。关闭代理后本地 Mixed/HTTP/SOCKS 端口仍在监听，手动配置的软件仍可使用，界面会提示。
- **Linux 桌面差异**：系统代理自动开关只支持 GNOME 的 `gsettings` 会话；KDE/XFCE、无 `gsettings` 或缺少 GNOME schema 的环境会显示明确的“不支持”错误，本地端口和手动代理仍然可用。
- **Windows/Linux 运行时验收**：本需求分支在 macOS 上完成了核心 crate 的 Windows（`x86_64-pc-windows-gnu`）与 Linux（`x86_64-unknown-linux-gnu`）交叉类型检查、解析器单元测试；Windows UI 交叉检查受本机缺少 `windres` 资源编译器限制，Linux/Windows 的完整 GUI、系统代理实际写入与安装包均尚未在对应系统上实机验收，详见 [跨平台支持说明](docs/cross-platform.md)。
- **macOS Intel 运行时验收**：代码与依赖均为架构无关，`meow-rs` 上游 CI 已包含 `x86_64-apple-darwin`；本机（Apple Silicon）已完成 Intel 目标的编译/Universal 合并与 `lipo` 架构校验。由于本机未安装 Rosetta，也没有实体 Intel Mac，Intel slice 的实际运行（GPU 渲染、系统代理写入）仍需在 Intel Mac 上验收，详见 [跨平台支持说明](docs/cross-platform.md)。
- **需要认证的既有系统代理**：为避免丢失凭据，检测到认证代理时会拒绝接管并提示先在系统设置关闭。
- **Surge 脚本、模块、MITM、外部 SIP003 插件、自定义 listeners、额外控制端口**：MVP 导入/启动校验直接拒绝；不会静默执行。
- **订阅管理页与规则编辑 UI**：内核 REST API 已具备，桌面端当前提供档案导入、只读规则视图与 Provider 节点合并展示。
- **真正虚拟化的长列表**：当前为保证可交互使用有界渲染（连接 200 行、规则 300 行、日志 400 行、流量图 44 个采样桶），带筛选/搜索提示；十万级连接/规则的虚拟列表是后续优化。
- **多平台安装包与托盘**：已提供 macOS `.app`、Linux `tar.gz`、Windows `zip` 打包脚本与 macOS 实机产物；macOS 已实现 Phase 1 菜单栏托盘，Windows/Linux 托盘与开机自启尚未实现，Windows/Linux 打包脚本也未在对应系统执行验收。
- **第二实例打开时提升已有窗口**：当前第二实例会给出提示并退出，不启动第二份内核；聚焦已有实例需平台单实例 IPC，后续补充。
- **崩溃后被强杀（SIGKILL）的父进程清理**：正常退出、关闭窗口、SIGINT/SIGTERM、内核崩溃已处理；`kill -9` 桌面进程时操作系统无法运行任何清理代码，可能留下 sidecar；后续可加外部监督/进程组看门狗。

## 安全说明

- 内核 API 始终只绑定 `127.0.0.1` 的临时端口；secret 经权限为 `0600` 的临时文件传入，不出现在命令行参数，也不写入设置。
- 应用日志页可能包含访问域名与内核状态，请勿随意分享截图/日志。核心会用随机 secret 清洗已知 API secret。
- 导入的 YAML 可能含节点密码、UUID、订阅地址；档案与设置文件在 Unix 上以 `0600` 保存、目录以 `0700` 保存；Windows 上依赖当前用户配置目录的 ACL，请妥善保护本机数据目录。
- 不要使用未知来源的订阅/配置；即便脚本/模块被 MVP 拒绝，节点与规则内容仍会被内核解析，订阅下载仍会访问订阅地址。

## License

- 桌面端代码：MIT（与 `meow-rs` 一致）。
- 上游 `meow-rs`：MIT。
- GPUI Kit / GPUI Component 等依赖按各自许可证（Apache-2.0 等）使用。
