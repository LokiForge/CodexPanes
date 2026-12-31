import Foundation
import SQLite3

struct PaneProject: Identifiable, Hashable {
    let id: String
    let name: String
    let sectionID: String
    let sectionName: String
    let collapsed: Bool
}

struct PaneChat: Identifiable, Hashable {
    let id: String
    let title: String
    let projectID: String
    let updatedAt: Date
}

struct PaneSnapshot {
    let projects: [PaneProject]
    let chats: [PaneChat]
}

enum PaneCatalogError: LocalizedError {
    case accountRequired
    case unavailable
    case incompatible

    var errorDescription: String? {
        switch self {
        case .accountRequired: return "无法确认当前账号。请从 Codex 启动，或选择查看本机全部索引。"
        case .unavailable: return "无法读取本机 Codex 索引。请打开 Codex 后重试。"
        case .incompatible: return "当前 Codex 索引格式不受支持。"
        }
    }
}

// Each read owns its SQLite handles. Only metadata queries are allowed.
private final class IndexDB {
    private let handle: OpaquePointer

    init(_ url: URL) throws {
        var connection: OpaquePointer?
        let rc = sqlite3_open_v2(url.path, &connection, SQLITE_OPEN_READONLY, nil)
        guard rc == SQLITE_OK, let db = connection else {
            if let connection { sqlite3_close(connection) }
            throw PaneCatalogError.unavailable
        }
        handle = db
        sqlite3_busy_timeout(db, 1000)
    }

    deinit { sqlite3_close(handle) }

    func columns(_ table: String) throws -> Set<String> {
        Set(try rows("SELECT name FROM pragma_table_info(?)", [table]).map { $0[0] })
    }

    func rows(_ sql: String, _ params: [String] = []) throws -> [[String]] {
        var stmt: OpaquePointer?
        guard sqlite3_prepare_v2(handle, sql, -1, &stmt, nil) == SQLITE_OK, let query = stmt else {
            throw PaneCatalogError.incompatible
        }
        defer { sqlite3_finalize(query) }
        guard sqlite3_stmt_readonly(query) != 0 else { throw PaneCatalogError.incompatible }
        let transient = unsafeBitCast(-1, to: sqlite3_destructor_type.self)
        for (index, value) in params.enumerated() {
            guard sqlite3_bind_text(query, Int32(index + 1), value, -1, transient) == SQLITE_OK else {
                throw PaneCatalogError.incompatible
            }
        }
        var result: [[String]] = []
        while true {
            switch sqlite3_step(query) {
            case SQLITE_ROW:
                var row: [String] = []
                for col in 0..<sqlite3_column_count(query) {
                    guard let text = sqlite3_column_text(query, col) else { row.append(""); continue }
                    let bytes = UnsafeBufferPointer(start: text, count: Int(sqlite3_column_bytes(query, col)))
                    row.append(String(decoding: bytes, as: UTF8.self))
                }
                result.append(row)
            case SQLITE_DONE: return result
            default: throw PaneCatalogError.unavailable
            }
        }
    }
}

private typealias ObjectMap = [String: Any]

private struct Section {
    let id: String
    let name: String
    let collapsed: Bool
}

private struct Sidebar {
    var unassigned = Set<String>()
    var assigned: [String: String] = [:]
    var aliases: [String: String] = [:]
    var legacyRoots: [[String]] = []
    var order: [(String, Section)] = []
    var general = Section(id: "projects", name: "项目", collapsed: false)

    init(home: URL, account: String?) {
        guard let db = try? IndexDB(home.appendingPathComponent(".codex-global-state.sqlite")),
              let cols = try? db.columns("settings"), cols.isSuperset(of: ["key", "value"]) else { return }
        let scopeColumn = cols.contains("scope") ? "scope" : "'global'"
        guard let rows = try? db.rows("""
            SELECT \(scopeColumn), key, value FROM settings WHERE key IN
            ('projectless-thread-ids','thread-project-assignments','local-projects',
             'app-server-project-id-by-legacy-project-id-by-host','sidebar-custom-sections-v3',
             'unified-sidebar-pinned-order-v1','unified-sidebar-project-order-v1',
             'pinned-project-ids','project-order')
            """) else { return }

        var global: ObjectMap = [:]
        var custom: ObjectMap = [:]
        var scope: String?
        for row in rows {
            guard let value = try? JSONSerialization.jsonObject(with: Data(row[2].utf8)) else { continue }
            if row[0] == "global" { global[row[1]] = value }
            if row[1] == "sidebar-custom-sections-v3", let account, scope == nil,
               let config = (value as? ObjectMap)?[account] as? ObjectMap {
                scope = row[0]
                custom = config
            }
        }
        func scoped(_ key: String) -> [String]? {
            guard let scope, let row = rows.first(where: { $0[0] == scope && $0[1] == key }) else { return nil }
            return try? JSONDecoder().decode([String].self, from: Data(row[2].utf8))
        }
        unassigned = Set(global["projectless-thread-ids"] as? [String] ?? [])
        for (id, value) in (global["thread-project-assignments"] as? ObjectMap ?? [:]) {
            if let key = (value as? ObjectMap)?["projectId"] as? String { assigned[id] = key }
        }
        for (host, value) in (global["app-server-project-id-by-legacy-project-id-by-host"] as? ObjectMap ?? [:])
            where host == "local" || host.hasPrefix("local:") {
            if let mapping = value as? [String: String] { aliases.merge(mapping) { previous, _ in previous } }
        }
        if let old = global["local-projects"] as? ObjectMap {
            for id in old.keys.sorted() {
                guard let item = old[id] as? ObjectMap, let paths = item["rootPaths"] as? [String] else { continue }
                for path in paths { legacyRoots.append([id, item["name"] as? String ?? "", path]) }
            }
        }

        let folded = Set(custom["collapsedSectionIds"] as? [String] ?? [])
        general = Section(id: "projects", name: "项目", collapsed: folded.contains("projects"))
        let pinned = Section(id: "pinned", name: "已置顶", collapsed: folded.contains("pinned"))
        func projectKeys(_ keys: [String]) -> [String] {
            let prefix = "codex:project:"
            return keys.compactMap { $0.hasPrefix(prefix) ? String($0.dropFirst(prefix.count)) : nil }
        }
        let pins = scoped("unified-sidebar-pinned-order-v1").map(projectKeys)
            ?? (global["pinned-project-ids"] as? [String] ?? [])
        for key in pins { order.append((key, pinned)) }

        let sections = custom["sections"] as? [ObjectMap] ?? []
        let sequence = custom["sectionOrder"] as? [String] ?? []
        var seen = Set<String>()
        for id in sequence + sections.compactMap({ $0["id"] as? String }) {
            let key = id.hasPrefix("custom:") ? String(id.dropFirst(7)) : id
            guard !key.isEmpty, seen.insert(key).inserted,
                  let item = sections.first(where: { ($0["id"] as? String) == key }) else { continue }
            let name = (item["name"] as? String ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
            let group = Section(id: "custom:" + key, name: name.isEmpty ? "自定义分区" : name,
                                collapsed: folded.contains(key) || folded.contains("custom:" + key))
            for project in projectKeys(item["itemKeys"] as? [String] ?? []) { order.append((project, group)) }
        }
        let current = projectKeys(scoped("unified-sidebar-project-order-v1") ?? [])
        for key in current + (global["project-order"] as? [String] ?? []) { order.append((key, general)) }
    }
}

enum PaneCatalog {
    // This preference can live in an Electron scope separate from the
    // current account. Never guess between conflicting saved layouts.
    static func sidebarWidth(in home: URL) -> CGFloat? {
        guard let db = try? IndexDB(home.appendingPathComponent(".codex-global-state.sqlite")),
              let rows = try? db.rows("""
                  SELECT DISTINCT value FROM settings
                  WHERE key='sidebar-width' AND length(value) BETWEEN 1 AND 32 LIMIT 2
                  """),
              rows.count == 1, let width = Double(rows[0][0]), (160...1600).contains(width)
        else { return nil }
        return width
    }

    static func read(includeAllLocal: Bool) throws -> PaneSnapshot {
        try read(includeAllLocal: includeAllLocal, environment: ProcessInfo.processInfo.environment)
    }

    // The separate environment argument lets tests supply a temporary, synthetic Codex home.
    static func read(includeAllLocal: Bool, environment: [String: String]) throws -> PaneSnapshot {
        func directory(_ key: String, fallback: URL) -> URL {
            guard let path = environment[key], !path.isEmpty else { return fallback }
            return URL(fileURLWithPath: path, isDirectory: true)
        }
        let fallback = FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent(".codex")
        let home = directory("CODEX_HOME", fallback: fallback)
        let state = directory("CODEX_SQLITE_HOME", fallback: home)
        let db = try IndexDB(state.appendingPathComponent("state_5.sqlite"))
        let fields = try db.columns("threads")
        guard fields.contains("id") else { throw PaneCatalogError.incompatible }
        var owner: [String] = []
        if !includeAllLocal {
            guard fields.isSuperset(of: ["creator_account_id", "creator_user_id"]) else {
                throw PaneCatalogError.accountRequired
            }
            var sql = """
                SELECT DISTINCT creator_account_id, creator_user_id FROM threads
                WHERE length(creator_account_id)>0 AND length(creator_user_id)>0
                """
            var args: [String] = []
            if let current = environment["CODEX_THREAD_ID"], !current.isEmpty {
                guard let id = validID(current) else { throw PaneCatalogError.accountRequired }
                sql += " AND id=?"
                args = [id]
            }
            let candidates = try db.rows(sql + " LIMIT 2", args)
            guard candidates.count == 1 else { throw PaneCatalogError.accountRequired }
            owner = candidates[0]
        }

        let sidebar = Sidebar(home: home, account: owner.first)
        let threads = try threadRows(db, fields: fields, owner: owner)
        let projectFields = try db.columns("projects")
        let rootFields = try db.columns("project_roots")
        var roots: [[String]] = []
        if projectFields.isSuperset(of: ["id", "name"]), rootFields.isSuperset(of: ["project_id", "path"]) {
            let p = projectFields.contains("position") ? "p.position," : ""
            let r = rootFields.contains("position") ? "r.position" : "r.path"
            roots = try db.rows("""
                SELECT p.id,p.name,r.path FROM projects p JOIN project_roots r ON p.id=r.project_id
                ORDER BY \(p)p.id,\(r)
                """)
        } else {
            roots = sidebar.legacyRoots
            if roots.isEmpty {
                // Older CLI-only indexes have neither a project table nor desktop metadata.
                var seen = Set<String>()
                for row in threads where !sidebar.unassigned.contains(row[0]) {
                    guard validID(row[0]) != nil, !row[1].trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
                          let path = folder(row[3]), seen.insert(path).inserted else { continue }
                    roots.append([path, "", path])
                }
            }
        }

        var primary: [String: String] = [:]
        var byKey: [String: String] = [:]
        var labels: [String: String] = [:]
        var paths: [String] = []
        for row in roots {
            guard let path = folder(row[2]) else { continue }
            let canonical = byKey[row[0]] ?? primary[path] ?? path
            byKey[row[0]] = canonical
            if primary[path] == nil { primary[path] = canonical }
            if labels[canonical] == nil {
                let label = row[1].trimmingCharacters(in: .whitespacesAndNewlines)
                labels[canonical] = label.isEmpty ? (canonical as NSString).lastPathComponent : label
                paths.append(canonical)
            }
        }
        for (legacy, current) in sidebar.aliases {
            if let path = byKey[current] { byKey[legacy] = byKey[legacy] ?? path }
            else if let path = byKey[legacy] { byKey[current] = path }
        }
        var projects: [PaneProject] = []
        var shown = Set<String>()
        func show(_ path: String, _ group: Section) {
            guard shown.insert(path).inserted, let label = labels[path] else { return }
            projects.append(PaneProject(id: path, name: label, sectionID: group.id,
                                        sectionName: group.name, collapsed: group.collapsed))
        }
        for (key, group) in sidebar.order {
            if let path = byKey[key] { show(path, group) }
        }
        for path in paths { show(path, sidebar.general) }

        let longestFirst = primary.keys.sorted { $0.count > $1.count }
        func resolve(_ row: [String]) -> String {
            if let path = byKey[row[2]] { return path }
            if sidebar.unassigned.contains(row[0]) { return "" }
            if let key = sidebar.assigned[row[0]], let path = byKey[key] { return path }
            guard let path = folder(row[3]) else { return "" }
            for root in longestFirst where path == root || root == "/" || path.hasPrefix(root + "/") {
                return primary[root] ?? ""
            }
            return ""
        }
        var seen = Set<String>()
        var chats: [PaneChat] = []
        for row in threads {
            let title = row[1].trimmingCharacters(in: .whitespacesAndNewlines)
            guard !title.isEmpty, let id = validID(row[0]), let seconds = Double(row[4]),
                  seconds > 0, seconds < 253402300799, seen.insert(id).inserted else { continue }
            chats.append(PaneChat(id: id, title: title, projectID: resolve(row),
                                  updatedAt: Date(timeIntervalSince1970: seconds)))
        }
        if chats.contains(where: { $0.projectID.isEmpty }) {
            projects.append(PaneProject(id: "", name: "无项目", sectionID: "", sectionName: "", collapsed: false))
        }
        return PaneSnapshot(projects: projects, chats: chats)
    }

    private static func folder(_ value: String) -> String? {
        guard value.hasPrefix("/"), !value.contains("\0") else { return nil }
        let path = URL(fileURLWithPath: value, isDirectory: true).standardizedFileURL.path
        return path != "/" && path.hasSuffix("/") ? String(path.dropLast()) : path
    }

    private static func validID(_ value: String) -> String? {
        guard value.utf8.count == 36, let uuid = UUID(uuidString: value),
              uuid.uuidString != "00000000-0000-0000-0000-000000000000",
              uuid.uuidString.lowercased() == value.lowercased() else { return nil }
        return uuid.uuidString.lowercased()
    }

    private static func threadRows(_ db: IndexDB, fields: Set<String>, owner: [String]) throws -> [[String]] {
        // Column names and expressions come exclusively from fixed allowlists. Values are bound.
        let titles = ["name", "title"].filter(fields.contains).map { "nullif(trim(t.\($0)),'')" }
        let dates = ["recency_at", "updated_at", "created_at"].compactMap { key -> String? in
            if fields.contains(key) { return "nullif(t.\(key),0)" }
            if fields.contains(key + "_ms") { return "nullif(t.\(key)_ms,0)/1000.0" }
            return nil
        }
        guard !titles.isEmpty, !dates.isEmpty, fields.contains("archived") || fields.contains("archived_at") else {
            throw PaneCatalogError.incompatible
        }
        let title = "coalesce(" + (titles + ["''"]).joined(separator: ",") + ")"
        let activity = "coalesce(" + (dates + ["0"]).joined(separator: ",") + ")"
        let project = fields.contains("project_id") ? "t.project_id" : "''"
        let cwd = fields.contains("cwd") ? "t.cwd" : "''"
        var conditions = [String]()
        if !owner.isEmpty { conditions.append("t.creator_account_id=? AND t.creator_user_id=?") }
        if fields.contains("archived") { conditions.append("t.archived=0") }
        for key in ["archived_at", "attached_thread_parent_id", "agent_path", "agent_role"] where fields.contains(key) {
            conditions.append("t.\(key) IS NULL")
        }
        if fields.contains("thread_source") { conditions.append("t.thread_source='user'") }
        else if fields.contains("source") { conditions.append("t.source IN ('cli','vscode','appServer','app_server')") }
        else { throw PaneCatalogError.incompatible }
        if fields.contains("history_mode") { conditions.append("t.history_mode IN ('paginated','full')") }
        if try db.columns("thread_spawn_edges").contains("child_thread_id") {
            conditions.append("NOT EXISTS (SELECT 1 FROM thread_spawn_edges e WHERE e.child_thread_id=t.id)")
        }
        let tie = fields.contains("recency_at_ms") ? "t.recency_at_ms DESC," : ""
        return try db.rows("""
            SELECT t.id, \(title), \(project), \(cwd), \(activity) AS activity
            FROM threads t WHERE \(conditions.joined(separator: " AND "))
            ORDER BY activity DESC, \(tie) t.id DESC
            """, owner)
    }
}
