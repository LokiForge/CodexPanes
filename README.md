# Codex Panes

为 Windows 和 Apple 芯片 Mac 上的 Codex 桌面端加一个项目与会话导航浮层。项目和会话各自滚动，点选会话即可在官方客户端里继续对话。

[下载发布版](https://github.com/LokiForge/CodexPanes/releases/latest) · [Windows 使用说明](PluginSource/README.md) · [macOS 使用说明](macOS/README.md) · [构建记录](https://github.com/LokiForge/CodexPanes/actions)

<img src="docs/windows.png" alt="Windows 双栏示例。左侧按不同颜色分区，右侧按日期排列会话。" width="440">

*Windows 界面预览，图中项目、时间和会话均为示例数据。*

## 使用

| 平台 | 下载文件 | 启动 |
| --- | --- | --- |
| Windows 10 / 11 x64 | `CodexPanes-Windows.zip` | 安装 .NET 8 桌面运行时，完整解压并双击 `Open-Panes.cmd` |
| macOS 13+，Apple Silicon | `CodexPanes-macOS-arm64.zip` | 解压并将 `CodexPanes.app` 放入「应用程序」 |

先打开 Codex，再启动分栏。需要从对话中启动时，可按对应平台说明注册随包附带的本地插件，调用 `$codex-panes:open-panes`。

Mac 版仅构建 arm64，使用临时签名，未经 Apple 公证。Windows 版未做商业代码签名。系统可能提示来源未验证，亦可查看下方步骤从源码构建。

- **浏览项目**　单击分区名或项目名称筛选会话。点击箭头折叠分区，右键分区标题选择颜色。鼠标悬停在项目行上可直接新建对话。
- **查找会话**　列表显示项目名称、活动时间和分区颜色。点放大镜按标题或项目名搜索，点「全部」清除筛选。
- **收起与恢复**　点减号后，窗口左边缘中央会留下蓝色「分栏」入口。点它即可恢复。齿轮菜单可调整宽度和上下留白。
- **原生聊天**　窗口只覆盖左侧的一部分，不能自动改变原生侧栏宽度。账号、额度、设置、工具授权和聊天内容仍由 Codex 处理。

## 数据与兼容性

这是独立的社区工具，与 OpenAI 无隶属关系。应用以只读方式查询本机 Codex 索引中的项目、会话标题、时间和归属等元数据，通过 `codex://` 链接请求打开对应会话。它不上传索引，不读取会话正文日志，不修改官方安装文件或更新器。界面偏好保留在本机。

只支持本机可见的记录。项目目录可能跨账号共享，若无法确定会话所属账号，应用会提供本次查看本机全部账号的选项。共享设备上请留意会话标题的可见范围。官方客户端更新后，索引结构、窗口识别或深链行为可能变化。

## 从源码构建

在仓库根目录运行对应命令。两端使用系统原生界面和 SQLite，无第三方运行库依赖。

**Windows**　安装 .NET 8 SDK 后运行 PowerShell 脚本。

```powershell
.\Build.ps1
```

产物位于 `Delivery\` 和 `CodexPanes-Windows.zip`。测试命令见 [构建工作流](.github/workflows/build.yml)。

**macOS**　在 Apple 芯片 Mac 上安装 Xcode 命令行工具后运行。

```sh
bash macOS/build.sh
```

脚本编译 SwiftUI / AppKit 应用，检查架构和签名，生成 `dist/CodexPanes-macOS-arm64.zip`。构建过程中不会启动应用。独立的模拟索引测试保存在 `macOS/tests/CatalogTests.swift`，可按需运行。
