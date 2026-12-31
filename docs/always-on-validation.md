# 内核常驻与系统代理开关（方案 A）实现记录与验证

> 状态：**已实现、自动化测试通过，并完成 macOS release 打包与启动冒烟。**
> 设计背景与取舍见 [always-on-kernel-plan.md](always-on-kernel-plan.md)。

## 1. 实现摘要

### 1.1 内核始终常驻

- 应用启动后 `DesktopCore` 自动调用内核启动流程（`Starting → Running`），不再要求用户点击“启动代理”才加载配置。
- 内核 `Running` 期间 `/proxies`、`/rules`、`/connections`、`/logs` 始终可用；**系统代理关闭时，代理组、节点、规则仍正常显示与切换**。
- 顶栏与概览主按钮改为“开启代理 / 关闭代理”，分别发送 `EnableProxy` / `DisableProxy`，只操作系统代理，不会再杀内核或重启内核。
- 原有的启动/停止 IPC（`StopCore` / `StartCore`）仅保留给维护与测试；内核异常或手动停止后，菜单/错误页提供“重载内核”。
- 切换配置档案：内核监听器端口若变化仍需重启（`meow-rs` 监听器为启动快照）；系统代理若处于开启状态，会先恢复旧设置，停止旧内核并启动新内核，就绪后按新配置端口自动重新开启系统代理；新内核启动失败时系统代理保持关闭，不留下指向失效端口的悬空状态。

### 1.2 状态拆分

`AppSnapshot.core.phase` 表达内核生命周期；独立的 `AppSnapshot.proxy.phase` 表达系统代理开关：

```text
ProxyPhase: Off → Enabling → On → Disabling → Off
                                ↘ Error（可点击“恢复系统代理”重试）
```

- `core.phase == Running && proxy.phase == Off`：内核、代理组就绪，系统流量未被接管；UI 主按钮显示“开启代理”。
- `core.phase == Running && proxy.phase == On`：系统代理生效；主按钮显示“关闭代理”；内核 PID 不变。
- `core.phase == Starting/Faulted`：系统代理开关暂时禁用；显示内核加载/错误信息。
- `proxy.phase == Error`：概览显示红色错误卡片与可操作提示；主按钮为“恢复系统代理”（调用 `DisableProxy` 恢复快照）。

### 1.3 系统代理控制器（`meow-desktop-core/src/system_proxy.rs`）

- **端口映射**：
  - 有 `mixed-port`：HTTP/HTTPS/SOCKS 全部指向 `mixed-port`；
  - 分开配置：HTTP/HTTPS → `port`，SOCKS → `socks-port`；
  - 缺 HTTP 或 SOCKS 端口时只启用存在的协议并给出警告（不静默半开启）。
- **快照/恢复**：
  - `enable` 先枚举启用的 macOS 网络服务并读取每个服务的 HTTP / HTTPS / SOCKS 设置、认证标记、bypass 列表、PAC / 自动发现状态；
  - 发现任一服务启用认证代理时拒绝接管（无法安全恢复凭据）；
  - 将快照与本次写入预期保存为 `system_proxy_state.json`（0600）之后才真正写入系统，保证中途崩溃仍可恢复；
  - 保留原 bypass 并追加 `127.0.0.1`、`localhost`、`*.local`、`169.254.0.0/16`、`192.168.0.0/16`、`10.0.0.0/8`、`172.16.0.0/12`；
  - 应用失败时对已修改/可能部分修改的服务回滚；回滚失败则保留状态文件并给出重试/手动恢复提示；
  - `disable` 先读取当前设置并与本次写入预期对比：**若用户或其他程序手动改过某个服务，跳过该服务并提示，不覆盖用户修改**；其余未被改动的服务恢复快照；全部处理完成才删除状态文件；
  - 恢复出错时保留状态文件供重试。
- **异常退出恢复**：应用启动时先调用 `recover_stale()`；若存在上次崩溃遗留的系统代理接管状态则自动还原并通知用户，再自动启动内核。
- **退出恢复**：正常退出、SIGINT/SIGTERM 时先恢复系统代理，再停止内核。后续 macOS Phase 1 加入菜单栏托盘后，关闭主窗口改为隐藏应用（内核/系统代理保持）；托盘“退出 Meow Desktop”等真正退出仍走本节恢复流程，详见 [跨平台支持说明](cross-platform.md)。
- **macOS 写入后端**：通过 `/usr/sbin/networksetup` 执行固定参数的设置/恢复命令（无用户输入拼接服务器地址；端口来自已校验整数配置，主机固定 `127.0.0.1`，网络服务名来自系统列表并拒绝控制字符）。管理员用户可直接成功；若系统返回权限错误，则回退到一次 `osascript` 管理员授权，把该服务的一批固定 `networksetup` 命令交给系统授权执行。
- **调试/测试注入**：`DesktopCore::spawn_with_proxy_backend` 可注入 `SystemProxyBackend`；debug 构建下 `MEOW_DESKTOP_SIMULATE_PROXY=1` 使用内存模拟后端，用于不触碰真实网络的 UI 自动化；release 构建始终使用真实 macOS 后端。

### 1.4 UI 改造

- 顶栏：
  - `global-proxy-toggle`：依据 `(core.phase, proxy.phase)` 显示“开启代理 / 正在开启… / 关闭代理 / 正在关闭… / 恢复系统代理 / 内核加载中… / 内核未就绪”。
  - 内核 `Faulted/Stopped` 时出现 `reload-kernel`“重载内核”按钮。
- 概览：
  - 顶部状态徽标显示系统代理运行态：“系统代理 · 已开启/已关闭/处理中/需要恢复”。
  - 主按钮 `proxy-toggle` 仅发送系统代理命令；hero 文案区分“内核已就绪（代理未开启）/ 代理已生效 / 正在开启/关闭 / 需恢复 / 内核加载中/异常”。
  - 状态徽标同时展示“系统代理 · 已开启/已关闭/处理中/需要恢复”、实际监听端点、模式与配置档案、局域网可见性。
  - 概览展示系统代理错误卡片（`ProxyPhase::Error`）与系统代理提示（PAC/仅 SOCKS 等 warning）。
- 侧栏状态卡同时显示“内核 · 状态”与“系统代理 · 状态”。
- 代理页空状态改为“内核加载中/重载内核”，不再要求“启动代理”；内核 `Running` 时即使系统代理关闭也展示全部组/节点。

## 2. 自动化测试

新增/修改的测试：

| 测试 | 验证内容 |
|---|---|
| `system_proxy::tests::enable_and_disable_roundtrip_restores_snapshot` | 启用→模拟后端收到 HTTP/HTTPS/SOCKS 与 bypass→关闭→完全恢复原状态 |
| `system_proxy::tests::manual_change_is_not_overwritten_on_disable` | 开启后手动改 Wi-Fi：关闭代理只恢复未改动的 Ethernet，Wi-Fi 手动值保留且告警 |
| `system_proxy::tests::stale_takeover_is_detected_before_enabling_again` | 未恢复快照时拒绝再次开启；`recover_stale` 可恢复 |
| `system_proxy::tests::authenticated_existing_proxy_aborts_before_writing` | 既有认证代理在写系统前中止 |
| `system_proxy::tests::merges_bypass_without_duplicates` / `parses_networksetup_outputs` / `builds_expected_networksetup_commands` | bypass 合并、networksetup 输出解析、生成命令正确性 |
| `macos_backend_roundtrip_on_named_inactive_service`（`#[ignore]`，手工） | 真实 `MacOsSystemProxyBackend` 在指定未启用服务上写入 18991/18992、读回校验并恢复原状态 |
| `proxy_switch::proxy_switch_keeps_kernel_running_and_groups_visible` | 内核自动 Running 后系统代理 Off；Enable/Disable 前后 **内核 PID 不变、groups 不为空**；开启时测试后端收到映射端口；分拆端口配置切换时先恢复旧系统代理、重启内核、自动用新端口重新生效；退出/关闭均恢复快照 |
| `proxy_switch::stale_system_proxy_snapshot_is_restored_at_startup` | 预置残留接管快照+被修改的模拟系统状态，启动后自动恢复并清理状态文件 |
| `clash_profile::imported_clash_profile_with_split_ports_and_geodata_is_usable` | 自动常驻内核下导入/切换真实 Clash 形状配置，系统代理保持 Off，组/节点/规则可用 |
| `port_conflict::occupied_http_port_is_reported_as_a_warning` | 自动常驻内核下端口冲突仍产生可见 startup warning |
| `sidecar_lifecycle::kernel_autostarts_and_stays_resident_across_stop_start_and_profiles` | 无 StartCore 指令自动 Ready；显式 Stop/Start 维护；运行中切配置换 PID；无残留 |
| `sidecar_lifecycle::cancels_autostart_while_launch_is_still_pending` | 自动启动处于 Starting 时 StopCore 可取消，不残留 runtime/子进程 |

执行结果（2026-12-29 本轮）：

- `cargo test --workspace`：**31 个自动化测试通过**（7 个 UI/导入单元测试 + 18 个 core 单元测试 + 6 个真实 sidecar 集成测试），另 1 个手工真实网络后端测试默认 ignored。
- 手工执行的 ignored 真实后端测试：`MEOW_TEST_INACTIVE_SERVICE='Thunderbolt Bridge' cargo test -p meow-desktop-core --lib macos_backend_roundtrip_on_named_inactive_service -- --ignored --nocapture` → **1 passed**；写入后回读 HTTP/HTTPS 18991、SOCKS 18992、bypass 合并正确，恢复后 Thunderbolt Bridge HTTP/SOCKS 状态与绕过列表回到测试前（全部关闭，127.0.0.1:7890），未改动 Wi-Fi/Ethernet 的活动代理。
- `cargo fmt --all -- --check` 通过。
- `cargo clippy --workspace --all-targets -- -D warnings` 通过。

## 3. 真实 UI 回归（debug + GPUI Kit driver + 模拟系统代理后端）

为避免自动化脚本在用户当前网络上切换真实系统代理，UI 回归使用 debug 构建的 `MEOW_DESKTOP_SIMULATE_PROXY=1` 内存后端与真实 `dist/meow` 内核、真实用户的已导入配置：

```text
不点击任何开关等待 2.6s（内核自动启动完成）:
  global-proxy-toggle label = 开启代理
  proxy-toggle        label = 开启代理
  proxy 页面（系统代理仍 Off）: 可见 11 个代理组按钮、12 个可见节点选择项、测速按钮
点击 global-proxy-toggle（开启系统代理）:
  wait 600ms → 顶栏按钮 = 关闭代理；概览主按钮 = 关闭代理
点击 proxy-toggle（关闭系统代理）:
  wait 700ms → 顶栏/概览按钮恢复 = 开启代理
  proxy 页面代理组仍可见（12 个代理组按钮、149 个节点选择项）
退出（driver quit）:
  应用退出；system_proxy_state.json 不存在（无残留接管快照）；无 sidecar 残留
```

说明：

- 列表按钮数量随当前选中的组与驱动可见性统计变化，但代理组在代理 Off 与 On 两种状态下始终可获取、可选择。
- 截图：代理关闭但内核运行中见 `docs/screenshot-overview.png`；系统代理开启见 `docs/screenshot-proxy-on.png`（均由 debug driver 在模拟后端下捕获）。
- 真实 `dist/meow` 内核在驱动验证中自动启动并加载真实配置，说明不是 mock 内核。

## 4. 已知边界 / 用户体验说明

1. **本地端口始终监听**：系统代理关闭后，Mixed/HTTP/SOCKS 端口仍在本机回环可连接（这是本次方案 A 的选择，便于手动代理用户继续使用）；UI 会明确标注“系统代理 · 已关闭，本地端口仍在监听”。若需关闭时端口也拒绝连接，需走方案 B 的内核监听器生命周期改造，尚未实现。
2. **系统代理覆盖范围**：只影响遵守 macOS 系统代理的应用；终端工具、部分直接建连的客户端/游戏需后续 TUN 模式。开启系统代理时概览提示中也会说明。
3. **授权**：在管理员用户且未启用更严格系统安全策略的环境，直接 `networksetup` 成功（本次已在未启用服务上验证）；若系统要求管理员授权，将弹出一次 macOS 系统授权。拒绝授权时不会错误显示开启成功，开关进入 Error 并可点击“恢复系统代理”。长期可替换为 Developer ID 签名的窄权限 helper，非本次范围。
4. **PAC/自动发现**：不会被应用修改；检测到已启用时给出 warning（PAC 可能优先于手动代理）。
5. **认证代理**：若开启前已有服务启用需要认证的系统代理，为防凭据/状态丢失，应用拒绝接管并要求先在系统设置关闭。
6. **手动修改保护**：开启后若用户在“系统设置 → 网络 → 代理”手动修改了某个服务的代理，关闭时不会覆盖该服务，仅恢复其它仍保持应用写入值的服务，并显示告警。
7. **不自动接管所有流量**：当前不包含 TUN、特权 helper、开机后台常驻；macOS Phase 1 已将关闭主窗口改为隐藏到菜单栏（内核/系统代理保持），真正退出仍恢复系统代理并停止内核；Windows/Linux 暂无托盘，关闭窗口仍退出并清理，详见 [跨平台支持说明](cross-platform.md)。

## 5. Release 构建与启动冒烟

- `cargo build --release --locked -p meow-desktop` 成功（本地精简工具链仍只有不影响产物运行的 `rust-objcopy` 可选 strip 警告）。
- `scripts/package-macos.sh` 生成 `dist/Meow Desktop.app`（约 73 MB，含图标、geodata、许可与 `THIRD_PARTY_NOTICES.md`）；`plutil -lint`、`codesign --verify --deep --strict` 通过。
- 隔离数据目录冷启动 release App（**不点击任何按钮**）后实测：
  - 应用进程存活；
  - 同包内 `meow` 子进程已由 supervisor 自动启动，`runtime/instance-…/<pid>.json` 控制器文件已发布，说明内核已在加载配置并进入可服务状态；
  - `core/` 已种子 `Country.mmdb` 与 `geosite.dat`；
  - `system_proxy_state.json` 不存在，说明冷启动只启动常驻内核，**没有擅自修改系统代理**；
  - `SIGTERM` 后应用正常退出，sidecar 进程与 runtime 实例目录均清理干净。
- 受控真实后端写入/恢复只在未启用的 “Thunderbolt Bridge” 服务上验证并已原样恢复；自动化 UI 回归使用模拟后端，避免在用户正在使用的 Wi-Fi/Ethernet 上切换真实系统代理。

## 6. 按钮配色修复（主要按钮呈黑色）

### 6.1 根因

GPUI Kit 的 `Button` 绘制读取 `Theme.tokens` 中的语义 token（例如 `tokens.button_primary`、`tokens.button_primary_hover`），而旧的主题安装代码使用 `Theme::global_mut` 只修改了 `Theme` 的旧版颜色字段（`theme.primary`、`theme.button_primary` 等），没有经过 `Theme::update` 的 token 对账路径。因此这些旧字段虽然已是暖橙色，按钮实际读到的 token 仍是默认主题的深色主色，界面表现为“主要按钮全是黑色”（概览开启代理、配置档案导入/使用此配置、空状态操作按钮等）。

### 6.2 修复

- `crates/meow-desktop/src/theme.rs`：将整套配色修改移入 `Theme::update(cx, |theme| { ... })`；`Theme::update` 会在闭包结束后把修改过的颜色字段同步到语义 token、重建 Base 投影并刷新窗口。
- `Theme::change(ThemeMode::Light, None, cx)` 仍先执行，用于重置到浅色基础主题；随后 `Theme::update` 写入暖色纸感主题。深/浅系统外观不会覆盖自定义配色（应用固定使用自己的浅色视觉主题）。

### 6.3 实测验证

使用 debug + driver + 模拟系统代理后端重启应用并重新截图，然后按 driver 返回的按钮逻辑坐标（截图 scale=2）裁剪内部区域做像素统计：

```text
overview proxy-toggle (概览“开启代理”):
  主要像素 (240,138,84) 4766 个（= ACCENT #F08A54）；文字/描边深色 (32,35,41) 443 个
header global-proxy-toggle (顶栏“开启代理”):
  主要像素 (240,138,84) 2834 个；文字 (32,35,41) 403 个
profiles profiles-import (配置档案“导入到档案库”):
  主要像素 (240,138,84) 31383 个；文字 (32,35,41) 578 个
profiles “使用此配置”:
  主要像素 (240,138,84) 3152 个；文字 (32,35,41) 580 个
```

四个主要按钮的填充均为暖橙色 `#F08A54`，文字为深墨色 `#202329`，不再是黑色按钮。截图已更新：

- `docs/screenshot-overview.png`（系统代理关闭，暖橙主按钮）
- `docs/screenshot-profiles.png`（配置档案页“导入到档案库 / 使用此配置”按钮）
- `docs/screenshot-proxy-on.png`（系统代理开启，主按钮为暖橙色）

本轮再次运行：`cargo test --workspace` 31 passed / 1 ignored；`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 通过；release App 重新构建、ad-hoc 签名并通过 `codesign --verify --deep --strict`。
