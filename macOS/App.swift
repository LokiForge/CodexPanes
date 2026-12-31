import AppKit
import CoreGraphics
import SwiftUI

@main
@MainActor
final class PanesApplication: NSObject, NSApplicationDelegate {
    private let window = PaneWindow()

    static func main() {
        let app = NSApplication.shared
        let delegate = PanesApplication()
        app.delegate = delegate
        app.setActivationPolicy(.regular)
        withExtendedLifetime(delegate) { app.run() }
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        window.start()
    }

    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
        window.reveal()
        return false
    }

    func applicationWillTerminate(_ notification: Notification) {
        window.rememberFrame()
    }
}

// A borderless NSWindow must be able to receive keyboard focus for search.
@MainActor
private final class SidebarWindow: NSWindow {
    override var canBecomeKey: Bool { true }
}

@MainActor
private final class ClickableHost<Content: View>: NSHostingView<Content> {
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
}

private struct EdgeTab: View {
    let expand: () -> Void
    var body: some View {
        Button(action: expand) {
            VStack(spacing: 5) {
                Image(systemName: "sidebar.left").font(.system(size: 16, weight: .semibold))
                Text("分栏").font(.system(size: 11, weight: .semibold))
            }
            .foregroundColor(.white)
            .frame(width: 38, height: 58)
            .background {
                RoundedRectangle(cornerRadius: 11, style: .continuous)
                    .fill(Color(red: 37/255, green: 99/255, blue: 235/255))
                    .padding(.leading, -11)
            }
            .clipped()
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel("展开分栏")
        .help("展开分栏")
    }
}

@MainActor
final class PaneWindow: NSObject, ObservableObject {
    @Published private(set) var compact = false
    @Published private(set) var attached = false
    @Published var width: Double = 440 { didSet { defaults.set(width, forKey: "window.width") } }
    @Published var topGap: Double = 150 { didSet { defaults.set(topGap, forKey: "window.top") } }
    @Published var bottomGap: Double = 88 { didSet { defaults.set(bottomGap, forKey: "window.bottom") } }

    private let defaults = UserDefaults.standard
    private let workspace = NSWorkspace.shared
    private let regularStyle: NSWindow.StyleMask = [.titled, .closable, .miniaturizable, .resizable]
    private lazy var main = SidebarWindow(contentRect: NSRect(x: 0, y: 0, width: 504, height: 700),
                                          styleMask: regularStyle, backing: .buffered, defer: false)
    private lazy var tab = SidebarWindow(contentRect: NSRect(x: 0, y: 0, width: 38, height: 58),
                                         styleMask: .borderless, backing: .buffered, defer: false)
    private var status: NSStatusItem?
    private var host: NSRunningApplication?
    private var timer: Timer?
    private var canExpand = true

    func start() {
        defaults.register(defaults: ["window.width": 440.0, "window.top": 150.0,
                                     "window.bottom": 88.0, "window.attach": true])
        width = min(650, max(344, defaults.double(forKey: "window.width")))
        topGap = min(350, max(48, defaults.double(forKey: "window.top")))
        bottomGap = min(260, max(72, defaults.double(forKey: "window.bottom")))
        // Keep the list mounted when collapsed, so selections, scroll and search survive.
        let content = ClickableHost(rootView: PaneView(window: self))
        content.sizingOptions = []
        main.contentView = content
        main.title = "Codex Panes"
        main.isReleasedWhenClosed = false
        main.isRestorable = false
        main.contentMinSize = NSSize(width: 344, height: 240)
        let edge = ClickableHost(rootView: EdgeTab { [weak self] in self?.toggleCompact() })
        edge.sizingOptions = []
        tab.contentView = edge
        tab.isReleasedWhenClosed = false
        tab.isRestorable = false
        tab.backgroundColor = .clear
        tab.isOpaque = false
        tab.hasShadow = false
        tab.level = .floating
        tab.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .ignoresCycle]
        installMenus()
        workspace.notificationCenter.addObserver(self, selector: #selector(activeAppChanged(_:)),
            name: NSWorkspace.didActivateApplicationNotification, object: nil)
        restoreFrame()
        if defaults.bool(forKey: "window.attach"), connect() { return }
        showStandalone()
    }

    // Only consider registered codex:// handlers matching the OpenAI desktop
    // bundle family and application name. Handle both Codex.app and ChatGPT.app.
    private func clients() -> [URL] {
        guard let probe = URL(string: "codex://threads/new") else { return [] }
        return workspace.urlsForApplications(toOpen: probe).filter { url in
            guard let bundle = Bundle(url: url),
                  let id = bundle.bundleIdentifier?.lowercased(),
                  id.hasPrefix("com.openai.") else { return false }
            let names = [url.deletingPathExtension().lastPathComponent,
                         bundle.executableURL?.lastPathComponent ?? ""]
            return names.contains { ["codex", "chatgpt"].contains($0.lowercased()) }
        }
    }

    // Query geometry only. Never fetch window titles, pixels or accessibility data.
    private func visibleFrame(of app: NSRunningApplication) -> NSRect? {
        guard !app.isTerminated, !app.isHidden, let primary = NSScreen.screens.first,
              let rows = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements],
                  kCGNullWindowID) as? [[String: Any]] else { return nil }
        for row in rows {
            guard (row[kCGWindowOwnerPID as String] as? NSNumber)?.int32Value == app.processIdentifier,
                  (row[kCGWindowLayer as String] as? NSNumber)?.intValue == 0,
                  let bounds = row[kCGWindowBounds as String] as? [String: Any],
                  let rect = CGRect(dictionaryRepresentation: bounds as CFDictionary),
                  rect.width >= 400, rect.height >= 280 else { continue }
            // Quartz starts at the upper left of the primary screen, AppKit at
            // the lower left. Coordinates are already in points on Retina Macs.
            let frame = NSRect(x: rect.minX, y: primary.frame.maxY - rect.maxY,
                               width: rect.width, height: rect.height)
            let anchor = NSPoint(x: frame.minX + 8, y: frame.midY)
            let screens = NSScreen.screens
            let screen = screens.first { $0.frame.contains(anchor) } ?? screens.max {
                let a = $0.frame.intersection(frame), b = $1.frame.intersection(frame)
                return a.width * a.height < b.width * b.height
            }
            guard let visible = screen?.visibleFrame.intersection(frame),
                  visible.width >= 38, visible.height >= 58 else { continue }
            return visible
        }
        return nil
    }

    private func connect() -> Bool {
        let urls = Set(clients().map { $0.resolvingSymlinksInPath() })
        let candidates = workspace.runningApplications.filter { app in
            guard let url = app.bundleURL, app.activationPolicy == .regular else { return false }
            return urls.contains(url.resolvingSymlinksInPath())
        }
        for app in candidates.sorted(by: { $0.isActive && !$1.isActive }) {
            guard let frame = visibleFrame(of: app) else { continue }
            rememberFrame()
            if main.isMiniaturized { main.deminiaturize(nil) }
            main.orderOut(nil)
            host = app
            attached = true
            compact = false
            main.styleMask = .borderless
            main.level = .floating
            main.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .ignoresCycle]
            main.isMovable = false
            main.isOpaque = false
            main.backgroundColor = .clear
            main.hasShadow = true
            let update = Timer(timeInterval: 0.12, target: self, selector: #selector(tick(_:)),
                               userInfo: nil, repeats: true)
            update.tolerance = 0.025
            RunLoop.main.add(update, forMode: .common)
            timer = update
            present(frame, focus: true)
            return true
        }
        return false
    }

    @objc private func tick(_ timer: Timer) {
        guard attached, let host else { return }
        if host.isTerminated {
            disconnect()
            if NSApp.isActive { showStandalone() }
            return
        }
        let front = workspace.frontmostApplication?.processIdentifier
        guard !NSApp.isHidden, front == host.processIdentifier || front == ProcessInfo.processInfo.processIdentifier,
              let frame = visibleFrame(of: host) else {
            if main.isVisible { main.orderOut(nil) }
            if tab.isVisible { tab.orderOut(nil) }
            return
        }
        present(frame, focus: false)
    }

    @objc private func activeAppChanged(_ notification: Notification) {
        if let timer { tick(timer) }
    }

    private func present(_ frame: NSRect, focus: Bool) {
        canExpand = frame.width >= 536 && frame.height >= 352
        if !canExpand && !compact { compact = true }
        let target: NSWindow
        let rect: NSRect
        if compact {
            if main.isVisible { main.orderOut(nil) }
            target = tab
            rect = NSRect(x: frame.minX, y: frame.midY - 29, width: 38, height: 58)
        } else {
            if tab.isVisible { tab.orderOut(nil) }
            target = main
            let w = min(CGFloat(width), frame.width - 186)
            let bottom = min(CGFloat(bottomGap), frame.height - 240 - 42)
            let top = min(CGFloat(topGap), frame.height - 240 - bottom)
            rect = NSRect(x: frame.minX + 6, y: frame.minY + bottom,
                          width: w, height: frame.height - top - bottom)
        }
        if target.frame != rect { target.setFrame(rect, display: true, animate: false) }
        if focus {
            NSApp.activate(ignoringOtherApps: true)
            target.makeKeyAndOrderFront(nil)
        } else if !target.isVisible {
            target.orderFront(nil)
        }
    }

    func setAttached(_ value: Bool) {
        if !value {
            defaults.set(false, forKey: "window.attach")
            disconnect()
            showStandalone()
        } else if attached {
            reveal()
        } else if connect() {
            defaults.set(true, forKey: "window.attach")
        } else {
            showStandalone()
            alert("暂时无法贴靠", "请在当前桌面打开并还原 Codex 或 ChatGPT 主窗口，再选择「贴靠到 Codex」。当前可继续使用独立窗口。")
        }
    }

    private func disconnect() {
        guard attached else { return }
        timer?.invalidate()
        timer = nil
        host = nil
        main.orderOut(nil)
        tab.orderOut(nil)
        compact = false
        attached = false
        main.level = .normal
        main.collectionBehavior = []
        main.styleMask = regularStyle
        main.title = "Codex Panes"
        main.isMovable = true
        main.isOpaque = true
        main.backgroundColor = .windowBackgroundColor
        restoreFrame()
    }

    func rememberFrame() {
        if !attached && !main.isMiniaturized {
            defaults.set(NSStringFromRect(main.frame), forKey: "window.freeFrame")
        }
    }

    private func restoreFrame() {
        if let saved = defaults.string(forKey: "window.freeFrame") {
            let frame = NSRectFromString(saved)
            if frame.width >= 344 && frame.height >= 240,
               let screen = NSScreen.screens.first(where: { $0.visibleFrame.contains(NSPoint(x: frame.midX, y: frame.midY)) }) {
                main.setFrame(main.constrainFrameRect(frame, to: screen), display: false)
                return
            }
        }
        main.center()
    }

    private func showStandalone() {
        if main.isMiniaturized { main.deminiaturize(nil) }
        NSApp.activate(ignoringOtherApps: true)
        main.makeKeyAndOrderFront(nil)
    }

    @objc func reveal() {
        if attached, let host, let frame = visibleFrame(of: host) {
            compact = false
            present(frame, focus: true)
        } else {
            disconnect()
            showStandalone()
        }
    }

    @objc func toggleCompact() {
        guard attached else {
            if main.isMiniaturized || !main.isVisible { showStandalone() }
            else { main.miniaturize(nil) }
            return
        }
        // Explicit collapse leaves the native account menu accessible. No cursor
        // or key monitoring, and following a chat link never collapses the pane.
        guard let host, let frame = visibleFrame(of: host), !compact || canExpand else {
            setAttached(false)
            return
        }
        compact.toggle()
        present(frame, focus: !compact)
    }

    @objc func quit() { NSApp.terminate(nil) }
    @objc private func attach() { setAttached(true) }
    @objc private func detach() { setAttached(false) }

    private func installMenus() {
        let item = NSStatusBar.system.statusItem(withLength: NSStatusItem.squareLength)
        item.button?.image = NSImage(systemSymbolName: "sidebar.left", accessibilityDescription: "Codex Panes")
        item.button?.toolTip = "Codex Panes"
        status = item
        func controls() -> NSMenu {
            let menu = NSMenu()
            func add(_ title: String, _ action: Selector, _ key: String = "") {
                menu.addItem(withTitle: title, action: action, keyEquivalent: key).target = self
            }
            add("显示分栏", #selector(reveal))
            add("收起分栏或最小化", #selector(toggleCompact), "m")
            menu.addItem(.separator())
            add("贴靠到 Codex", #selector(attach))
            add("切换为独立窗口", #selector(detach))
            menu.addItem(.separator())
            add("退出 Codex Panes", #selector(quit), "q")
            return menu
        }
        item.menu = controls()
        let menuBar = NSMenu()
        let appItem = NSMenuItem()
        menuBar.addItem(appItem)
        appItem.submenu = controls()
        let edit = NSMenu(title: "编辑")
        for (label, action, key) in [("撤销", "undo:", "z"), ("重做", "redo:", "Z"),
                                     ("剪切", "cut:", "x"), ("复制", "copy:", "c"),
                                     ("粘贴", "paste:", "v"), ("全选", "selectAll:", "a")] {
            edit.addItem(withTitle: label, action: NSSelectorFromString(action), keyEquivalent: key)
        }
        let editItem = NSMenuItem()
        menuBar.addItem(editItem)
        editItem.submenu = edit
        NSApp.mainMenu = menuBar
    }

    func openChat(_ id: String) {
        guard let uuid = UUID(uuidString: id),
              let url = URL(string: "codex://threads/\(uuid.uuidString.lowercased())") else {
            alert("无法打开会话", "会话编号无效。")
            return
        }
        launch(url)
    }

    func newChat(_ projectID: String) {
        var parts = URLComponents()
        parts.scheme = "codex"
        parts.host = "threads"
        parts.path = "/new"
        if !projectID.isEmpty {
            var directory: ObjCBool = false
            guard projectID.hasPrefix("/"), !projectID.utf8.contains(0),
                  FileManager.default.fileExists(atPath: projectID, isDirectory: &directory), directory.boolValue else {
                alert("项目目录不可用", "请确认本地目录存在，或选择其他项目。")
                return
            }
            parts.queryItems = [URLQueryItem(name: "path", value: projectID)]
            let query = parts.percentEncodedQuery
            parts.percentEncodedQuery = query?.replacingOccurrences(of: "+", with: "%2B")
        }
        guard let url = parts.url else { alert("无法新建会话", "项目路径无效。"); return }
        launch(url)
    }

    private func launch(_ url: URL) {
        let options = clients()
        let running = host?.bundleURL?.resolvingSymlinksInPath()
        guard let desktop = options.first(where: { $0.resolvingSymlinksInPath() == running }) ?? options.first else {
            alert("未找到 Codex", "请先安装并打开支持 codex:// 链接的 Codex 或 ChatGPT 桌面版。")
            return
        }
        workspace.open([url], withApplicationAt: desktop, configuration: NSWorkspace.OpenConfiguration()) {
            [weak self] _, error in
            guard let message = error?.localizedDescription else { return }
            DispatchQueue.main.async { [weak self] in self?.alert("无法打开 Codex", message) }
        }
    }

    private func alert(_ title: String, _ message: String) {
        let notice = NSAlert()
        notice.messageText = title
        notice.informativeText = message
        notice.addButton(withTitle: "好")
        notice.runModal()
    }
}
