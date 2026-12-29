# meow-rs 桌面端代理实施方案

> 状态：**已确认，已完成 Phase 0 可行性验证并实施 MVP（详见 `phase0-validation.md` 与根目录 `README.md`）**
> 基线日期：2026-12-29
> 产品名（暂定）：Meow Desktop
> 技术栈：Rust + GPUI Kit（`gpui-kit`）+ meow-rs 内核

## 0. 一页结论

- **推荐形态**：一个纯 Rust 原生桌面应用，不做 WebView/Electron；界面使用 Longbridge 的 `gpui-kit`，代理数据面完全复用 `meow-rs`。
- **推荐集成方式**：桌面应用作为控制器，以受管子进程的方式运行同一个发布包内的 `meow` 内核；通过仅绑定 `127.0.0.1` 的 REST + WebSocket 控制内核。**v1 不把内核作为 Rust 库链接进 GUI 进程。**
- **原因**：`meow-rs` 的内核能力足够，但当前没有可直接嵌入的运行时生命周期库；启动、关闭、热重载、全局 static 和信号处理都在 `meow` 二进制中。子进程方案还能隔离 `panic = "abort"` 的内核故障，并让“启动/停止代理”拥有确定、可重置的进程边界。
- **MVP 范围**：本地 HTTP/SOCKS 混合代理（Mixed 端口）为核心，提供仪表盘、配置档案导入、代理组/节点选择与测速、实时连接、流量、日志、基础模式切换。
- **MVP 不做**：TUN、系统代理、开机自启、常驻托盘、独立 VPN 服务、自研协议栈。这些放在产品化阶段，以独立平台适配层接入。
- **实现前闸门（Phase 0）**：先做最小可行性验证，确认当前机器能同时构建/运行 `gpui-kit` 窗口和 `meow` 子进程，并验证临时端口、鉴权、退出清理；通过后再进入正式开发。

## 1. 调研事实

### 1.1 工作区现状

- 工作区只有 [`meow-rs`](../meow-rs/) 子目录，是独立 Git 仓库；当前 `main` 指向 `8dc9bfd5`，Cargo workspace 版本 `0.33.3`。
- 无桌面端代码、无根 Cargo workspace、无既有的 AppKit/GPUI 外壳，也不是 git 仓库。
- `meow-rs` 是 20 个 crate 的 workspace，涵盖配置、代理协议、规则、DNS、监听器、Tunnel、REST API、CLI 等（见 [`Cargo.toml`](../meow-rs/Cargo.toml) 与 [`AGENTS.md`](../meow-rs/AGENTS.md)）。

### 1.2 内核可直接复用的能力

| 能力 | 可复用入口 | 桌面端用途 |
|---|---|---|
| 代理运行时 | `meow` 进程 + `meow-tunnel` / `meow-proxy` / `meow-listener` | HTTP/SOCKS Mixed 入站、规则分流、上游节点、代理组、DNS |
| 控制面 | `meow-api`（Axum） | 运行状态、配置切换、节点选择、规则与连接管理 |
| 代理与分组 | `GET /proxies`、`GET /group`、`GET /group/{name}`、`PUT /proxies/{name}`、`/…/delay` | 节点列表、组策略、手动切换、延迟测试 |
| 连接与流量 | `/connections`、`/traffic`（REST + WebSocket）、`/statistics` | 实时连接、上下行速率、累计流量、关闭连接 |
| 日志 | `/logs` WebSocket、`/logbook` | 实时日志与重启后的事件记录 |
| 配置 | `/configs`（GET/PUT/PATCH）、`/api/config/save`、`/providers/*`、`/api/subscriptions` | 运行模式、配置重载、订阅/Provider 刷新与保存 |
| 规则 | `/rules` 系列接口 | 规则展示，后续实现增删改、排序、禁用 |
| 持久化 | `logbook`、`traffic-ledger`、应用可指定独立 `-d` 数据目录 | 不覆盖用户已安装的 `meow` 数据 |

**结论**：桌面端不应重写代理、DNS、规则或协议栈，只做“生命周期管理 + 领域状态 + 桌面交互 + 平台集成”。

### 1.3 为什么 v1 不采用进程内嵌入

调研 [`meow-app/src/lib.rs`](../meow-rs/crates/meow-app/src/lib.rs) 与 [`meow-app/src/main.rs`](../meow-rs/crates/meow-app/src/main.rs) 后确认：

1. `meow-app` 的 library surface 只暴露 CLI/服务辅助函数（systemd/launchd、geodata、订阅刷新、内存回收等），真正的 `Tunnel`、监听器、DNS、健康检查、API 启动与清理都在二进制 `main.rs` 中，并非一个可构造/可停止的 `Runtime` 对象。
2. 内核使用多个进程级全局状态：host resolver hook、home dir、日志 reloader、listener gate、关闭信号等；“同一进程里停掉再启动一份内核”需要重构上游并处理全局状态重置。
3. workspace release profile 设置了 `panic = "abort"`。若直接链接，内核的一次 panic 会终止整个 GUI；作为子进程则只显示“内核异常退出”，应用仍可展示错误并重启内核。
4. 子进程可复用 `meow` 现有的 CLI 参数，不要求桌面端修改或长期分叉 `meow-rs`；后续上游若能提供正式的运行时库，再评估替换 supervisor 的后端，不影响 UI 和领域模型。

### 1.4 技术选型核实

- crates.io 上不存在可用的 `gpu-kit` 库（仅有一个已撤下的占位 crate）。用户所述最可能对应 **`gpui-kit`**：Longbridge 维护，crates.io 当前稳定版 `1.2.0`，Apache-2.0，基于 GPUI `0.3.0` 并提供组件、主题、图标、数据表格、虚拟列表、图表、AccessKit、`gpui-kit::test` 等。
- `gpui-kit` 是单一依赖入口，内部组合 `gpui`、`gpui-base`、`gpui-component`、`gpui-kit-assets`；默认后端为官方 GPUI（`gpui-pre` 特性），可选 `gpui-fast`。方案采用默认后端，不引入 `gpui-fast`。
- `gpui-kit` 仓库提供 75+ 组件、原生菜单、系统通知等；但没有查到现成的系统托盘组件。因此托盘、开机启动、系统代理等应作为平台适配层，后续单独实现（例如 tray 使用 Rust 原生 tray crates 或平台 API），不把它们作为 MVP 的前置条件。
- 当前机器：macOS 15.7.1、arm64、`rustc 1.95.0`；`meow-rs` 通过 `rust-toolchain.toml` 固定 `1.100.1`，而 `gpui-kit 1.2.0` 使用 Edition 2024。**工具链不统一是 Phase 0 的第一个验证项**：需要在根工程统一 Rust 版本（倾向安装并固定 `1.100.1`），并验证 gpui-kit 的构建要求。
- `meow-rs` 默认/`full` 构建的 TLS 使用 BoringSSL，需要 `cmake` 和 C++ 编译器；GPUI 在 macOS 上还需要系统框架与开发工具。两者都纳入 Phase 0 环境验证。

### 1.5 工具链与构建约束

- 桌面根工程与 `meow-rs` 各自是独立 workspace；桌面根工程不把 `meow-rs` 子目录作为 Cargo member，避免嵌套 workspace 冲突。内核以发布产物（sidecar 可执行文件）集成，构建脚本负责产出并放入桌面包。
- 初期不修改 `meow-rs` 子模块，不提交对其的改动；若上游能力不足（例如临时端口未按预期发布），优先由桌面 core 通过 CLI/控制文件解决；确需上游补丁时单独提出并用 PR 方式维护，保持可升级。
- gpui-kit 精确锁定到小版本（打算 `=1.2.x`，以 Phase 0 验证通过版本为准），Cargo.lock 提交到根工程；避免跟随上游 Gitee/GitHub 主分支漂移。

## 2. 推荐架构

### 2.1 进程与模块边界

```text
┌──────────────────────── 桌面进程 meow-desktop ─────────────────────────┐
│  GPUI Kit 前景/主线程                 后台 Tokio 运行时                  │
│                                                                         │
│  页面 / 组件 / 虚拟列表   ← 快照与增量事件 ←  DesktopCore              │
│         │                                         │                     │
│         └──────── 用户命令 mpsc ─────────────────→│ Supervisor          │
│                                                   │ ApiClient           │
│                                                   │ ProfileStore        │
└───────────────────────────────────────────────────┬─────────────────────┘
                                                    │ 127.0.0.1 临时端口
                                                    │ REST + WebSocket，Bearer
                                      ┌─────────────▼─────────────┐
                                      │   meow 子进程（sidecar）   │
                                      │  meow-tunnel / proxy /    │
                                      │  dns / listener / api     │
                                      └─────────────┬─────────────┘
                                                    │ Mixed/HTTP/SOCKS、后续 TUN
                                                    用户应用与上游节点
```

桌面进程内部再拆成两个 crate，避免 GPUI 类型渗透进业务逻辑：

| Crate | 职责 | 依赖约束 |
|---|---|---|
| `meow-desktop-core` | 配置档案存储、内核进程 supervisor、REST/WS 客户端、领域状态、命令/事件模型、错误归一化 | 只依赖 Tokio/HTTP/WS/Serde 等；**不依赖 GPUI**，可 headless 测试 |
| `meow-desktop`（bin） | GPUI Kit 应用入口、窗口与主题、页面/组件、键盘焦点、通知、平台适配 | 依赖 `gpui-kit` 与 `meow-desktop-core`；**不直接访问 HTTP 或子进程** |

后续平台适配可以拆 `meow-desktop-platform`（托盘、系统代理、自启等），但 MVP 不预先引入空 crate。

### 2.2 证据来源与状态归属

**领域状态只保存在 `DesktopCore`，UI 只持有用于渲染的视图模型/不可变快照。** 所有变更走命令，所有数据流走事件，避免页面各自发请求和各自缓存导致状态不一致。

建议的接口草案（仅表达边界，具体类型在实现时定义）：

```rust
enum Command {
    StartCore,
    StopCore,
    RestartCore,
    ActivateProfile(ProfileId),
    ImportProfile { name: String, yaml: String, source: ProfileSource },
    SelectProxy { group: String, proxy: String },
    TestDelay { targets: Vec<String>, url: Option<String> },
    SetMode(Mode),
    CloseConnection(ConnectionId),
    CloseAllConnections,
    RefreshSnapshot,
}

enum CoreEvent {
    CoreStatusChanged(CoreStatus),
    Snapshot(Arc<AppSnapshot>),
    TrafficSample(TrafficSample),
    ConnectionsDelta(ConnectionDelta),
    LogLines(Vec<LogLine>),
    Toast(Toast),           // 成功/失败/需要关注
    ProfileChanged(ProfileSummary),
}
```

- **命令通道**：GPUI 侧 `mpsc::UnboundedSender<Command>`；core 后台 Tokio runtime 执行，结果以 `CoreEvent` 回传。
- **事件节流/合并**：流量与连接事件在 core 内按固定周期（约 1 Hz）合并后再通知 UI；日志按批发送，UI 只保留有界环形缓冲（例如最近 2,000 行）。GPUI 渲染线程绝不做网络 I/O、进程等待或大 JSON 解析。
- **类型化 API 客户端**：以 meow-rs 的 `meow-api` DTO 行为契约，但桌面端自己定义稳定的反序列化 DTO（只取 UI 需要的字段，使用 `serde(deny_unknown_fields)` 不适用时保持向前兼容：未知字段忽略），避免把内核内部结构体直接暴露给 UI。
- **错误归一化**：把“内核未运行、启动失败、配置校验失败、认证失败、网络断开、API 5xx、超时、端口占用”等映射为应用级错误，UI 展示可操作的消息，不把原始堆栈直接甩给用户。
- **增量更新优先**：首屏/重连时拉全量快照；之后流量/连接/日志走 WebSocket。代理组与规则等低频数据在启动、选中对象、变更命令成功后刷新，另设低频兜底刷新（不依赖固定高频轮询）。

### 2.3 内核生命周期（Supervisor）

推荐使用内核现有参数组合，避免与用户已安装的 `meow` 冲突：

- `--ext-ctl 127.0.0.1:0`：由内核绑定临时回环端口，避免固定的 9090 端口冲突；
- `--secret-file <file>`：每次启动生成随机 API secret，经私有临时文件传入，**不放在命令行 argv 中**；
- `MEOW_RUNTIME_DIR=<本次启动的私有目录>`：隔离内核按 PID 发布的 controller 文件，由 supervisor 读取实际端口与鉴权信息；
- `-d <app_data>/core`（必要时配合 `-f`）：让 logbook、traffic-ledger、FakeIP 持久化、资源缓存落在桌面应用自己的数据目录，不读写用户默认 `~/.config/meow` 的数据；
- 启动前可以对当前档案执行 `meow -t`（离线校验）做早期反馈；实际启动再以真实配置与网络为准。

Supervisor 状态机：

```text
Stopped ──StartCore──▶ Starting ──就绪且 /version 通过──▶ Running
   ▲                       │异常/超时                         │
   │                       ▼                                   │
   └────────────────── Faulted ◀──进程崩溃/连接丢失── & ────────┘
                           │
                           └──StopCore / RestartCore──▶ Stopping ──▶ Stopped
```

要求：

1. **就绪判定**：轮询受鉴权的 `/version`（或读取 controller 文件后请求），而不是只判断子进程仍存活。
2. **启动失败可见**：捕获并保留子进程 stderr 尾部（例如最后 100 行）与退出码；配置解析失败、端口占用、缺少 sidecar 都显示具体原因。
3. **停止**：先发终止信号，设置超时等待；超时则 kill 并回收，确保无孤儿进程和端口占用。
4. **异常崩溃**：标记 `Faulted` 并展示 stderr 尾部与 `logbook` 中最近事件；默认不无限自动重启。用户开启代理时可做有上限的退避重试（上限与提示在实现时确定），避免崩溃循环。
5. **应用退出**：`will_terminate`/退出回调中触发同步兜底清理，保证内核不会在桌面上留下后台进程；正常退出走优雅停止。
6. **单实例**：根工程加应用实例锁；重复启动只聚焦已有窗口，不启动第二份内核。
7. **日志双通道**：内核 API 就绪前用 stdout/stderr 捕获；就绪后订阅 `/logs` WebSocket；两者统一脱敏后送入 UI 日志页。

### 2.4 配置档案与数据目录

配置来源保持标准 meow/Clash YAML，不发明新格式。桌面端只加一层元数据与文件管理。

建议数据布局（具体目录使用平台标准应用数据位置，以下以 macOS 为例）：

```text
~/Library/Application Support/<bundle-id>/
├── settings.json                 # 窗口/主题/启动偏好等桌面设置，带 schema 版本
├── profiles/
│   ├── <profile-id>/
│   │   ├── meta.json             # 名称、来源、更新时间、只读/收藏等
│   │   ├── profile.yaml          # 用户档案（长期真相）
│   │   ├── last-good.yaml        # 最近一次成功启动的配置
│   │   └── backups/…
└── core/                         # 作为 meow -d 的目录：logbook、traffic ledger、缓存等
```

- `settings.json` 与 `meta.json` 使用“临时文件 + 原子 rename”，带版本号/迁移入口；档案 YAML 原样保存并保留注释/字段顺序（导入时不通过有损的 YAML round-trip 重写），确需结构化修改时保留备份。
- 权限：目录 0700、敏感文件 0600（Unix）；secret 只在单次启动生命周期内存在，不写入 settings、不进入日志。
- **磁盘档案是长期真相，运行中的内核是短期真相**：
  - 拓扑类修改（Mixed 端口、监听地址、DNS 监听、后续 TUN）→ 更新当前工作档案 → 受控重启内核 → 就绪后更新 `last-good`；
  - 可热更新项（模式、节点/组选择、规则等）→ 优先调用内核 API，成功后通过内核保存接口/受控写回机制同步档案，失败则保留旧状态并提示。
  - 任何导致内核无法启动的修改，保留失败原因和一键恢复 `last-good` 的入口。
- 首次启动：创建一份默认档案（严格回环监听、`allow-lan: false`、`mode: rule`、Mixed 端口可用默认 7890 或自动选择可用端口），但**不自动接管系统代理，也不自动启用 TUN/脚本**；由用户显式点击启动。
- 与已有 `meow` 隔离：应用不读取/修改用户系统级 meow 配置，也不复用它的 controller 文件。

### 2.5 安全默认值

桌面端不应把“导入一个 YAML”等同于“允许执行任意本地代码/开放网络”：

- 控制 API 只监听 `127.0.0.1` 临时端口；每次启动随机 secret；WebSocket 鉴权优先使用 `Authorization` 头，不把 token 拼到 URL 查询串里。
- 不记录订阅凭据、节点密码/UUID、API secret；日志页对明显的 Authorization/secret 字段做脱敏。
- **高级执行面默认拒绝**：MVP 的档案校验拒绝或在导入时明确提示 `script`、`module`、`mitm`、外部 SIP003 插件等会执行脚本或安装证书的配置；基础 sidecar 启动不开启外部插件。后续若加入这些能力，单独做“高级功能”开关、显式风险提示与能力清单。
- 面板明确显示监听地址与局域网暴露状态；`allow-lan: true`、`0.0.0.0` 监听要有醒目提示。默认配置全部为回环。
- 订阅/Provider 下载只在用户主动添加或刷新时发生；不把配置、访问的域名或订阅 URL 上传到任何自建遥测服务（MVP 不引入遥测）。

## 3. 目录规划

```text
meow-rs-desktop/
├── Cargo.toml                    # 根 workspace（桌面两个 crate）
├── Cargo.lock
├── rust-toolchain.toml           # Phase 0 确认后统一版本
├── crates/
│   ├── meow-desktop-core/
│   │   ├── Cargo.toml
│   │   └── src/
│   │       ├── lib.rs
│   │       ├── command.rs        # 命令/事件/领域类型
│   │       ├── supervisor.rs     # 子进程状态机、端口/secret/退出清理
│   │       ├── api/              # REST 客户端、WS 会话、DTO、重连
│   │       ├── profile.rs        # 档案存储、校验、备份、迁移
│   │       └── state.rs          # 快照合并、节流、错误映射
│   └── meow-desktop/
│       ├── Cargo.toml
│       └── src/
│           ├── main.rs
│           ├── app.rs            # 应用实体、全局命令派发
│           ├── shell/            # 标题栏、侧边导航、状态栏
│           ├── pages/            # dashboard/proxies/connections/rules/logs/profiles/settings
│           ├── widgets/          # 代理卡片、延迟徽标、流量图、空状态等
│           ├── theme.rs
│           └── platform/         # MVP 仅最小窗口/退出集成；托盘等后续扩展
├── assets/                       # 应用图标、自有图标/字体等
├── docs/
│   └── desktop-plan.md
├── scripts/                      # 构建 sidecar、打包、开发辅助
└── meow-rs/                      # 现有内核子模块/仓库，MVP 保持不改
```

开发顺序上先把 `meow-desktop-core` 做成可独立测试的库，再接 GPUI 页面；UI 骨架可先用 mock core，不等待内核构建完成。

## 4. 界面信息架构

采用 GPUI Kit 的组件/主题作为起点，但做面向代理工具的信息层级，而不是照搬 Web Dashboard：

| 区域 | MVP 内容 |
|---|---|
| 侧边导航 | 概览、代理、连接、规则、日志、配置档案、（设置）；底部/顶部显示内核状态 |
| 概览 Dashboard | 启动/停止按钮与状态、当前模式、当前档案、当前节点/组摘要、Mixed 监听地址、上下行实时速率与图、活跃连接数、最近错误/日志入口 |
| 代理 Proxies | 代理组与节点列表；当前选择高亮；组类型/策略展示；节点协议与延迟；单节点与组测速；手动切换选择；空/加载/错误状态 |
| 连接 Connections | 实时连接表（主机、网络类型、规则/链路、上下行、时长等内核已提供字段）；关闭单条/全部；详情；暂停跟随；虚拟滚动 |
| 规则 Rules | 列表、搜索、目标/类型/启用状态展示；MVP 以只读为主，增删改/排序/禁用放 P2（内核 API 已具备） |
| 日志 Logs | 实时日志流、级别过滤、搜索、暂停跟随、清空显示；核心切换与错误关键日志单独提示 |
| 配置档案 Profiles | 本地 YAML 导入/粘贴、校验反馈、切换当前档案、最近成功配置/恢复、打开文件位置、删除；订阅管理放 P2 |
| 设置 Settings | 应用主题/外观、启动行为等桌面设置；MVP 的代理参数主要来自档案，端口/模式等少量常用项在 P2 做结构化表单，避免 MVP 就做完整 YAML 编辑器 |

交互原则：

- 启动/停止、切换档案、重启等操作有明确的进行中/成功/失败反馈，按钮不能因重复点击产生多个内核。
- 长列表（节点、连接、日志）从一开始就用虚拟列表和有界状态；数据更新用批量事件合并，不做每连接/每日志一次全量刷新。
- 失败不是空白页：给出“发生了什么 + 可操作项（重试/查看日志/恢复上次配置/打开档案）”。
- 不把节点延迟当成唯一健康标准；延迟测试中/超时/失败分别展示。

## 5. 分阶段计划与验收闸门

### Phase 0 — 可行性验证（先做，门槛通过才进入实现）

目标：用最小实验消除构建与集成不确定性，不追求界面。

1. 统一工具链与依赖：确认 `gpui-kit` 与 `meow-rs` 能在同一台机器构建；记录 `rustc`、cmake、C++ 工具链、Xcode 命令行工具要求。
2. 最小 GPUI Kit 窗口：启动、渲染一个组件、正常关闭。
3. 最小 sidecar 验证：用临时档案启动 `meow`（`127.0.0.1:0`、secret file、独立 `MEOW_RUNTIME_DIR`、独立 `-d`），读取 controller 文件，鉴权访问 `/version` 与 `/logs`，退出后确认无残留子进程/端口。
4. 写一份验证记录（工具链版本、构建命令、耗时、问题与替代方案）。

**闸门 G0**：上述三项均通过；否则先修正架构/版本假设再进入 Phase 1，不开始大规模 UI 开发。

### Phase 1 — Core 垂直切片（无 GUI 也可验收）

1. 根 workspace、`meow-desktop-core`、领域类型与命令/事件通道。
2. Supervisor 状态机、controller 文件解析、启动超时、退出/异常/重启、stderr 尾部保留。
3. 带鉴权的 REST 客户端与 WS 客户端：版本/快照、流量、连接、日志、重连与心跳。
4. 档案存储：导入、校验、切换、`last-good`、原子写、备份、数据目录。
5. 以 headless 集成测试和本地 mock HTTP/WS 服务（必要时真实 sidecar）验证。

**闸门 G1**：真实 `meow` 子进程可被启动、鉴权、订阅事件、停止、重启 20 次无孤儿进程；故障注入（错误配置、端口占用、子进程被杀、API 中断）有确定状态和日志。

### Phase 2 — MVP 桌面应用

1. GPUI Kit 应用壳、主题、侧边栏/标题栏、窗口状态、单实例。
2. 概览（开关/状态/当前档案/当前节点/速率图）、代理组与节点选择/测速。
3. 连接表、日志流、规则查看；加载/空/错误/进行中状态。
4. 配置档案导入/切换、基础应用设置。
5. 真实 sidecar 端到端冒烟 + GPUI Kit 交互测试；macOS 本地手工视觉验收。

**闸门 G2（MVP 验收）**：
- 冷启动可看到内核状态；用一份本地 YAML 档案启动后，Mixed 端口能经 `DIRECT` 访问本地测试服务（不依赖外部网络）。
- 节点/组切换、模式切换、测速、关闭连接、查看日志/流量均反映到 UI；断线可恢复，错误有可操作提示。
- 切换/重启档案后旧内核不残留；退出应用后无 `meow` 孤儿进程。
- secret/凭据不出现在日志、UI 常规文本或持久化明文中。
- 证明 UI 在流量/连接/日志高频更新时不阻塞（开发构建下可交互、无明显卡顿；记录资源基线）。

### Phase 3 — 产品化（MVP 确认后再排优先级）

候选按价值逐步推进：

- 常驻托盘/菜单栏、关闭到托盘、开机自启；
- 系统代理开关（macOS/Windows 平台适配；需权限时给出说明/提权流程）；
- 订阅管理与 Provider 刷新 UI；
- 规则增删改/排序/禁用；高级 YAML 编辑器；
- 结构化常用配置表单（Mixed 端口、DNS、规则模式）；
- TUN 模式与特权 helper（macOS/Linux/Windows 分开设计，安全边界另立方案）；
- 多平台打包/签名/公证/自动更新（先 macOS 再 Windows/Linux）；
- 高级功能（Surge 脚本、模块、MITM、插件）的显式同意与权限模型。

## 6. 测试与质量策略

### 6.1 自动化

- **单元测试（core）**：状态机转换、超时、退避、snapshot 合并/节流、档案原子写/迁移/备份、DTO 向前兼容、错误映射。
- **集成测试（core + 真实 sidecar）**：独立临时目录/临时 secret 启动真实 `meow`；用本地 TEST-NET/回环服务验证 Mixed 端口、DIRECT 路由；验证 controller 文件、`/version`、WS 断开重连、停止清理、重复启停、错误配置。需要构建 sidecar 的测试用显式 feature 或单独测试命令，避免普通 `cargo test` 因缺少二进制直接失败。
- **UI 测试**：利用 GPUI Kit 的 headless/window 集成测试能力覆盖页面切换、按钮状态、过滤/搜索、空状态与错误状态；不把视觉正确性完全押在快照上，保留 macOS 实机手工验收清单。
- **安全回归**：断言日志/快照不含测试用 secret、token、节点密码；验证高级执行面默认拒绝；验证只绑定回环。

### 6.2 手工冒烟清单

1. 首次启动 → 导入本地测试档案 → 启动 → 通过 Mixed 端口访问本地测试端点。
2. 选择节点/组 → 测速 → 断开/重连 → 观察流量与连接。
3. 打开日志页、规则页、档案页并验证过滤/切换。
4. 错误档案、占用端口、强杀 sidecar、应用退出，各检查 UI 提示与进程残留。
5. macOS 深/浅外观与基本键盘焦点；后续阶段补 Windows/Linux。

### 6.3 质量门禁

- 根工程：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`。
- 不修改 `meow-rs` 时不跑/不冒充上游完整回归；若确需改动，按子模块自己的 `CLAUDE.md` 回归条执行并单独说明。
- 提交前必须通过对应阶段的闸门；Phase 0 的验证结果先于正式代码落地。

## 7. 主要风险与对策

| 风险 | 影响 | 对策 |
|---|---|---|
| `gpu-kit` 名称实际不是 `gpui-kit` | UI 技术路线整体不同 | **开工前确认**；若是其他库，提供仓库/版本后先重做 Phase 0 验证 |
| Rust 工具链/原生依赖不兼容 | 构建失败或耗时不可控 | Phase 0 统一版本、记录构建要求；gpui-kit 精确锁版 |
| 内核启动/停止边界或全局状态导致泄漏 | 代理无法可靠开关、残留进程/端口 | 独立 `-d` 与 `MEOW_RUNTIME_DIR`、controller 文件、状态机、20 次启停回归、退出兜底清理 |
| CLI 的临时端口/secret 覆盖行为与文档假设不一致 | 无法安全发现控制面 | Phase 0 实测；缺口优先在桌面 supervisor 兜底，必要时向上游提小补丁 |
| meow-rs 版本演进导致 API/DTO 变化 | UI 空白或字段缺失 | 锁内核提交/版本；API DTO 与契约测试；未知字段兼容；升级作为独立任务验证 |
| 配置内脚本/插件/MITM 被当作普通 YAML 自动执行 | 本地代码执行、证书被信任 | 高级执行面默认拒绝/校验提示；外部插件关闭；后续显式 opt-in |
| API secret/节点凭据泄漏 | 本地控制面被滥用或隐私泄露 | 回环+随机 secret+secret file+0600，日志脱敏，安全回归 |
| 高频指标拖慢 GPUI 渲染 | 界面卡顿 | core 批处理/节流，UI 有界缓冲和虚拟列表，渲染线程零 I/O |
| TUN/系统代理需要特权且平台差异大 | 范围膨胀、安全风险 | 明确排除在 MVP 外，独立 helper/平台适配与授权方案评审后再做 |
| sidecar 与 GUI 版本不匹配 | 启动即失败或字段异常 | 打包同一版本号；启动时校验 `/version`；发布流程绑定构建 |

## 8. 需要确认的决策

请逐项确认，或直接回复“按推荐方案执行”：

1. **UI 框架**：按 `gpui-kit`（Longbridge，当前 1.2.x，基于官方 GPUI 0.3）实施。若你指的是其他 `gpu-kit` 或要求 `gpui-fast`，请给出具体仓库/版本。
2. **内核集成**：v1 采用受管 `meow` 子进程 + 仅回环 REST/WebSocket；不做进程内链接、不修改/分叉 `meow-rs` 子模块。
3. **首发平台**：macOS（本机 arm64）作为首个可验收平台；core/UI 代码保持跨平台边界，Windows/Linux 后续单独验收。
4. **MVP 范围**：本地 Mixed/HTTP/SOCKS 代理与上述界面/档案管理为必做；TUN、系统代理、托盘、开机自启、订阅管理页、规则编辑、YAML 高级编辑器、多平台打包放产品化阶段。
5. **安全默认值**：高级可执行配置（`script`/`module`/`mitm`/外部插件）默认拒绝或强提示，后续单独做显式开关；首启不自动开启系统代理/TUN。

确认后第一步不是直接堆界面，而是提交 Phase 0 的验证实现与结果，再进入 Core → MVP → 产品化。
