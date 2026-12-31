# Codex Panes

在 Codex 原生对话旁边，按项目分区查找会话。Windows 和 Apple 芯片 Mac 共用 Rust 会话逻辑与 Slint 界面，系统托盘、菜单栏、窗口定位和会话跳转由各平台负责。

[下载发布版](https://github.com/LokiForge/CodexPanes/releases/latest) · [Windows 使用说明](PluginSource/README.md) · [macOS 使用说明](macOS/README.md) · [构建记录](https://github.com/LokiForge/CodexPanes/actions)

[![Made with Slint](https://raw.githubusercontent.com/slint-ui/slint/master/logo/MadeWithSlint-logo-whitebg.png)](https://slint.dev)

<img src="docs/windows.png" alt="共用界面示例，左侧项目分区，右侧为会话列表。" width="440">

*通过 Slint 离屏渲染生成。项目、时间和会话标题均为示例数据。*

## 使用

| 平台 | 发布文件 | 怎么打开 |
| --- | --- | --- |
| Windows 10 / 11 x64 | CodexPanes.exe | 双击单个 EXE，无需安装 .NET、Rust、WebView2 或插件 |
| Windows 可选启动技能 | CodexPanes-Windows-plugin.zip | 完整解压后注册本地插件，可通过 $codex-panes:open-panes 启动 |
| macOS 13+，Apple Silicon | CodexPanes-macOS-arm64.zip | 解压并将顶层 CodexPanes.app 拖入「应用程序」 |

先打开 Codex 或支持 Codex 的 ChatGPT 桌面端，再启动分栏。浮层跟随前台主窗口，尽量保留顶部导航和底部账号入口。需要时，点击托盘或菜单栏的分栏图标可唤回窗口。平台间不会传输会话或设置。

- 按分区或项目筛选，点击「全部」返回完整列表。标题下方显示项目名和本地活动时间。点击会话会请求原生客户端打开对应聊天。
- 用分区左侧箭头折叠，右键分区名可以换颜色。鼠标悬停在某个项目上，点击书写图标即可在那个目录新建会话。
- 侧栏宽度和字号自动跟随桌面端。宽度不足时，点文件夹按钮选择项目，选择后切回会话。拖动分隔线调整比例，双击恢复自动比例。
- 点击减号收起，点击左侧边缘中央的蓝色「分栏」按钮展开。窗口过小时只保留入口，空间恢复后自动恢复展开。手动收起时保持收起。
- 打开齿轮可以排序、刷新、恢复比例、设置点击后是否收起，或退出分栏。

| 操作 | Windows | macOS |
| --- | --- | --- |
| 搜索标题或项目名 | Ctrl+K / Ctrl+F | ⌘K / ⌘F |
| 刷新 | Ctrl+R / F5 | ⌘R |
| 在选中项目中新建 | Ctrl+N | ⌘N |
| 收起 | Ctrl+M | ⌘M |
| 返回或关闭搜索、颜色面板、设置 | Esc | Esc |

## 数据与兼容性

这是独立的社区工具，与 OpenAI 无隶属关系。它只读本机 Codex 索引和外观设置，使用 codex:// 链接请求打开原会话，不读取消息正文日志或登录凭据，不上传会话索引，不改官方安装文件或更新器。项目目录列表可能跨账号共享。无法确定会话账号时，应用会询问是否仅本次查看本机全部账号的标题。切换账号后请退出并重新启动。

窗口定位使用系统公开的窗口和辅助功能接口，只检查结构、控件类型和几何位置。没有可用的原生测量结果时，根据已保存的侧栏宽度、系统缩放和字体估算，可能有少量偏差。macOS 可在操作系统中授权辅助功能以改进识别。客户端更改索引或窗口结构后可能需要更新本工具。

Windows 包未使用商业代码签名。Mac 包使用临时签名，未经 Apple 公证。可审核本仓库后在本机编译。

## 构建 2.0

需要 Rust 1.95 或更高版本和系统对应的本地编译工具。使用仓库中的 Cargo.lock。Win64 发行构建使用 MSVC 和静态 CRT，SQLite 编译进程序。

**Windows** · 安装 Rust MSVC x64 和 Visual Studio C++ 构建工具。在项目根目录执行以下命令。

~~~powershell
cargo test --release --locked
.\Build.ps1
~~~

产物为 dist/CodexPanes.exe 和可选的 dist/CodexPanes-Windows-plugin.zip。

**Apple 芯片 Mac** · 安装 Xcode 命令行工具与原生 Rust 工具链，然后执行以下命令。

~~~sh
bash macOS/build.sh
~~~

构建目标只有 aarch64-apple-darwin。脚本生成 dist/CodexPanes-macOS-arm64.zip，不启动应用。

## 开发与验证

- ui/ 存放共享 Slint 界面。src/ 存放分区、筛选、索引、外观、偏好和布局。
- src/platform/ 与 macOS/Bridge.m 处理系统 API。macOS/tools/Icon.swift 只用于生成构建时图标。
- shared/layout-cases.json 固定了窄栏、比例和缩放的边界条件。cargo test 也会用内存数据库验证会话归属和排序。
- 运行 CodexPanes.exe --check 输出目录，用模拟数据离屏验证点击和渲染，不打开任何真实会话。

界面由 [Slint](https://slint.dev) 实现，依赖信息见 Cargo.toml 与 Cargo.lock。
