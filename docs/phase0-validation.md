# Phase 0 可行性验证记录

> 验证日期：2026-12-29
> 结论：**G0 通过，可进入并已进入 Phase 1/2 实现。**
>
> 后续更新：本文第 6 节记录的是“内核由主按钮启停”的旧一轮修复；之后已按用户确认的方案 A 改为“内核自动常驻、主开关控制 macOS 系统代理”，最新实现与验证见 [always-on-validation.md](always-on-validation.md)。

## 1. 环境与基线

| 项目 | 实测值 |
|---|---|
| 系统 | macOS 15.7.1（Build 24G231），arm64 |
| 内核 | `meow-rs 0.33.3`，`main @ 8dc9bfd5` |
| 桌面 UI | `gpui-kit 1.2.0`（默认官方 GPUI 0.3.0 后端），Apache-2.0 |
| 初始 Rust | 系统默认 stable `rustc 1.95.0`、`cargo 1.95.0` |
| 最终 Rust | `rustc 1.100.1 (20ddd0171 2026-11-25)`、`cargo 1.100.1`，与 `meow-rs/rust-toolchain.toml` 一致 |
| 原生工具 | cmake 4.0.2、Apple clang 17.0.0、Xcode Command Line Tools、iconutil/codesign/sips 可用 |

说明：验证沙箱不允许写用户目录 `~/.rustup` / `~/.cargo`，因此本次把 Rust 1.100.1 与 Cargo 缓存放在工作区本地 `.rustup/`、`.cargo-home/`（均在 `.gitignore` 中）；根工程已固定 `channel = "1.100.1"`，普通开发机直接 `rustup` 即可自动准备。

## 2. 发现与修正

1. **`gpui-macros 0.3.0` 要求高于 Rust 1.95**
   首次用 1.95.0 编译出现 `E0658: unstable library feature trim_prefix_suffix`（`gpui-macros/src/derive_inspector_reflection.rs`）。切到 `meow-rs` 固定的 **Rust 1.100.1** 后 `gpui-kit` 完整编译通过。
2. **Cargo 源与沙箱写入**
   用户级 Cargo 配置使用 USTC 镜像；验证期改用工作区本地 `CARGO_HOME` 后依赖可下载/解包。静态 Rust 官方下载源在该环境不稳定，Rust 1.100.1 通过 USTC rust-static 镜像安装到本地 `RUSTUP_HOME`。
3. **`gpu-kit` 名称**
   crates.io 无可用 `gpu-kit`；确认方案按 Longbridge `gpui-kit` 实施（版本 `=1.2.0`）。

## 3. G0 验证项与结果

### 3.1 最小 GPUI Kit 窗口

- 最小探针程序编出 130 MB debug 二进制。
- 启动后持续运行 4 秒，进程存活（`GPUI_PROBE_ALIVE`），无 stderr。

### 3.2 真实 `meow` sidecar 控制面

使用独立临时目录、临时端口和随机 secret 文件：

```text
MEOW_READY pid=44325 controller=127.0.0.1:55488 mixed=55486 http=55487
/version            -> {"version":"v0.33.3","meta":true}
/configs            -> {'mode': 'rule', 'mixed-port': 55486, 'allow-lan': False, 'log-level': 'info'}
/proxies            -> PASS-RULE/PassRule, PASS/Pass, REJECT/Reject, COMPATIBLE/Compatible,
                       REJECT-DROP/RejectDrop, DIRECT/Direct, GLOBAL/Selector
/providers/proxies  -> []
DIRECT_HTTP_STATUS  -> 200（经 Mixed 端口 DIRECT 访问本地 HTTP 服务）
连接统计            -> total_up=106, total_down=196, live=0（请求结束后）
关闭 SIGTERM        -> MEOW_STOPPED_CLEANLY, controller_files_after_stop=0
```

确认：`--ext-ctl 127.0.0.1:0` 会发布实际临时端口；`--secret-file` 生效；独立 `-d`、`MEOW_RUNTIME_DIR` 不触碰用户已有配置；内核可被干净停止并移除 controller 文件。

### 3.3 Desktop Core 生命周期（真实 sidecar，自动化测试）

测试文件：`crates/meow-desktop-core/tests/sidecar_lifecycle.rs`。

执行：

```bash
cargo test -p meow-desktop-core --test sidecar_lifecycle -- --nocapture
```

最近一次实测结果（耗时约 1.2 秒，不含首次构建）：

```text
running 1 test
cycle 0: sidecar pid 55035 ready on mixed-port 58621
cycle 1: sidecar pid 55045 ready on mixed-port 58621
test starts_reports_and_stops_real_sidecar_twice ... ok
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out
```

覆盖：

- 首启创建安全起始档案；`StartCore` 后等待真实 `/version` 就绪、加载配置/代理/规则；
- 导入含 `script` 的 YAML 被拒绝（错误通知“导入失败”，档案数不变）；
- 导入 `mode: global` + 不同 `mixed-port` 的合法档案；激活后启动，内核 `/configs` 实测收到该端口与 global 模式；
- 运行中切换回默认档案：旧 PID 已消失、新 PID 启动并运行 `mode: rule`；
- 停止后 PID 不存在、配置/代理/规则数据清空、runtime 实例目录为空；
- `Shutdown` 确认清理后退出。

### 3.4 真实桌面应用（GPUI Kit driver）

构建命令：

```bash
cargo build -p meow-desktop --features driver
GPUI_KIT_DRIVER=socket:/tmp/meow-desktop-driver.sock \
MEOW_DESKTOP_HOME=/tmp/meow-desktop-ui4 \
./target/debug/meow-desktop
```

实测流程与结果：

| 操作 | 结果 |
|---|---|
| 窗口打开 | driver `windows` 返回 `Meow Desktop`，1280×841，缩放 2.0；截图 2560×1682 |
| 点击 `power-toggle` | 真实 `meow` 子进程启动；按钮变为“停止代理”；概览显示 `运行中`、Mixed 端口；出现“已启动”通知 |
| 5.5 秒后等待自动关闭 | `find role:button label:关闭通知` 返回 0，成功通知已自动消失 |
| 切换 `mode-global` | 内核配置变为 global；通知“模式已切换 / 当前模式：全局”；可切回规则模式 |
| 代理页 | `GLOBAL` Selector 显示 2 个节点（DIRECT/REJECT）、当前节点高亮；节点行可被 driver 按 id 定位；整组测速按钮存在 |
| 本地慢响应经 Mixed 请求 | 连接页出现 1 条活动连接，显示 HTTP 目标、规则、上下行与“关闭”按钮；点击“关闭”后活动数变 0、curl 提前断开（符合预期） |
| 规则页 | 显示 1 条 MATCH → DIRECT 规则与命中统计；搜索输入可交互 |
| 日志页 | 展示内核启动日志与 `/logs` 实时日志；输入 `listener` 搜索、点击“警告+”筛选均生效 |
| 配置档案页 | 输入名称、清空多行 Textarea、输入多行 YAML 后点击“导入到档案库”，磁盘出现 `mixed-port: 18099`、`mode: global` 的新档案；随后“使用此配置”激活并启动，内核实测 `mode=global, mixed-port=18099` |
| 运行中切换档案 | PID 从 51722 变为 51810，内核以新档案端口/规则模式重新就绪 |
| 经 UI 启动内核直接访问本地服务 | `DIRECT_HTTP_STATUS=200 body=hello through meow desktop` |
| 最小窗口 1080×720 | 代理页整组测速按钮、概览启停按钮、档案页导入按钮均 `visible: true`（在窗口内可操作） |
| driver `quit`（内核运行中） | 应用退出；无残留 `meow` 进程；`runtime/` 无实例目录 |
| 同数据目录第二次启动 | 输出“Meow Desktop 已经在运行（同一数据目录只允许一个实例）”，正常退出；sidecar 仍只有 1 个 |

**验证方式说明**：开发环境未授予 CUA 辅助功能/屏幕录制权限，因此视觉检查通过 GPUI Kit 进程内 driver 截图 + tesseract OCR 文本提取 + driver 元素边界进行检查；没有进行人类目视审美验收。截图文件已在验证中生成，最终概览截图作为 `docs/screenshot-overview.png` 留存。

## 4. 自动测试汇总

- `cargo test -p meow-desktop-core --lib`：11 个单元测试通过（配置解析、危险配置拒绝、档案往返/恢复、实例锁、日志 secret 脱敏等）。
- `cargo test -p meow-desktop --bin meow-desktop`：7 个界面/导入单元测试通过（字节/速率、时间戳、规则/阶段标签、单行截断、HTTP/SOCKS 拆分端口、YAML 文件读取与 BOM、非法扩展名拒绝）。
- `cargo test -p meow-desktop-core --test sidecar_lifecycle -- --nocapture`：通过。
- `cargo test -p meow-desktop-core --test clash_profile -- --nocapture`：通过（拆分端口 + `select` 组 + GEOSITE/GEOIP 的真实 Clash 形状配置）。
- `cargo test -p meow-desktop-core --test port_conflict -- --nocapture`：通过（占用端口启动时在概览中给出可见警告）。
- 修复后 `cargo test --workspace` 共 **22 个测试通过**（7 个界面/导入 + 11 个 core 单元 + 4 个真实 sidecar 集成测试），`cargo clippy --workspace --all-targets -- -D warnings` 通过。
- `cargo clippy --workspace --all-targets -- -D warnings`：通过。
- `cargo fmt --all -- --check`：通过。

### 发布构建与 App bundle 实测

```text
meow-rs target/release/meow          27 MB，耗时约 18 分钟（与桌面 release 并行构建、机器负载较高）
target/release/meow-desktop          26 MB，耗时约 16 分钟
dist/meow-desktop、dist/meow          Mach-O 64-bit arm64
dist/Meow Desktop.app                 CFBundleIdentifier io.meow.desktop；含 AppIcon.icns
plutil -lint Info.plist               OK
codesign --verify --deep --strict     通过（本机 ad-hoc 签名）
```

构建时出现 `rust-objcopy` 缺 `libLLVM.dylib` 导致的“stripping debug info failed”警告；这是本地精简工具链缺少动态库导致的可选 strip 警告，不阻断编译，产物仍可用。之后已重新增量构建桌面 release 以纳入最终格式化后的源码。

实测产物：

- 直接运行 release App 可执行文件：进程存活，5 秒内正常创建 `desktop.lock`、`settings.json`、起始档案；`SIGTERM` 后正常退出。
- 用 `scripts/package-macos.sh` 打进 bundle 的 debug 版（含 driver）通过 driver 启动内核：在 bundle 内自动解析到同目录的 `meow`，点击启停按钮生效，`quit` 后无残留 sidecar、无残留 runtime 实例目录。
- release 版 `dist/meow` 单独用临时目录/随机端口启动：`/version` 返回 `v0.33.3`，经 Mixed 端口访问本地 HTTP 服务返回 `REL_DIRECT_HTTP_STATUS=200`，`SIGTERM` 干净退出。

说明：没有对 release App 做再次的点按 UI 全流程自动化（`driver` feature 按设计只用于开发构建）；release 版的冷启动、sidecar 数据面与签名包结构已验证，UI 交互回归在 debug + driver 构建上完成。

## 6. 测试反馈修复记录（导入 Clash 配置后代理页为空 / 找不到启停入口）

### 6.1 复现与根因

用户导入的真实 Clash 配置（`dist/19cff3e8383.yaml`，SHA-256 `0a880ada682e…`，与本地应用数据中已导入的 `profile.yaml` 内容一致）关键结构：

```yaml
port: 7890
socks-port: 7891
mode: Rule
...
proxy-groups:
  - name: "🔰 手动选择"
    type: select        # Clash 小写组类型；内核 API 返回 Selector
...
rules:
  - GEOSITE,...
  - GEOIP,...
```

本地应用数据中确实已保存该档案（`profile.yaml` 约 135 KB、4218 行、147 个节点、11 个组、1030 条规则），但当时 `core/` 与 `runtime/` 为空，内核未运行。逐一核对后确认：

1. **只展示 `mixed-port`**：旧版概览只读 `config.mixed_port`；该配置使用分拆的 `port`(HTTP 7890) 与 `socks-port`(SOCKS 7891)，`mixed-port` 为 0，导致概览显示“Mixed · 启动后显示”，用户看不到任何可用代理端口。
2. **缺少地理数据库导致启动被 25 秒超时终止**：规则含 `GEOSITE`、`GEOIP`，kernel 启动时要下载 `geosite.dat`/`country.mmdb`（当时源码路径默认访问 GitHub release）。所在网络下载 4.4 MB `geosite.dat` 速度约 50 KB/s 并更早发生超时，旧 supervisor 在 25 秒时直接 kill，导致内核从未 Running，代理页自然没有组/节点；旧 UI 的“启动代理”只在概览 hero 和 topbar 没有全局按钮，代理页空状态只有文字，用户找不到如何重试/启停。
3. **启动阻塞无法取消**：旧实现 `start_core` 在 actor 中直接 `await launch_process` 最长 25 秒，期间 UI 请求的停止命令无法处理，按钮显示“请稍候”。
4. **端口占用提示不足**：如果 7890 被占用，kernel 会记录 listener bind 失败但仍可能启动 controller；旧 UI 只会显示 Running 与“HTTP 7890”，不会告知该端口实际未监听。

### 6.2 修复内容

- **随包 geodata**：将 MetaCubeX `meta-rules-dat` 的 `Country.mmdb`、`GeoLite2-ASN.mmdb`、`geosite.dat` 放入 `assets/geodata/`，构建时复制到 `dist/geodata` 与 App bundle 的 `Contents/Resources/geodata`；Core 首次运行且目标缺失时复制到 `<data>/core/`，不覆盖已有用户数据库。GPL-3.0 许可与来源记录在 `assets/geodata/README.md`、`assets/licenses/` 与 `THIRD_PARTY_NOTICES.md`。
- **拆分端口展示**：新增 `format::proxy_endpoints`，概览按实际配置显示 `Mixed` / `HTTP` / `SOCKS` 徽标，不再假定存在 `mixed-port`。
- **所有页面可见的启停**：顶栏新增 `global-power-toggle`（启动代理 / 停止代理 / 取消启动）；概览 hero 与代理页空状态也有启动入口。`Starting` 状态按钮可直接取消。
- **可取消、异步的启动**：重构 supervisor：`StartCore` 不阻塞 actor，launch 在独立 task 中执行并支持取消；`StopCore` 在启动阶段变为取消，`Shutdown` 等待 launch 收尾并回收子进程；启动上限延长到 180 秒（UI 可随时取消，不必等超时）。
- **端口绑定警告**：启动后从内核 stdout 中提取 `listener '…' failed` 行，存入 `AppSnapshot.startup_warnings`；概览显示黄色警告卡片，通知中心同时给出 8 秒提示与解决建议（更换端口或关闭占用端口的程序）。
- **原生文件导入**：配置档案页新增“选择 YAML 文件…”按钮，调用 GPUI `prompt_for_paths` 原生文件选择器；读取 `.yml`/`.yaml`（支持 UTF-8 BOM、≤5 MB、非空校验），文件名作为配置名并直接交给 Core 校验导入。原有多行粘贴导入保留。

### 6.3 修复后实测（真实用户配置副本 + 隔离数据目录）

- Core 启动时已把三份 geodata 种子文件写入 `<data>/core/`；真实用户的 `dist/19cff3e8383.yaml` 配置启动成功耗时远小于 2.5 秒；`/configs` 返回 `{mode: rule, mixed-port: 0, port: 7890, socks-port: 7891}`。
- driver 操作修复后的 UI：
  - 顶部 `global-power-toggle` 初始为“启动代理”；点击后变为“停止代理”，再次点击可停止。
  - **代理页**：真实配置载入后显示 12 个代理组（含 `🔰 手动选择`、`🐟 漏网之鱼`、`GLOBAL` 等），当前 `🔰 手动选择` 组可见 14 个节点选择项与 14 个测速按钮，整组测速按钮存在；用户报告的“代理没有看到配置项”不再复现。
  - 在 `Starting` 阶段（用延迟 `exec` 的 sidecar 包装脚本模拟慢启动），顶栏按钮显示“取消启动”，点击后 1.2 秒内恢复为“启动代理”，runtime 目录无残留，也没有后续 meow 进程启动。
  - 配置档案页存在 `profiles-pick-file` 按钮；文件导入的读取/BOM/扩展名逻辑有单元测试覆盖。
  - 占用 7890 的端口冲突回归测试通过：内核保持运行但 `startup_warnings` 包含 `listener 'http' … failed`，概览会显示警告而不是静默成功。
- 重新构建 release 桌面端并打包：`dist/Meow Desktop.app` 约 73 MB（含 `Contents/Resources/geodata` 20 MB 与 license），`codesign --verify --deep --strict` 通过；冷启动 release App 后三份 geodata 已正确种子到隔离数据目录的 `core/`。

### 6.4 给本次测试环境的操作建议

1. 退出正在运行的旧版 Meow Desktop（避免旧文件继续驻留）。
2. 重新打开 `dist/Meow Desktop.app`（或直接运行 `dist/meow-desktop`）。
3. 首次启动新版本会把 geodata 种子到 `~/Library/Application Support/io.meow.Meow-Desktop/core/`；已导入的配置会保留。
4. 概览页/顶栏点击“启动代理”；若 7890 被其他进程占用，概览会出现黄色“部分代理端口未能监听”警告，请更换配置中的 `port`（或关闭占用程序）后再启动。
5. 配置档案页可用“选择 YAML 文件…”直接选择 `dist` 或其他目录下的 `.yml`/`.yaml`。

## 5. 已知边界

Phase 0 通过并不代表产品功能全部完成；MVP 范围、明确不做项与后续路径见 `docs/desktop-plan.md` 与 `README.md` 的“当前边界与后续”。其中与计划文字的轻微偏差已在 README 透明列出：长列表先采用有界渲染而非虚拟列表；第二实例当前只提示退出而不主动聚焦已有窗口。
