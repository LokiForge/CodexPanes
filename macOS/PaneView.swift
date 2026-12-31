import AppKit
import SwiftUI

// Keep Codex's appearance hints separate from the panel's local preferences.
private struct PaneTheme: Equatable, Sendable {
    var mode = "system"
    var rgb: [String: Int] = [:]

    static func read() -> Self {
        let configuredHome = ProcessInfo.processInfo.environment["CODEX_HOME"] ?? ""
        let home = configuredHome.isEmpty
            ? FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent(".codex")
            : URL(fileURLWithPath: configuredHome, isDirectory: true)
        let file = home.appendingPathComponent("config.toml")
        guard let info = try? file.resourceValues(forKeys: [.fileSizeKey, .isRegularFileKey]),
              info.isRegularFile == true, let bytes = info.fileSize, bytes < 8_388_608,
              let source = try? String(contentsOf: file, encoding: .utf8) else { return Self() }
        var result = Self()
        var prefix = ""
        for part in source.split(whereSeparator: \.isNewline) {
            guard part.utf8.count <= 256 else { continue }
            let line = part.trimmingCharacters(in: .whitespaces)
            if line.hasPrefix("[") {
                prefix = line.dropFirst().prefix { $0 != "]" }
                    .filter { !$0.isWhitespace && $0 != "\"" && $0 != "'" }.lowercased() + "."
                continue
            }
            guard (prefix.isEmpty || prefix.hasPrefix("desktop.")), let split = line.firstIndex(of: "=") else { continue }
            let key = prefix + line[..<split].trimmingCharacters(in: .whitespaces).lowercased()
            guard key == "desktop.appearancetheme" || key.hasPrefix("desktop.appearancedarkchrometheme.")
                    || key.hasPrefix("desktop.appearancelightchrometheme.") else { continue }
            let rhs = line[line.index(after: split)...].trimmingCharacters(in: .whitespaces)
            guard let quote = rhs.first, quote == "\"" || quote == "'",
                  let end = rhs.dropFirst().firstIndex(of: quote) else { continue }
            let value = rhs[rhs.index(after: rhs.startIndex)..<end].lowercased()
            if key == "desktop.appearancetheme", ["system", "light", "dark"].contains(value) {
                result.mode = value
            } else if (key.hasSuffix(".surface") || key.hasSuffix(".ink")), value.count == 7,
                      value.first == "#", let color = Int(value.dropFirst(), radix: 16) {
                result.rgb[key] = color
            }
        }
        return result
    }

    func palette(_ preference: String, system: ColorScheme) -> PanePalette {
        let resolved = preference == "auto" ? mode : preference
        let dark = resolved == "dark" || (resolved != "light" && system == .dark)
        let key = dark ? "desktop.appearancedarkchrometheme." : "desktop.appearancelightchrometheme."
        let bg = rgb[key + "surface"] ?? (dark ? 0x111111 : 0xffffff)
        var fg = rgb[key + "ink"] ?? (dark ? 0xfcfcfc : 0x111111)
        func luma(_ c: Int) -> Double {
            let red = Double((c >> 16) & 255) * 0.213
            let green = Double((c >> 8) & 255) * 0.715
            return red + green + Double(c & 255) * 0.072
        }
        if abs(luma(fg) - luma(bg)) < 100 { fg = luma(bg) > 128 ? 0x111111 : 0xfcfcfc }
        return PanePalette(dark: dark, background: Color(paneRGB: bg, shade: dark ? 0.94 : 0.977),
                           ink: Color(paneRGB: fg))
    }
}

private extension Color {
    init(paneRGB value: Int, shade: Double = 1) {
        func channel(_ shift: Int) -> Double { Double((value >> shift) & 255) / 255 * shade }
        self.init(.sRGB, red: channel(16), green: channel(8), blue: channel(0), opacity: 1)
    }
}

private struct PanePalette {
    let dark: Bool
    let background: Color
    let ink: Color
    var text: Color { ink.opacity(0.82) }
    var muted: Color { ink.opacity(0.59) }
    var line: Color { ink.opacity(0.10) }
    var field: Color { ink.opacity(0.055) }
    var selected: Color { ink.opacity(0.095) }
}

private struct PaneSwatch: Identifiable {
    let id: String
    let label: String
    let dark: Int
    let light: Int
    func ink(_ palette: PanePalette) -> Color { Color(paneRGB: palette.dark ? dark : light) }

    static let choices = [
        Self(id: "gray", label: "灰色", dark: 0xbcc1ca, light: 0x555e69),
        Self(id: "blue", label: "蓝色", dark: 0x8ab4f8, light: 0x185abc),
        Self(id: "red", label: "红色", dark: 0xf28b82, light: 0xb3261e),
        Self(id: "yellow", label: "黄色", dark: 0xfdd663, light: 0x805900),
        Self(id: "green", label: "绿色", dark: 0x81c995, light: 0x137333),
        Self(id: "pink", label: "粉色", dark: 0xf8a7cf, light: 0xaf236b),
        Self(id: "purple", label: "紫色", dark: 0xc4a1fa, light: 0x7139b8),
        Self(id: "cyan", label: "青色", dark: 0x71d7cb, light: 0x007369),
        Self(id: "orange", label: "橙色", dark: 0xffb071, light: 0xae4d00)
    ]
    static let order = ["blue", "orange", "purple", "pink", "green", "red", "yellow", "cyan"]
}

private struct PaneGroup: Identifiable {
    let id: String
    let name: String
    let collapsed: Bool
    let projects: [PaneProject]
}

// Build display strings and group lookups off the UI thread, once per snapshot.
private struct PaneIndex {
    struct Row: Identifiable {
        let id: String
        let title: String
        let projectID: String
        let projectName: String
        let sectionID: String
        let day: String
        let clock: String
        let fullDate: String
        var showDay = false
    }

    var groups: [PaneGroup] = []
    var rows: [Row] = []
    var counts: [String: Int] = [:]
    var projects: [String: PaneProject] = [:]
    var source: PaneSnapshot?
    var day = Date.distantPast

    init() {}

    init(snapshot: PaneSnapshot) {
        source = snapshot
        let calendar = Calendar.current
        day = calendar.startOfDay(for: Date())
        let yesterday = calendar.date(byAdding: .day, value: -1, to: day)
        let grouped = Dictionary(grouping: snapshot.projects, by: \.sectionID)
        var seen = Set<String>()
        for project in snapshot.projects {
            projects[project.id] = project
            if seen.insert(project.sectionID).inserted {
                groups.append(PaneGroup(id: project.sectionID, name: project.sectionName,
                                        collapsed: project.collapsed, projects: grouped[project.sectionID] ?? []))
            }
        }
        let formatter = DateFormatter()
        formatter.locale = Locale(identifier: "zh_CN")
        formatter.calendar = calendar
        formatter.dateFormat = "yyyy-MM-dd HH:mm"
        var previous: Date?
        var label = ""
        for chat in snapshot.chats {
            guard let project = projects[chat.projectID] else { continue }
            let date = calendar.startOfDay(for: chat.updatedAt)
            if previous != date {
                previous = date
                let parts = calendar.dateComponents([.year, .month, .day], from: date)
                let year = calendar.isDate(date, equalTo: day, toGranularity: .year) ? "" : "\(parts.year ?? 0) 年 "
                label = year + "\(parts.month ?? 0) 月 \(parts.day ?? 0) 日"
                if day == date { label = "今天" }
                if yesterday == date { label = "昨天" }
            }
            let full = formatter.string(from: chat.updatedAt)
            rows.append(Row(id: chat.id, title: chat.title.replacingOccurrences(of: "\n", with: " "),
                            projectID: project.id, projectName: project.name, sectionID: project.sectionID,
                            day: label, clock: String(full.suffix(5)), fullDate: full))
            counts[project.id, default: 0] += 1
        }
    }
}

private enum PaneFilter: Hashable {
    case all
    case project(String)
    case group(String)
}

private enum PaneRead {
    case success(PaneIndex)
    case unchanged
    case account
    case failure

    static func load(previous: PaneSnapshot?, day: Date, includeAll: Bool) -> Self {
        do {
            let data = try PaneCatalog.read(includeAllLocal: includeAll)
            if let old = previous, old.projects == data.projects, old.chats == data.chats,
               Calendar.current.isDateInToday(day) { return .unchanged }
            return .success(PaneIndex(snapshot: data))
        } catch PaneCatalogError.accountRequired {
            return .account
        } catch {
            return .failure
        }
    }
}

@MainActor
struct PaneView: View {
    @ObservedObject var window: PaneWindow
    @Environment(\.colorScheme) private var systemScheme
    @AppStorage("panes.theme") private var themeChoice = "auto"
    @AppStorage("panes.projectWidth") private var projectWidth: Double = 168
    @AppStorage("panes.oldestFirst") private var oldestFirst = false
    @AppStorage("panes.collapseOnOpen") private var collapseOnOpen = false
    @State private var folds = UserDefaults.standard.dictionary(forKey: "panes.folds") as? [String: Bool] ?? [:]
    @State private var colors = UserDefaults.standard.dictionary(forKey: "panes.colors") as? [String: String] ?? [:]
    @State private var automatic = UserDefaults.standard.dictionary(forKey: "panes.autoColors") as? [String: String] ?? [:]
    @State private var index = PaneIndex()
    @State private var theme = PaneTheme()
    @State private var visible: [PaneIndex.Row] = []
    @State private var active: String?
    @State private var filter = PaneFilter.all
    @State private var searching = false
    @State private var term = ""
    @State private var settings = false
    @State private var loading = false
    @State private var accountRequired = false
    @State private var includeAll = false
    @State private var failed = false
    @State private var lastRefresh: Date?
    @State private var overProject: String?
    @State private var overGroup: String?
    @State private var overChat: String?
    @GestureState private var dragging: CGFloat = 0
    @FocusState private var searchFocused: Bool

    private var palette: PanePalette { theme.palette(themeChoice, system: systemScheme) }

    var body: some View {
        ZStack {
            palette.background
            if accountRequired {
                accountPrompt
            } else {
                columns
            }
            if settings { preferences.background(palette.background) }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .font(.system(size: 13))
        .foregroundColor(palette.text)
        .environment(\.colorScheme, palette.dark ? .dark : .light)
        .background(shortcuts)
        .onChange(of: term) { _ in filterChats() }
        .onChange(of: filter) { _ in filterChats() }
        .onChange(of: oldestFirst) { _ in filterChats() }
        .onExitCommand { escape() }
        .task(id: window.compact) {
            guard !window.compact else { return }
            while !Task.isCancelled {
                if !accountRequired { await reload() }
                do { try await Task.sleep(nanoseconds: 8_000_000_000) } catch { return }
            }
        }
        .task(id: window.compact) {
            guard !window.compact else { return }
            while !Task.isCancelled {
                let next = await Task.detached(priority: .utility) { PaneTheme.read() }.value
                if next != theme { theme = next }
                do { try await Task.sleep(nanoseconds: 2_000_000_000) } catch { return }
            }
        }
    }

    private func reload() async {
        guard !loading else { return }
        loading = true
        let previous = index.source
        let day = index.day
        let local = includeAll
        let result = await Task.detached(priority: .userInitiated) {
            PaneRead.load(previous: previous, day: day, includeAll: local)
        }.value
        loading = false
        switch result {
        case .account:
            accountRequired = true
            index = PaneIndex()
            visible = []
            active = nil
            select(.all)
            settings = false
            failed = false
            return
        case .failure:
            failed = true
            return
        case .success(let data):
            updateAutomaticColors(data.groups)
            index = data
            switch filter {
            case .project(let id) where data.projects[id] == nil: select(.all)
            case .group(let id) where !data.groups.contains(where: { $0.id == id }): select(.all)
            default: break
            }
            if let id = active, !data.rows.contains(where: { $0.id == id }) { active = nil }
            filterChats()
        case .unchanged: break
        }
        accountRequired = false
        failed = false
        lastRefresh = Date()
    }

    private func updateAutomaticColors(_ groups: [PaneGroup]) {
        var next = automatic
        var used = Set<String>()
        let order = PaneSwatch.order
        for group in groups where group.id.hasPrefix("custom:") {
            if next[group.id] == nil {
                next[group.id] = order.first { !used.contains($0) && !next.values.contains($0) }
                    ?? order.first { !used.contains($0) } ?? order[next.count % order.count]
            }
            if let id = colors[group.id] ?? next[group.id] { used.insert(id) }
        }
        if automatic != next {
            automatic = next
            UserDefaults.standard.set(next, forKey: "panes.autoColors")
        }
    }

    private func swatch(_ id: String) -> PaneSwatch {
        let fallback = id == "projects" ? "cyan" : (id == "pinned" ? "yellow" : "gray")
        let key = colors[id] ?? automatic[id] ?? fallback
        return PaneSwatch.choices.first { $0.id == key } ?? PaneSwatch.choices[0]
    }

    private func select(_ next: PaneFilter) {
        filter = next
        closeSearch()
    }

    private func showSearch() {
        guard !accountRequired else { return }
        settings = false
        searching = true
        DispatchQueue.main.async { searchFocused = true }
    }

    private func closeSearch() {
        searchFocused = false
        term = ""
        searching = false
    }

    private func escape() {
        if settings { settings = false }
        else if searching { closeSearch() }
        else if window.attached { window.toggleCompact() }
    }

    private func openChat(_ row: PaneIndex.Row) {
        active = row.id
        window.openChat(row.id)
        if collapseOnOpen && window.attached && !window.compact { window.toggleCompact() }
    }

    private func createChat(_ id: String) {
        guard !id.isEmpty else { return }
        window.newChat(id)
        if collapseOnOpen && window.attached && !window.compact { window.toggleCompact() }
    }

    private var shortcuts: some View {
        ZStack {
            Button("", action: showSearch).keyboardShortcut("f", modifiers: .command)
            Button("", action: showSearch).keyboardShortcut("k", modifiers: .command)
            Button("") { Task { await reload() } }.keyboardShortcut("r", modifiers: .command)
            Button("") {
                if case .project(let id) = filter { createChat(id) }
            }
            .keyboardShortcut("n", modifiers: .command)
            .disabled(settings || accountRequired || searching)
        }
        .buttonStyle(.plain)
        .frame(width: 0, height: 0)
        .clipped()
        .accessibilityHidden(true)
        .disabled(window.compact)
    }

    private var columns: some View {
        GeometryReader { proxy in
            let limit = max(118, min(480, proxy.size.width - 203))
            let start = min(max(118, CGFloat(projectWidth)), limit)
            HStack(spacing: 0) {
                projectList.frame(width: min(limit, max(118, start + dragging)))
                divider(start, limit: limit).zIndex(1)
                conversationList
            }
        }
        .opacity(settings ? 0 : 1)
        .allowsHitTesting(!settings)
        .accessibilityHidden(settings)
    }

    private func divider(_ start: CGFloat, limit: CGFloat) -> some View {
        let gesture = DragGesture(minimumDistance: 2, coordinateSpace: .global)
            .updating($dragging) { value, offset, _ in offset = value.translation.width }
            .onEnded { value in projectWidth = Double(min(limit, max(118, start + value.translation.width))) }
        return palette.line.frame(width: 1)
            .overlay {
                Color.clear.frame(width: 7).contentShape(Rectangle())
                    .onTapGesture(count: 2) { projectWidth = 168 }
                    .gesture(gesture)
                    .onHover { over in (over ? NSCursor.resizeLeftRight : NSCursor.arrow).set() }
                    .help("拖动调整分栏宽度，双击恢复")
            }
    }

    private var projectList: some View {
        ScrollView {
            LazyVStack(spacing: 11) {
                ForEach(index.groups) { group in
                    let folded = folds[group.id] ?? group.collapsed
                    VStack(spacing: 0) {
                        if !group.id.isEmpty { groupHeader(group, folded: folded) }
                        if !folded || group.id.isEmpty {
                            ForEach(group.projects) { project in projectRow(project) }
                        }
                    }
                }
            }
            .padding(.horizontal, 7)
            .padding(.vertical, 8)
        }
    }

    private func groupHeader(_ group: PaneGroup, folded: Bool) -> some View {
        let color = swatch(group.id).ink(palette)
        let focused = filter == .group(group.id) || (folded && group.projects.contains { filter == .project($0.id) })
        let opacity = overGroup == group.id ? 0.22 : (palette.dark ? 0.15 : 0.105)
        return HStack(spacing: 0) {
            Button {
                folds[group.id] = !folded
                UserDefaults.standard.set(folds, forKey: "panes.folds")
            } label: {
                Image(systemName: folded ? "chevron.right" : "chevron.down")
                    .font(.system(size: 10, weight: .semibold))
                    .frame(width: 25, height: 34).contentShape(Rectangle())
            }
            .help((folded ? "展开" : "折叠") + group.name)
            Button { select(.group(group.id)) } label: {
                HStack(spacing: 4) {
                    Text(group.name).fontWeight(.semibold).lineLimit(1)
                    Spacer(minLength: 0)
                    Text(String(group.projects.count)).font(.system(size: 11)).monospacedDigit()
                }
                .padding(.trailing, 9).frame(height: 34).contentShape(Rectangle())
            }
            .help("查看「\(group.name)」的全部会话，右键更改颜色")
        }
        .buttonStyle(.plain)
        .foregroundColor(focused ? palette.background : color)
        .background(color.opacity(focused ? 1 : opacity), in: RoundedRectangle(cornerRadius: 8))
        .onHover { over in overGroup = over ? group.id : nil }
        .contextMenu { colorMenu(group.id) }
    }

    @ViewBuilder
    private func colorMenu(_ id: String) -> some View {
        ForEach(PaneSwatch.choices) { choice in
            Button {
                colors[id] = choice.id
                UserDefaults.standard.set(colors, forKey: "panes.colors")
            } label: {
                Label {
                    Text(choice.label)
                } icon: {
                    Image(systemName: swatch(id).id == choice.id ? "checkmark.circle.fill" : "circle.fill")
                        .symbolRenderingMode(.palette).foregroundStyle(choice.ink(palette))
                }
            }
        }
        Divider()
        Button("自动配色") {
            colors.removeValue(forKey: id)
            UserDefaults.standard.set(colors, forKey: "panes.colors")
        }
    }

    private func projectRow(_ project: PaneProject) -> some View {
        let hovered = overProject == project.id
        let selected = filter == .project(project.id)
        let color = swatch(project.sectionID).ink(palette)
        let count = index.counts[project.id] ?? 0
        return HStack(spacing: 0) {
            if !project.sectionID.isEmpty {
                color.opacity(0.75).frame(width: 1.5).padding(.leading, 12).padding(.trailing, 6)
            }
            HStack(spacing: 0) {
                Button { select(.project(project.id)) } label: {
                    HStack(spacing: 0) {
                        Text(project.name).lineLimit(1).truncationMode(.tail)
                            .fontWeight(selected ? .semibold : .regular)
                        Spacer(minLength: 0)
                        if !hovered || project.id.isEmpty {
                            Text(String(count)).font(.system(size: 11)).monospacedDigit()
                                .foregroundColor(palette.muted).padding(.leading, 4).padding(.trailing, 9)
                        }
                    }
                    .padding(.leading, 9)
                    .frame(height: 33).contentShape(Rectangle())
                }
                .help(project.name + " · \(count) 条会话" + (project.id.isEmpty ? "" : "\n" + project.id))
                if hovered && !project.id.isEmpty {
                    icon("square.and.pencil", help: "在「\(project.name)」中新建会话") { createChat(project.id) }
                }
            }
            .background(selected ? palette.selected : (hovered ? palette.field : Color.clear),
                        in: RoundedRectangle(cornerRadius: 7))
        }
        .buttonStyle(.plain)
        .contentShape(Rectangle())
        .onHover { over in overProject = over ? project.id : nil }
    }

    private func filterChats() {
        let keyword = term.trimmingCharacters(in: .whitespacesAndNewlines)
        var previous = ""
        var result: [PaneIndex.Row] = []
        let source = oldestFirst ? Array(index.rows.reversed()) : index.rows
        for var row in source {
            switch filter {
            case .project(let id) where row.projectID != id: continue
            case .group(let id) where row.sectionID != id: continue
            default: break
            }
            if !keyword.isEmpty && !row.title.localizedCaseInsensitiveContains(keyword)
                && !row.projectName.localizedCaseInsensitiveContains(keyword) { continue }
            row.showDay = previous != row.day
            previous = row.day
            result.append(row)
        }
        visible = result
    }

    private var conversationList: some View {
        VStack(spacing: 0) {
            toolbar
            if failed && index.source != nil {
                HStack(spacing: 6) {
                    Text("同步失败，保留上次列表").font(.caption).foregroundColor(palette.muted)
                    Spacer(minLength: 0)
                    retryButton
                }
                .padding(8)
            }
            if visible.isEmpty {
                emptyState
            } else {
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 1) {
                        ForEach(visible) { row in
                            if row.showDay {
                                Text(row.day).font(.system(size: 11)).foregroundColor(palette.muted)
                                    .padding(.leading, 9).padding(.top, 8).padding(.bottom, 5)
                            }
                            conversationRow(row)
                        }
                    }
                    .padding(.leading, 8)
                    .padding(.trailing, 13)
                    .padding(.bottom, 14)
                }
                .id(filter).id(term).id(oldestFirst)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
    }

    private var toolbar: some View {
        HStack(spacing: 3) {
            Button { select(.all) } label: {
                HStack(spacing: 6) {
                    Text("全部").font(.system(size: 13, weight: .semibold))
                    Text(String(index.rows.count)).font(.system(size: 11))
                        .monospacedDigit().foregroundColor(palette.muted)
                }
                .fixedSize().padding(.leading, 6).padding(.trailing, 4)
                .frame(height: 31).contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .help("清除筛选，显示全部会话")
            if searching {
                searchField
            } else {
                Spacer(minLength: 0)
                icon("magnifyingglass", help: "搜索会话或项目（⌘F / ⌘K）", action: showSearch)
                icon("gearshape", help: "分栏设置") { settings = true }
                icon("minus", help: window.attached ? "收起分栏（Esc）" : "最小化") { window.toggleCompact() }
            }
        }
        .padding(.horizontal, 9)
        .frame(height: 50)
    }

    private func icon(_ symbol: String, help: String, action: @escaping () -> Void) -> some View {
        PaneIcon(symbol: symbol, hint: help, palette: palette, action: action)
    }

    private var searchField: some View {
        HStack(spacing: 4) {
            Image(systemName: "magnifyingglass").font(.system(size: 11)).foregroundColor(palette.muted)
            TextField("搜索会话或项目", text: $term)
                .textFieldStyle(.plain).font(.system(size: 12)).focused($searchFocused)
                .onSubmit {
                    if let row = visible.first { openChat(row) }
                }
                .onExitCommand { closeSearch() }
            icon("xmark", help: "关闭搜索（Esc）", action: closeSearch)
        }
        .padding(.leading, 8)
        .frame(height: 32)
        .background(palette.field, in: RoundedRectangle(cornerRadius: 7))
        .overlay {
            RoundedRectangle(cornerRadius: 7)
                .stroke(searchFocused ? palette.ink.opacity(0.25) : palette.line, lineWidth: 1)
                .allowsHitTesting(false)
        }
    }

    private func conversationRow(_ row: PaneIndex.Row) -> some View {
        let selected = active == row.id
        let fill = selected ? palette.selected : (overChat == row.id ? palette.field : Color.clear)
        return Button { openChat(row) } label: {
            VStack(alignment: .leading, spacing: 6) {
                Text(row.title).lineLimit(1)
                    .font(.system(size: 13, weight: selected ? .semibold : .regular))
                    .foregroundColor(selected ? palette.ink : palette.text)
                HStack(spacing: 5) {
                    Image(systemName: "folder").font(.system(size: 10, weight: .medium))
                        .foregroundColor(swatch(row.sectionID).ink(palette))
                    Text(row.projectName).lineLimit(1)
                    Spacer(minLength: 2)
                    Text(row.clock).monospacedDigit().fixedSize()
                }
                .font(.system(size: 11)).foregroundColor(palette.muted)
            }
            .padding(.horizontal, 11)
            .frame(maxWidth: .infinity, minHeight: 60, alignment: .leading)
            .background(fill, in: RoundedRectangle(cornerRadius: 8))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help(row.title + "\n" + row.projectName + "  ·  " + row.fullDate)
        .onHover { over in overChat = over ? row.id : nil }
    }

    private var emptyState: some View {
        VStack(spacing: 10) {
            if failed && index.source == nil {
                Text("无法读取本机会话索引，请打开 Codex 后重试。")
                retryButton
            } else if index.source == nil {
                ProgressView().controlSize(.small)
                Text("正在读取会话")
            } else if !term.isEmpty {
                Text("没有匹配的会话")
                Button("清除搜索") { term = "" }
            } else {
                Text(filter == .all ? "暂无本地会话" : "此范围内还没有会话")
            }
        }
        .font(.callout).multilineTextAlignment(.center)
        .padding(14).foregroundColor(palette.muted)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private var accountPrompt: some View {
        VStack(spacing: 12) {
            HStack {
                Text("选择会话范围").font(.headline).foregroundColor(palette.ink)
                Spacer()
                icon("minus", help: window.attached ? "收起分栏" : "最小化") { window.toggleCompact() }
            }
            Text("无法确认当前账号。请从 Codex 重新启动分栏，或仅本次查看这台 Mac 上所有账号和旧记录的会话标题。")
                .fixedSize(horizontal: false, vertical: true)
            if failed { Text("读取失败，请打开 Codex 后重试。").font(.caption) }
            HStack {
                Button("退出分栏") { window.quit() }
                Spacer()
                retryButton
                Button("仅本次查看全部") {
                    includeAll = true
                    Task { await reload() }
                }
                .disabled(loading)
            }
        }
        .padding(18).frame(maxWidth: 420)
    }

    private var retryButton: some View {
        Button("重试") { Task { await reload() } }.disabled(loading)
    }

    private var preferences: some View {
        VStack(spacing: 0) {
            HStack {
                Text("分栏设置").font(.headline).foregroundColor(palette.ink)
                Spacer()
                Button("完成") { settings = false }.buttonStyle(.plain)
            }
            .padding(.horizontal, 16).frame(height: 44)
            ScrollView {
                VStack(alignment: .leading, spacing: 13) {
                    layoutControls
                    Toggle("打开会话后自动收起浮层", isOn: $collapseOnOpen)
                        .toggleStyle(.checkbox)
                    Text("外观").font(.caption).foregroundColor(palette.muted)
                    Picker("外观", selection: $themeChoice) {
                        Text("跟随 ChatGPT").tag("auto")
                        Text("浅色").tag("light")
                        Text("深色").tag("dark")
                    }
                    .pickerStyle(.segmented).labelsHidden()
                    listPreferences
                }
                .padding(.horizontal, 16).padding(.bottom, 16)
            }
            HStack {
                Button("恢复默认尺寸") {
                    projectWidth = 168
                    window.width = 440
                    window.topGap = 150
                    window.bottomGap = 88
                }
                Spacer()
                Button("退出分栏") { window.quit() }
            }
            .buttonStyle(.plain).padding(.horizontal, 16).frame(height: 42)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private var layoutControls: some View {
        Group {
            Picker("显示方式", selection: Binding(get: { window.attached }, set: { window.setAttached($0) })) {
                Text("浮层").tag(true)
                Text("独立窗口").tag(false)
            }
            .pickerStyle(.segmented).labelsHidden()
            Text(window.attached ? "拖动滑块，为 Codex 顶部导航和底部账号菜单留出空间。按 Esc 可收起浮层。"
                 : "在独立窗口中拖动边缘调整大小。浮层尺寸会保留到下次吸附。")
                .font(.caption).foregroundColor(palette.muted).fixedSize(horizontal: false, vertical: true)
            slider("面板宽度", value: $window.width, range: 344...650)
            slider("顶部留白", value: $window.topGap, range: 48...350)
            slider("底部留白", value: $window.bottomGap, range: 72...260)
        }
    }

    private func slider(_ title: String, value: Binding<Double>, range: ClosedRange<Double>) -> some View {
        HStack(spacing: 10) {
            Text(title).frame(width: 62, alignment: .leading)
            Slider(value: value, in: range, step: 1).accessibilityLabel(title)
            Text(String(Int(value.wrappedValue.rounded()))).font(.caption).monospacedDigit()
                .foregroundColor(palette.muted).frame(width: 32, alignment: .trailing)
        }
        .disabled(!window.attached)
    }

    private var listPreferences: some View {
        Group {
            Text("会话列表").font(.caption).foregroundColor(palette.muted)
            HStack {
                Button { oldestFirst.toggle() } label: {
                    Label(oldestFirst ? "最早更新优先" : "最近更新优先",
                          systemImage: oldestFirst ? "arrow.up" : "arrow.down")
                }
                Spacer()
                Button { Task { await reload() } } label: {
                    Label("刷新", systemImage: "arrow.clockwise")
                }
                .disabled(loading)
            }
            .buttonStyle(.plain).padding(11).background(palette.field, in: RoundedRectangle(cornerRadius: 8))
            HStack {
                Text((includeAll ? "本机全部账号 · " : "") + "\(visible.count) 条会话")
                Spacer()
                if failed { Text("刷新失败") }
                else if loading { Text("正在刷新") }
                else if let lastRefresh { Text(lastRefresh, style: .time) }
            }
            .font(.caption).foregroundColor(palette.muted)
        }
    }
}

private struct PaneIcon: View {
    let symbol: String
    let hint: String
    let palette: PanePalette
    let action: () -> Void
    @State private var hovered = false

    var body: some View {
        Button(action: action) {
            Image(systemName: symbol).font(.system(size: symbol == "xmark" ? 11 : 14, weight: .medium))
                .foregroundColor(hovered ? palette.ink : palette.text)
                .frame(width: 29, height: 29)
                .background(hovered ? palette.selected : Color.clear, in: RoundedRectangle(cornerRadius: 6))
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain).onHover { hovered = $0 }
        .help(hint).accessibilityLabel(hint)
    }
}
