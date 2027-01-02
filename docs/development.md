# 构建与验证

[返回首页](../README.md) · [使用指南](usage.md) · [构建工作流](../.github/workflows/build.yml)

Windows 与 macOS 共用 Rust 会话逻辑和 Slint 界面。请在仓库根目录运行以下命令，使用仓库提交的 [Cargo.lock](../Cargo.lock)。最低 Rust 版本为 1.95，详见 [Cargo.toml](../Cargo.toml)。

## Windows x64

安装 Rust 的 x64 MSVC 工具链、Visual Studio C++ 构建工具和 Windows SDK。在 PowerShell 中运行以下命令。

```powershell
rustup toolchain install stable-x86_64-pc-windows-msvc --profile minimal
$env:RUSTUP_TOOLCHAIN = 'stable-x86_64-pc-windows-msvc'
cargo test --release --locked
.\Build.ps1
```

[Build.ps1](../Build.ps1) 从 `target/release` 复制程序到 `dist/CodexPanes.exe`。以上命令使用默认目标目录和工具链的宿主架构。若设置了自定义 Cargo 构建目标或输出目录，请先核对脚本实际读取的路径，避免打包到旧文件。

[MSVC 链接配置](../.cargo/config.toml) 启用静态 CRT，SQLite 随程序编译。Windows 工作流还会检查 EXE 架构、运行库依赖和离屏交互。

## macOS 13 及以上

使用 Apple 芯片 Mac，安装 Xcode 命令行工具、rustup 和带有 `venv`、`pip` 的 Python 3.11 或更新版本。需要指定 Python 解释器时，可设置环境变量 `PYTHON_BIN`。在原生 arm64 终端中运行以下命令。

```sh
rustup toolchain install stable-aarch64-apple-darwin --profile minimal
export RUSTUP_TOOLCHAIN=stable-aarch64-apple-darwin
bash macOS/build.sh
```

[打包脚本](../macOS/build.sh) 只构建 `aarch64-apple-darwin`，检查架构，生成图标并进行本机临时签名和签名验证。脚本在虚拟环境中用 pip 安装锁定版本的 `dmgbuild` 及其依赖。Python 只在打包时使用。输出为 `dist/CodexPanes-macOS-arm64.dmg`，打开后可将 `CodexPanes.app` 拖到「应用程序」。打包不会启动应用。

## 验证改动

- **逻辑或界面**　运行 `cargo fmt --all --check` 和 `cargo test --release --locked`。测试覆盖工作区归属、分区、会话顺序、任务状态、布局与归档边界。
- **界面交互**　运行下面的离屏检查。它使用模拟项目和会话，验证筛选、切换、等待提示、折叠、重命名、归档交互和宽窄布局。检查结果为输出目录中的 `check.txt` 和 PNG 预览。模拟重命名和归档不会改动真实会话。
- **窗口行为**　离屏检查不覆盖系统托盘、菜单栏、原生窗口定位或真实登录项。平台相关改动还需在对应系统验证。测试归档逻辑时使用隔离的临时会话，避免操作个人聊天。

### Windows 离屏检查

```powershell
.\dist\CodexPanes.exe --check target/panes-check | Out-Null
if ($LASTEXITCODE -ne 0) { throw "Check failed ($LASTEXITCODE)" }
Get-Content -LiteralPath '.\target\panes-check\check.txt' -Encoding UTF8
```

### Mac 离屏检查

在上面的构建命令执行完成后，可单独运行以下检查。

```sh
"${CARGO_TARGET_DIR:-target}/aarch64-apple-darwin/release/CodexPanes" --check target/panes-check
cat target/panes-check/check.txt
```

## 代码与文档入口

| 要改的内容 | 从这里开始 |
| --- | --- |
| 事件处理、刷新与窗口生命周期 | [src/main.rs](../src/main.rs) |
| 分栏、行、图标与交互 | [ui/](../ui/) · [视图模型](../src/model.rs) |
| 工作区、项目、筛选和会话状态 | [会话目录](../src/catalog.rs) · [任务状态](../src/catalog/activity.rs) |
| 归档与恢复保护 | [归档调用](../src/archive.rs) · [写锁备份](../src/archive/locks.rs) · [路径校正](../src/catalog/archive_paths.rs) |
| 更新检测与原地升级 | [版本检测](../src/updates.rs) · [下载校验](../src/updates/installer.rs) · [Windows](../src/updates/installer/windows.rs) · [Mac](../src/updates/installer/macos.rs) · [DMG 读取](../src/updates/installer/package.rs) |
| 主题、布局与偏好 | [外观](../src/appearance.rs) · [偏好](../src/preferences.rs) · [布局用例](../shared/layout-cases.json) |
| 系统集成 | [平台适配](../src/platform/) · [Mac 桥接](../macOS/Bridge.m) · [构建配置](../build.rs) |
| 首页示意图和界面预览 | [功能总览 SVG](images/overview.svg) · [模拟界面与检查](../src/check.rs) |

[首页](../README.md) 使用一张可编辑的 SVG 说明完整布局。使用指南里的 `waiting.png`、`waiting-folded.png` 和 `archive-hover.png` 来自离屏检查。需要更新时，先核对同名预览，再将对应文件放入 [docs/images/](images/)。不要提交个人会话截图、索引、运行日志或整个检查输出目录。

## 构建产物与发布

[GitHub Actions](https://github.com/LokiForge/CodexPanes/actions/workflows/build.yml) 在推送到 `main`、提交拉取请求或手动触发时构建两个平台。成功后，`Windows-x64` 包含单个 EXE，`macOS-arm64` 包含单个 DMG。工作流上传 Artifacts，不会自动创建 [GitHub Release](https://github.com/LokiForge/CodexPanes/releases)。

功能改动验证并提交到本地 `main` 后，在干净的工作区用 PowerShell 7.4 及以上运行 [Release.ps1](../Release.ps1)。需要 Git 推送权限和 GitHub API 的 Contents 读写、Actions 读取权限。脚本依次使用 `GH_TOKEN`、`GITHUB_TOKEN` 或 Git 凭据管理器。更新说明支持多行 Markdown，会同时写入版本提交和公开发布页。

```powershell
$notes = '支持在分栏中重命名项目，保留原有目录和会话。'
./Release.ps1 -Notes $notes -DryRun
./Release.ps1 -Notes $notes
```

预览会同步分支并显示待发布的提交、版本和说明。正式运行时脚本按 GitHub 最新正式版递增修订号，更新 Cargo.toml、Cargo.lock 和 macOS/Info.plist，单独提交版本号并推送。脚本等候该提交的双平台构建成功，校验构建产物摘要并解包到 `dist/releases/<标签>/<运行编号>/`。它会推送标签、创建草稿，核对两个附件的 SHA-256 后才公开发布并检查最新版。不要把构建产物提交到源码分支。

若推送、构建或上传中断，保留版本提交为 `main` 最新提交。构建失败可先在 Actions 重跑失败的任务，然后直接运行 `./Release.ps1` 续发。脚本沿用版本提交中的说明，跳过已核验的附件。若标签、草稿或附件冲突，先检查 GitHub 上的现有内容，不要强推或覆盖。当前提交已经发布时，重复运行会直接返回发布页。

更新检测识别 `v主版本.次版本.修订号` 格式的正式发布。在本仓库发布正式 Release 后，工作流会按对应标签构建 Apple 芯片版，核对版本、架构和签名，再将 `CodexPanes-macOS-arm64.dmg` 附到同一 Release。已有同名文件会保留。手动安装和分栏内更新共用这个 DMG。若打包结构变化，需同步核对[更新器](../src/updates/installer/package.rs)的文件清单。

在 Mac 上可用当前版本的 DMG 验证更新和回滚。测试使用临时副本，不启动应用。

```sh
PANES_TEST_MAC_PACKAGE="$PWD/dist/CodexPanes-macOS-arm64.dmg" MACOSX_DEPLOYMENT_TARGET=13.0 \
  cargo test --release --locked --target aarch64-apple-darwin \
  updates::installer::macos::tests::verify_apple_update_transaction -- --ignored --exact
```

日常测试与 `--check` 使用模拟数据。需要核对 GitHub 实际响应时，可单独运行 `cargo test --release --locked public_release_check -- --ignored --nocapture` 和 `cargo test --release --locked published_binary_matches_release_checksum -- --ignored`。后者下载当前平台的正式版并核对摘要，不安装或运行下载的程序。

[![Made with Slint](https://raw.githubusercontent.com/slint-ui/slint/master/logo/MadeWithSlint-logo-whitebg.png)](https://slint.dev)
