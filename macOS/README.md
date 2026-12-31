# Codex Panes for Apple Silicon

需要 Apple 芯片的 Mac、macOS 13 或更新版本，以及支持 `codex://` 链接的 Codex 或 ChatGPT 桌面端。这是独立的第三方应用。

## 直接使用

1. 解压后，将顶层的 `CodexPanes.app` 拖入「应用程序」。
2. 先打开 Codex 主窗口，再启动 Codex Panes。若找不到可贴靠的窗口，分栏会作为独立窗口打开。可通过菜单栏图标重新贴靠。
3. 点击分区或项目筛选会话。点「全部」清空筛选，点会话回到原生客户端。鼠标悬停在项目上可新建会话。右键分区标题可以换色。
4. 按 `⌘K` 或 `⌘F` 搜索，`⌘R` 刷新。按 `Esc` 退出搜索或收起浮层。点击窗口左侧中间的蓝色「分栏」按钮重新展开。要使用原生账号菜单，必要时先手动收起浮层。

构建使用本机临时签名，未使用 Apple Developer ID 签名或公证。macOS 可能阻止直接打开网上下载的应用。可以从仓库检查并在自己的 Apple 芯片 Mac 上构建，保留系统的安全设置。

## 可选的 Codex 启动技能

解压包内的隐藏目录 `.agents` 和 `plugins` 一起构成本地插件源。将完整目录放到固定位置，再在该目录运行以下命令。需要已安装 Codex CLI。

```sh
codex plugin marketplace add .
codex plugin add codex-panes@codex-panes-local
```

在新会话中输入 `$codex-panes:open-panes`。第一次通过技能启动时，会继承本地会话环境。如果已经打开应用，请先退出再通过技能启动，以便使用当前会话的账号。

## 数据范围与移除

应用只读本机项目和会话索引。多账号或旧数据无法确定归属时，可选择仅本次显示本机各账号的标题。项目目录列表可能跨账号共享。切换账号后请退出重启。浮层通过系统窗口位置跟随，不截屏，不注入官方客户端。窗口信息不可用时请使用独立模式。

按 `⌘Q` 退出后移除应用。若安装过技能，可运行 `codex plugin remove codex-panes@codex-panes-local` 和 `codex plugin marketplace remove codex-panes-local` 取消注册。界面偏好保存在本机应用的 UserDefaults 中。
