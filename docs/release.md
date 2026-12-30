# 发布流程（GitHub Actions）

> 工作流：[`.github/workflows/ci.yml`](../.github/workflows/ci.yml)（CI）、[`.github/workflows/release.yml`](../.github/workflows/release.yml)（Release）  
> 目标：PR/分支 CI 在三平台质量检查；推送 `v*` tag 自动构建 macOS Universal、Linux x86_64、Windows x64，生成校验和并创建 GitHub Release；也支持 `workflow_dispatch` 只构建产物不发布。

## 1. 触发方式

| 事件 | 运行工作流 | 行为 |
|---|---|---|
| Pull Request 到任意分支 | `ci.yml` | Linux 安装系统依赖，构建 debug sidecar，`fmt` / `clippy -D warnings` / `cargo test --workspace`；另有 Core 交叉类型检查（Windows GNU + Intel macOS target） |
| Push 到 `main` 或 `feat/**` | `ci.yml` | 同上；同一 ref 新提交取消旧运行（`cancel-in-progress: true`） |
| 手动 `workflow_dispatch`（CI） | `ci.yml` | 同上，便于首次接入排查 |
| 手动 `workflow_dispatch`（Release） | `release.yml` | 跑 preflight + 三平台构建并上传 Actions artifacts；**不创建 Release**，适合演练/验收 runner |
| Push tag `v*`（如 `v0.2.0`） | `release.yml` | preflight 校验 tag == Cargo 版本 → 三平台构建 → 下载全部产物、生成 `SHA256SUMS.txt` → 用 `GITHUB_TOKEN` 创建 GitHub Release 并上传资产 |

说明：现有 `v0.1.0` tag 指向初始提交且不含跨平台/发布脚本，不应复用；下一次发布应升版本后打新 tag。

## 2. 工作流结构

### 2.1 `ci.yml`

- `lint-and-test`（ubuntu-24.04）：
  - `actions/checkout@v4`，`submodules: recursive`（`meow-rs` 通过 `.gitmodules` HTTPS 拉取并检出固定 gitlink）；
  - 安装 Linux GPUI Kit / BoringSSL 构建依赖（`cmake`、`clang`、`libclang-dev`、`libfontconfig-dev`、`libwayland-dev`、`libwebkit2gtk-4.1-dev`、`libxkbcommon-x11-dev`、`libx11-xcb-dev`、`libssl-dev`、`libzstd-dev`、`libasound2-dev`、`vulkan-validationlayers`、`libvulkan1` 等）；
  - `dtolnay/rust-toolchain@stable` 安装固定 `1.100.1`，`Swatinem/rust-cache@v2` 缓存根工程与 `meow-rs` target；
  - debug 构建 sidecar → `cargo fmt --all -- --check` → `cargo clippy --workspace --all-targets -- -D warnings` → `cargo test --workspace`（Linux 上会真实构建并启动 `meow` sidecar 跑 Core 集成测试）。
- `cross-check-core`（ubuntu-24.04）：
  - 安装 `x86_64-pc-windows-gnu`、`x86_64-apple-darwin` target（外加 runner 本机 Linux）；
  - 对 `meow-desktop-core` 三个平台做 `cargo check --all-targets`，提前发现平台分支/条件编译回归，无需每次 PR 都完整构建 GPUI。

### 2.2 `release.yml`

1. **preflight**（ubuntu-24.04）：
   - 从根 `Cargo.toml` 第一条 `version = "…"`（`[workspace.package]`）读取版本；
   - tag 触发时要求 `v${version}` 精确等于 `GITHUB_REF_NAME`，不一致立即失败并提示升版本。
2. **build 矩阵**（`fail-fast: false`，单个平台失败不影响其它平台构建信息）：

| matrix.name | runner | 构建命令 | 产物 |
|---|---|---|---|
| `macos-universal` | `macos-latest` | `./scripts/build-macos-universal.sh` | `dist/meow-desktop-<version>-macos-universal.zip`（arm64 + x86_64；同时校验 `lipo -archs` 与 per-arch 存在） |
| `linux-x86_64` | `ubuntu-24.04` | `./scripts/build-release.sh` | `dist/meow-desktop-<version>-linux-x86_64.tar.gz`（含 `.desktop`、PNG、geodata、licenses、通知） |
| `windows-x64` | `windows-latest` | `.\scripts\build-release.ps1` | `dist/meow-desktop-<version>-windows-x64.zip`（exe、geodata、licenses、通知、PNG） |

- 所有平台：checkout 带 submodule；固定 Rust `1.100.1`；缓存根与 `meow-rs` target；构建后 smoke 检查 sidecar `--version`（macOS 额外 `lipo` 校验两个架构）。
- macOS：一次性安装 `aarch64-apple-darwin,x86_64-apple-darwin`；脚本二次确认两个 target 已安装。GPUI Kit 要求 macOS 15+，工作流选择 `macos-latest`。
- Windows：MSVC 工具链；`choco install nasm` 供 BoringSSL 使用；GPUI manifest 由 Windows SDK `rc.exe` 编译；PowerShell 脚本打包 zip。
- 每个矩阵上传 artifact（`meow-desktop-macos-universal` / `meow-desktop-linux-x86_64` / `meow-desktop-windows-x64`，保留 14 天）。
3. **publish**（只在 `refs/tags/v*` 时运行，`needs: build`，`permissions: contents: write`）：
   - `actions/download-artifact@v4` 合并三平台资产；
   - `sha256sum * > SHA256SUMS.txt`；
   - 幂等创建/更新 Release：若 `${GITHUB_REF_NAME}` 的 Release 不存在，则执行 `gh release create "$GITHUB_REF_NAME" release-assets/* --title "Meow Desktop $GITHUB_REF_NAME" --generate-notes --verify-tag`；若已存在（例如上一轮创建成功但上传中断），则用 `gh release upload "$GITHUB_REF_NAME" release-assets/* --clobber` 覆盖上传资产，并在其仍为草稿时通过 `gh release edit "$GITHUB_REF_NAME" --draft=false` 正式发布。因此同一 tag 的工作流可以安全重跑。

## 3. 发布新版本步骤

```bash
cd /Volumes/san/workspace/rust/meow-rs-desktop

# 0. 确保在目标发布提交所在的 main/分支，CI 全绿
# 1. 更新版本（例如 0.2.0）
#    编辑根 Cargo.toml 的 [workspace.package] version = "0.2.0"
cargo check --workspace          # 同步 Cargo.lock 中根 crate 版本；不要提交构建产物
cargo fmt --all -- --check
cargo test --workspace
git add Cargo.toml Cargo.lock
git commit -m "chore: release v0.2.0"
git push origin main

# 2. 创建并推送 tag（preflight 要求与 Cargo.toml 完全一致）
git tag -a v0.2.0 -m "Meow Desktop v0.2.0"
git push origin v0.2.0
```

推送后打开仓库 **Actions → Release** 查看 `preflight → build ×3 → publish`。成功后 **Releases** 页面出现 `v0.2.0` 与三平台压缩包及 `SHA256SUMS.txt`。

> 注意：如果版本带预发布后缀（如 `0.2.0-rc.1`），`CFBundleShortVersionString` 允许但 `CFBundleVersion` 会去掉后缀部分；tag 仍须为 `v0.2.0-rc.1` 才通过 preflight。正式版建议使用 `X.Y.Z`。

### 先演练再正式发布

1. 在分支上推送到 GitHub，确保 `CI` 通过。
2. 打开 **Actions → Release → Run workflow**，选择分支运行：只执行 preflight + 三平台构建并上传 artifacts，不创建 Release/不要求 tag。
3. 下载 artifacts 在真实 Windows/Linux/Intel Mac 上做冒烟（见 `docs/cross-platform.md` 未验证清单）。
4. 全部确认后再 bump 版本、推 tag 正式发布。

## 4. 权限与仓库设置

- `release.yml` 顶层 `permissions: contents: read`，`publish` job 单独申请 `contents: write`；使用自动注入的 `GITHUB_TOKEN`（`GH_TOKEN` 环境变量），不需要额外 PAT。
- 若仓库/组织默认禁止 Actions 创建 Release，请让管理员允许 **Read and write permissions**（或至少给 workflow 的 `contents: write` 生效）；actions/checkout、GitHub 官方 action、`gh` 与 `dtolnay/rust-toolchain` / `Swatinem/rust-cache` 不出自同一组织，若企业策略要求 SHA 固定请自行改写为 commit SHA。
- 仓库需允许 GitHub-hosted runners；`macos-latest` 在 GitHub 上为当前默认 macOS 镜像，macOS 构建会交叉编译两个架构并用 `lipo` 合并，不依赖 runner 自身 CPU 架构。
- `meow-rs` 子模块 URL 为公开 HTTPS；fork/私有镜像请同步更新 `.gitmodules` 并确保 checkout 有权限。
- 发布工作流无缓存污染风险由 `Swatinem/rust-cache` 提供；构建缓存按 OS/目标/矩阵 key 区分。

## 5. 代码签名与分发安全（当前未配置）

当前工作流产物是**开发/预览签名级别**：

- macOS：`codesign --sign -` ad-hoc 签名（本机可运行；从 GitHub Release 下载后会被 Gatekeeper quarantine，首次需右键打开或执行 `xattr -dr com.apple.quarantine "Meow Desktop.app"`）。未做 Developer ID 签名与 Apple 公证。
- Windows：未做 Authenticode 签名；首次运行可能出现 SmartScreen 提示。
- Linux：未做仓库签名（deb/rpm/AppImage 均未提供，当前为 tar.gz）。

正式公开分发前建议增加（后续工作流可扩展为条件步骤，读取 GitHub Secrets）：

- **macOS**：Developer ID Application 证书 + `codesign --options runtime` + `notarytool submit --wait` + `stapler staple` + 对 zip 复验；
- **Windows**：代码签名证书（Azure Trusted Signing / EV）给 `meow.exe`、`meow-desktop.exe` 与 zip 内文件签名，并在打包前完成；
- **发布完整性**：已经生成 `SHA256SUMS.txt`；可进一步加 Sigstore/cosign 或 GitHub artifact attestations。

在未配置这些 Secrets 前，不建议把工作流称为“生产级签名发布”，应标注预览版本；用户下载时以 `SHA256SUMS.txt` 校验压缩包。

## 6. 首次接入检查清单

- [ ] 将 `feat/cross-platform`（或合并后的 main）推送到 GitHub，等待 CI 的 `lint-and-test` 与 `cross-check-core` 全绿。
- [ ] 确认 Linux runner 的 apt 依赖在当前 `ubuntu-24.04` 镜像可安装（文中包名来自 GPUI Kit 安装文档 + BoringSSL 工具链）。
- [ ] 手动触发一次 `Release`（`workflow_dispatch`），确认三个 build matrix 均成功并下载 artifact 冒烟。
- [ ] 在真实 Windows 机器、Linux GNOME 机器、Intel Mac（macOS 15+）各运行一次，确认系统代理开关与打包产物。
- [ ] 按需要配置签名 Secrets/步骤（见第 5 节），再 bump 版本、推 tag 正式发布。
- [ ] 可选：在分支保护中要求 `CI` 通过；为 Release 环境增加 required reviewers。

## 7. 已知限制 / 风险

- 工作流文件尚未在 GitHub-hosted runner 实际运行过（当前工作区未推送/未创建远端 Actions 运行）；本机只校验了 YAML 结构、脚本语法与本地等价构建。
- Windows 构建依赖 `windows-latest` 的 VS Build Tools / Windows SDK / LLVM / CMake / Perl 与 `choco install nasm`；若 runner 镜像变化导致构建失败，需根据日志补装依赖。
- Linux runner 以 `ubuntu-24.04` glibc 为最低运行基线；更老发行版（如 Ubuntu 20.04）不保证可直接运行，需要旧基线 runner 或容器/静态构建另行处理。
- macOS runner 使用 `macos-latest`；GPUI Kit 官方要求 macOS 15+，因此不支持无法升级至 macOS 15 的旧 Intel 机型。
- 没有 artifact attestation、SBOM 或自动更新器；后续可逐步补充。
