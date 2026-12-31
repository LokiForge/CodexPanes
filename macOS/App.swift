import AppKit
import ApplicationServices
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
        app.setActivationPolicy(.accessory)
        withExtendedLifetime(delegate) { app.run() }
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        window.start()
    }

    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
        window.reveal()
        return false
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
    @Published private(set) var theme = PaneTheme()
    @Published private(set) var sidebar: NativeSidebar.Reading = .unavailable
    private let reader = NativeSidebar()
    private var sampling = false
    private var nextSample = Date.distantPast
    private let workspace = NSWorkspace.shared
    private lazy var main = SidebarWindow(contentRect: NSRect(x: 0, y: 0, width: 440, height: 700),
                                          styleMask: .borderless, backing: .buffered, defer: false)
    private lazy var tab = SidebarWindow(contentRect: NSRect(x: 0, y: 0, width: 38, height: 58),
                                         styleMask: .borderless, backing: .buffered, defer: false)
    private let titleBar = NSWindow.frameRect(forContentRect: .zero, styleMask: .titled).height
    private var status: NSStatusItem?
    private var host: NSRunningApplication?
    private var collapsedByUser = false
    private var nextLookup = Date.distantPast

    func start() {
        // Keep the list mounted when collapsed, so selections, scroll and search survive.
        let content = ClickableHost(rootView: PaneView(window: self))
        content.sizingOptions = []
        main.contentView = content
        main.title = "Codex Panes"
        configure(main)
        let edge = ClickableHost(rootView: EdgeTab { [weak self] in self?.toggleCompact() })
        edge.sizingOptions = []
        tab.contentView = edge
        configure(tab)
        installMenus()
        workspace.notificationCenter.addObserver(self, selector: #selector(activeAppChanged(_:)),
            name: NSWorkspace.didActivateApplicationNotification, object: nil)
        let update = Timer(timeInterval: 0.12, target: self, selector: #selector(updatePosition(_:)),
                           userInfo: nil, repeats: true)
        update.tolerance = 0.025
        RunLoop.main.add(update, forMode: .common)
        Task { [weak self] in
            var initial = true
            while let self {
                if initial || self.main.isVisible || self.tab.isVisible {
                    let theme = await Task.detached(priority: .utility) { PaneTheme.read() }.value
                    if self.theme != theme { self.theme = theme }
                    if initial { self.reveal() }
                    initial = false
                }
                do { try await Task.sleep(nanoseconds: 1_000_000_000) } catch { return }
            }
        }
    }

    private func configure(_ window: NSWindow) {
        window.isReleasedWhenClosed = false
        window.isRestorable = false
        window.isMovable = false
        window.backgroundColor = .clear
        window.isOpaque = false
        window.hasShadow = false
        window.level = .floating
        window.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .ignoresCycle]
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

    // Use the original host bounds for AX matching, even when part of the
    // host is off-screen or the Dock is showing on a different display.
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
            guard NSScreen.screens.contains(where: { $0.frame.intersects(frame) }) else { continue }
            return frame
        }
        return nil
    }

    // A missing or minimized client never turns the pane into a separate
    // window. Keep the menu item alive and reconnect when the client returns.
    private func findClient() -> NSRunningApplication? {
        let urls = Set(clients().map { $0.resolvingSymlinksInPath() })
        let candidates = workspace.runningApplications.filter { app in
            guard let url = app.bundleURL, app.activationPolicy == .regular else { return false }
            return urls.contains(url.resolvingSymlinksInPath())
        }
        return candidates.first(where: \.isActive) ?? candidates.first
    }

    @objc private func updatePosition(_ timer: Timer) { tick() }

    private func tick() {
        if host?.isTerminated != false, Date() >= nextLookup {
            nextLookup = Date().addingTimeInterval(2)
            host = findClient()
        }
        let front = workspace.frontmostApplication?.processIdentifier
        guard let host, !NSApp.isHidden,
              front == host.processIdentifier || front == ProcessInfo.processInfo.processIdentifier,
              let frame = visibleFrame(of: host) else {
            if main.isVisible { main.orderOut(nil) }
            if tab.isVisible { tab.orderOut(nil) }
            return
        }
        present(frame, focus: false)
    }

    @objc private func activeAppChanged(_ notification: Notification) {
        nextLookup = .distantPast
        tick()
    }

    private func sampleSidebar(in frame: NSRect) {
        guard !sampling, Date() >= nextSample, let pid = host?.processIdentifier,
              let primary = NSScreen.screens.first else { return }
        let target = CGRect(x: frame.minX, y: primary.frame.maxY - frame.maxY,
                            width: frame.width, height: frame.height)
        sampling = true
        Task {
            let result = await reader.read(pid: pid, window: target)
            sampling = false
            guard pid == host?.processIdentifier else { return }
            let cooldown: TimeInterval
            switch result {
            case .needsAccess: cooldown = 2
            case .hidden, .unavailable: cooldown = 0.5
            case .measured: cooldown = 0
            }
            nextSample = Date().addingTimeInterval(cooldown)
            if sidebar != result {
                sidebar = result
                // Apply the new geometry immediately, without taking focus.
                nextSample = max(nextSample, Date().addingTimeInterval(0.05))
                tick()
            }
        }
    }

    func requestSidebarAccess() {
        let options = [kAXTrustedCheckOptionPrompt.takeUnretainedValue() as String: true]
        _ = AXIsProcessTrustedWithOptions(options as CFDictionary)
    }

    private func present(_ frame: NSRect, focus: Bool) {
        sampleSidebar(in: frame)
        let layout: PaneLayout
        switch sidebar {
        case .measured(let measured):
            layout = measured
        case .hidden:
            if main.isVisible { main.orderOut(nil) }
            if tab.isVisible { tab.orderOut(nil) }
            return
        case .needsAccess, .unavailable:
            layout = PaneLayout.automatic(hostWidth: frame.width, sidebarWidth: theme.sidebarWidth,
                                          scale: theme.scale, titleBar: titleBar)
        }
        let screen = NSScreen.screens.first { $0.frame.contains(NSPoint(x: frame.minX + 1, y: frame.midY)) }
        let fitted = layout.fitted(to: frame, backingScale: screen?.backingScaleFactor ?? 1)
        let collapse = collapsedByUser || fitted == nil
        if compact != collapse { compact = collapse }
        let target: NSWindow
        let rect: NSRect
        if !compact, let fitted {
            if tab.isVisible { tab.orderOut(nil) }
            target = main
            rect = fitted
        } else {
            if main.isVisible { main.orderOut(nil) }
            target = tab
            rect = NSRect(x: frame.minX, y: frame.midY - 29, width: 38, height: 58)
        }
        if target.frame != rect { target.setFrame(rect, display: true, animate: false) }
        if focus {
            NSApp.activate(ignoringOtherApps: true)
            target.makeKeyAndOrderFront(nil)
        } else if !target.isVisible {
            target.orderFront(nil)
        }
    }

    @objc func reveal() {
        collapsedByUser = false
        if host?.isTerminated != false { host = findClient() }
        if let host, let frame = visibleFrame(of: host) {
            present(frame, focus: true)
        } else {
            tick()
            if let host { host.activate(options: [.activateAllWindows]) }
        }
    }

    @objc func toggleCompact() {
        guard let host, let frame = visibleFrame(of: host) else { return }
        collapsedByUser = !compact
        present(frame, focus: !collapsedByUser)
    }

    @objc func quit() { NSApp.terminate(nil) }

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
            add("展开或收起分栏", #selector(toggleCompact), "m")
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
