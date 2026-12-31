# Codex Panes

在 Codex 原生对话旁边，按项目分区查找会话。Windows 和 Apple 芯片 Mac 共用 Rust 会话逻辑与 Slint 界面，系统托盘、菜单栏、窗口定位和会话跳转由各平台负责。

[下载发布版](https://github.com/LokiForge/CodexPanes/releases/latest) · [Windows 使用说明](#跟随-chatgpt-启动) · [macOS 使用说明](macOS/README.md) · [构建记录](https://github.com/LokiForge/CodexPanes/actions)

[![Made with Slint](https://raw.githubusercontent.com/slint-ui/slint/master/logo/MadeWithSlint-logo-whitebg.png)](https://slint.dev)

<img src="docs/windows.png" alt="左侧项目名旁不显示会话数，右侧悬停的会话显示归档按钮，运行中的会话带有旋转圆环。" width="440">

*通过 Slint 离屏渲染生成。项目、时间和会话标题均为示例数据。*

## 使用

| 平台 | 发布文件 | 怎么打开 |
| --- | --- | --- |
| Windows 10 / 11 x64 | [CodexPanes.exe](https://github.com/LokiForge/CodexPanes/releases/latest/download/CodexPanes.exe) | 将 EXE 放到固定目录后双击，无需安装 .NET、Rust 或 WebView2 |
| macOS 13+，Apple Silicon | [GitHub Actions 中的 macOS-arm64](https://github.com/LokiForge/CodexPanes/actions/workflows/build.yml) | 登录 GitHub，选择构建成功的版本，在 Artifacts 下下载并解压，将 CodexPanes.app 拖入「应用程序」 |

分栏与 ChatGPT 或 Codex 桌面端可以按任意顺序打开。分栏贴靠主窗口左侧，保留原生对话、顶部导航和底部账号入口。点击托盘或菜单栏的分栏图标可唤回窗口。平台间不会传输会话或设置。

- 点击分区或项目后，左侧保留原来的配色，会话栏顶部显示当前名称。项目名旁不显示会话数量，分区旁的数字表示项目个数。点击项目栏顶部的「全部」按钮可以清空筛选和搜索，返回完整列表。窄窗口中先点击文件夹按钮打开项目栏。
- 「已置顶」是内置分组。只要有置顶项目，它就显示在自定义分区上方。工作区没有保存置顶顺序时，沿用本机的置顶项目顺序。
- 会话标题下方显示项目名和本地活动时间。点击会话会请求原生客户端打开对应聊天。
- 标题右侧的旋转圆环表示会话有尚未结束的任务。多个会话可以同时显示，完成、失败或中断后圆环消失。搜索和排序时圆环跟随对应会话。
- 点击搜索左侧的书写图标即可新建会话。选中具体项目时使用该项目目录，在「全部」、分区或「无项目」视图下打开原生新建页。悬停在项目行时，仍可点击行末的书写图标直接在该项目中新建。
- 用分区左侧箭头折叠，右键分区名可以换颜色。
- 侧栏宽度和字号自动跟随桌面端。宽度不足时，点文件夹按钮选择项目，选择后切回会话。拖动分隔线调整比例，双击恢复自动比例。
- Windows 分栏下边缘会对齐原生账号及设置栏上沿。即使列表没有滚动条，或下方出现「邀请团队成员」，也会按底栏的实际高度留出空间。暂时无法测量时按双行底栏预留。
- 点击减号收起，点击左侧边缘中央的「分栏」按钮展开。窗口过小时只保留入口，空间恢复后自动恢复展开。手动收起时保持收起。
- 打开会话时分栏保持展开。点击齿轮可以设置跟随启动、排序、刷新、恢复比例或退出分栏。
- 检测到图片预览等覆盖主窗口的大型对话框时，分栏和边缘按钮会暂时隐藏，关闭预览后恢复原状态。Windows 使用 UI Automation，Mac 仅在已有辅助功能授权时检测此类对话框。客户端未提供对话框标记时，分栏可能无法识别遮罩。

## 归档会话

鼠标移到会话上，单击标题右侧的归档盒图标即可直接归档，无需二次确认。运行中的会话保留状态圆环，暂不提供归档按钮。

分栏会核对会话归属和任务状态，通过桌面客户端自带的 Codex 工具调用 [thread/archive](https://learn.chatgpt.com/docs/app-server#archive-a-thread)。关联的子会话也可能一并归档。可在原生客户端的设置中查找已归档聊天并恢复。

若 Codex 明确拒绝归档并报告客户端仍占用会话，分栏会等待最多 70 秒。切换到其他会话有助于客户端释放占用。释放后，分栏重新核对会话和运行状态，再尝试一次。请求超时或结果不明确时不会重复提交。归档失败时保留会话并显示提示。

## 会话运行状态

分栏展开时，程序约每秒只读查询一次本机 `thread_history_1.sqlite`，仅检查当前会话范围内最新一轮的状态和时间信息。圆环跟随 [Codex 的轮次状态](https://github.com/openai/codex/blob/main/codex-rs/app-server-protocol/schema/typescript/v2/TurnStatus.ts)。状态查询不读取消息正文，也不会另起一个 Codex 服务。等待确认或用户回复的任务仍可能显示运行中。

旧版客户端或未同步到本机的会话可能没有状态索引，这时圆环不显示。客户端异常退出可能留下未结束的记录。为减少误报，分栏会忽略已超过 24 小时且最近 24 小时没有新活动的旧任务。

## 跟随 ChatGPT 启动

首次运行时，在分栏齿轮中开启「跟随 ChatGPT 启动」。以后登录系统时，分栏会在 Windows 托盘或 Mac 菜单栏等待。打开或还原 ChatGPT 后分栏会自动显示。关闭或最小化 ChatGPT 时分栏隐藏，保留后台进程。主动退出分栏后，若想在本次登录中恢复，请重新打开分栏程序。

- Windows 只添加当前用户的登录启动项，记录当前 EXE 的完整位置。更新时先退出分栏，再用新版覆盖原文件。移动或删除程序前请先关闭跟随启动。
- Windows 会将分栏放在 ChatGPT 窗口正上方，其他前台应用仍可遮住它。原生侧栏已收起或空间不足时，请尝试展开原生侧栏，或点击「分栏」入口。
- Windows 打开会话时，客户端可能短暂将主窗口置顶。跳转期间分栏会将自己的窗口临时设为主窗口的附属窗口并提前置顶，由 Windows 保持上下顺序，约 0.8 秒后解除。切换到其他应用、隐藏分栏或打开链接失败时会提前解除。若暂时读不到侧栏尺寸，分栏会短暂保持上次测得的位置。
- macOS 使用系统登录项，可能需要在「系统设置 → 通用 → 登录项」中允许。切换到其他应用时分栏隐藏，返回 ChatGPT 后恢复。

| 操作 | Windows | macOS |
| --- | --- | --- |
| 搜索标题或项目名 | Ctrl+K / Ctrl+F | ⌘K / ⌘F |
| 刷新 | Ctrl+R / F5 | ⌘R |
| 新建会话，优先使用选中项目 | Ctrl+N | ⌘N |
| 收起 | Ctrl+M | ⌘M |
| 返回或关闭搜索、颜色面板、设置 | Esc | Esc |

## 跟随外观

分栏读取本机 Codex 的 `config.toml`。深色和浅色分别使用 `desktop.appearanceDarkChromeTheme` 和 `desktop.appearanceLightChromeTheme` 下的背景 `surface`、前景 `ink`、强调色 `accent`、不透明窗口 `opaqueWindows` 和对比度 `contrast`。颜色模式由 `desktop.appearanceTheme` 决定。选择跟随系统时，分栏按系统的浅色或深色模式切换。

开启不透明窗口时，分栏保留配置的背景原色。默认主题的透明模式按桌面端的侧栏图层估算背景。窗口底色层使用 80% 不透明度，侧栏再叠加 50% 的主题背景。分栏不抓屏、不读取壁纸，使用中性底色代替系统材质，无法完全复现壁纸着色和窗口激活效果。

分栏显示时约每秒检查一次配置变化。主要文字直接使用前景原色，强调色用于选中会话、搜索框焦点、开关和展开按钮。项目分区保留各自的配色。

## 数据与兼容性

这是独立的社区工具，与 OpenAI 无隶属关系。分栏以只读方式查询本机索引和外观设置，使用 codex:// 链接打开会话。点击归档时会短暂启动本地 Codex app-server 执行操作。分栏不读取消息正文日志或登录凭据，不上传会话索引，不改官方安装文件或更新器。

启动时直接显示本机项目，无需选择账号。分栏优先使用当前工作区的项目分区。当前工作区未分组时，如果本机只有一套能匹配现有项目的分区，就沿用这套分区和排序。多个布局冲突时不会合并。会话标题按能核对的工作区单独加载。暂时无法确认时仍显示项目，分栏会自动重试。左上角「全部」只清空项目和搜索筛选。

Mac 无需辅助功能权限即可使用分栏，应用不会主动请求该权限。窗口定位只检查结构、控件类型和几何位置。没有可用的原生测量结果时，根据已保存的侧栏宽度、系统缩放和字体估算，可能有少量偏差。客户端更改索引或窗口结构后可能需要更新本工具。

Windows 包未使用商业代码签名。Mac 包使用临时签名，未经 Apple 公证。可审核本仓库后在本机编译。

## 构建

需要 Rust 1.95 或更高版本和系统对应的本地编译工具。使用仓库中的 Cargo.lock。GitHub Actions 的 Win64 构建使用 MSVC 和静态 CRT，SQLite 编译进程序。

**Windows** · 安装 Rust MSVC x64 和 Visual Studio C++ 构建工具。在项目根目录执行以下命令。

~~~powershell
cargo test --release --locked
.\Build.ps1
~~~

产物为 dist/CodexPanes.exe。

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
