# Codex Panes · Mac 使用说明

适用于 **Apple 芯片 Mac 和 macOS 13 及以上版本**。需要支持 Codex 项目及 `codex://` 链接的本机桌面客户端。Codex Panes 独立运行，不修改官方应用包。

## 下载与安装

已解压到 `CodexPanes.app` 和这份说明时，直接从第 3 步开始。

1. 登录 GitHub，打开 [主分支构建记录](https://github.com/LokiForge/CodexPanes/actions/workflows/build.yml?query=branch%3Amain)，选择一次成功的构建，在页面底部的 **Artifacts** 中下载 **macOS-arm64**。
2. 解压下载的 ZIP，再解压里面的 `CodexPanes-macOS-arm64.zip`。打开 `CodexPanes` 目录。
3. 把 `CodexPanes.app` 拖入「应用程序」，从该位置启动。分栏图标会出现在屏幕顶部菜单栏。
4. 打开 ChatGPT 或 Codex 的项目页面。主窗口位于前台时，分栏会贴靠左侧。切到其他应用或最小化主窗口时自动隐藏。

Mac 包使用本机临时签名，未经 Apple 公证。如果系统阻止打开，请保留系统安全设置。你可以在 Apple 芯片 Mac 上安装 Xcode 命令行工具和原生 Rust 工具链，在仓库根目录执行 `bash macOS/build.sh`。[查看构建说明](https://github.com/LokiForge/CodexPanes/blob/main/docs/development.md)

## 常用操作

- 点分区或项目筛选会话，点「全部」清空搜索和筛选。点会话进入原生对话。项目和会话旁的「等待输入」表示有问题待回答。
- 点放大镜搜索标题或项目名，点搜索结果打开会话。点铅笔新建会话，点齿轮刷新列表，点减号收起分栏。
- 拖动分隔线调整比例，双击还原。窄窗口中点文件夹按钮切换两栏。找不到窗口时，点菜单栏图标 →「显示分栏」。

**归档提醒**　点会话行末的归档盒会立即提交，关联子会话也可能一并归档。归档不会停止任务，继续写入可能造成消息丢失。建议先等重要任务结束。可在原生客户端设置中查找已归档聊天并尝试恢复。

归档时，分栏会将相关写锁文件改名备份。锁备份不含聊天内容。若原窗口把本次归档记录指回失效的旧位置，分栏核对账号、会话、归档时间及文件身份后，只校正这条记录的文件路径，不改正文或归档状态。退出分栏后停止检查。

## 跟随启动与权限

在分栏齿轮中开启「跟随 ChatGPT 启动」。系统如要求批准，请到「系统设置 → 通用 → 登录项」中允许 Codex Panes。下次登录后，它会在菜单栏等待，不会主动打开 ChatGPT。

基本功能无需辅助功能权限，分栏不会主动请求。已有权限时，分栏能测量原生滚动区、跟随原生侧栏收起，并在识别到大图预览等对话框时暂时隐藏。没有权限或客户端未提供相应标记时，位置可能略有偏差，预览避让也可能不生效。

## 更新与移除

- **检查更新**　首次显示分栏后会后台检查 GitHub 正式版，之后约每 24 小时检查一次。发现新版时齿轮旁会有小圆点。也可以在分栏设置中点「检查更新」。检查不发送项目或会话信息。
- **更新**　点「下载新版」用浏览器获取 Apple 芯片安装包。如果只有「查看发布页」，请查看该版的构建链接或自行编译。从菜单栏选择「退出 Codex Panes」，用新版本替换「应用程序」中的同名应用，再重新打开。无需重启 ChatGPT。
- **移除**　先关闭「跟随 ChatGPT 启动」，退出分栏，再将应用移到废纸篓。若已经移除应用，可在系统设置中检查登录项。
- **保留偏好**　分栏比例、排序、折叠状态和配色保存在 `~/Library/Application Support/CodexPanes/layout.json`。首次使用且该文件不存在时，应用会尝试从旧版 UserDefaults 导入偏好。登录项由系统单独管理。

[项目首页](https://github.com/LokiForge/CodexPanes) · [完整使用指南](https://github.com/LokiForge/CodexPanes/blob/main/docs/usage.md) · [反馈问题](https://github.com/LokiForge/CodexPanes/issues)
