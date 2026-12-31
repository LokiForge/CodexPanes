import Foundation
import SQLite3

// swiftc macOS/Catalog.swift macOS/tests/CatalogTests.swift -lsqlite3 -o /tmp/catalog-tests
@main
struct CatalogTests {
    enum Failure: Error { case fixture, missingConsent, mismatch(String) }

    static func fixture(_ url: URL, _ sql: String) throws {
        var handle: OpaquePointer?
        guard sqlite3_open(url.path, &handle) == SQLITE_OK else { throw Failure.fixture }
        defer { sqlite3_close(handle) }
        guard sqlite3_exec(handle, sql, nil, nil, nil) == SQLITE_OK else { throw Failure.fixture }
    }

    static func verify(_ ok: Bool, _ label: String) throws {
        if !ok { throw Failure.mismatch(label) }
    }

    static func expectChoice(_ env: [String: String]) throws {
        do {
            _ = try PaneCatalog.read(includeAllLocal: false, environment: env)
            throw Failure.missingConsent
        } catch PaneCatalogError.accountRequired { }
    }

    static func main() throws {
        let fm = FileManager.default
        let home = fm.temporaryDirectory.appendingPathComponent("pane-test-" + UUID().uuidString)
        try fm.createDirectory(at: home, withIntermediateDirectories: false)
        defer { try? fm.removeItem(at: home) }
        let anchor = "00000000-0000-4000-8000-000000000001"
        let env = ["CODEX_HOME": home.path, "CODEX_THREAD_ID": anchor]

        try fixture(home.appendingPathComponent("state_5.sqlite"), """
            CREATE TABLE projects(id TEXT, name TEXT, position INTEGER);
            INSERT INTO projects VALUES ('A','Root',1),('B','Nested',2),('C','置顶',3),('D','Duplicate',4);
            CREATE TABLE project_roots(project_id TEXT,path TEXT,position INTEGER);
            INSERT INTO project_roots VALUES ('A','/mock/a',0),('B','/mock/a/b',0),
              ('B','/mock/alternate',1),('C','/mock/c',0),('D','/mock/a/',0);
            CREATE TABLE threads(
              id TEXT, title TEXT, cwd TEXT, recency_at INTEGER, creator_account_id TEXT, creator_user_id TEXT,
              name TEXT, project_id TEXT, archived INTEGER DEFAULT 0, archived_at INTEGER,
              thread_source TEXT DEFAULT 'user', agent_path TEXT, agent_role TEXT,
              attached_thread_parent_id TEXT, history_mode TEXT DEFAULT 'paginated', recency_at_ms INTEGER
            );
            WITH RECURSIVE ids(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM ids WHERE n<15)
            INSERT INTO threads(id,title,cwd,recency_at,creator_account_id,creator_user_id)
              SELECT printf('00000000-0000-4000-8000-%012d',n), 'row '||n, '/mock/a/b/work', 1700000000+n, 'owner','user' FROM ids;
            UPDATE threads SET name='显示名' WHERE title='row 1';
            UPDATE threads SET cwd='/mock/a/beta' WHERE title='row 2';
            UPDATE threads SET cwd='/mock/alternate' WHERE title='row 3';
            UPDATE threads SET creator_account_id='foreign' WHERE title='row 6';
            UPDATE threads SET creator_user_id=NULL WHERE title='row 7';
            UPDATE threads SET archived=1 WHERE title='row 8';
            UPDATE threads SET agent_role='helper' WHERE title='row 9';
            UPDATE threads SET attached_thread_parent_id='\(anchor)' WHERE title='row 10';
            UPDATE threads SET thread_source='subagent' WHERE title='row 11';
            UPDATE threads SET history_mode='temporary' WHERE title='row 12';
            UPDATE threads SET id='invalid' WHERE title='row 13';
            UPDATE threads SET title='   ' WHERE title='row 14';
            CREATE TABLE thread_spawn_edges(child_thread_id TEXT);
            INSERT INTO thread_spawn_edges SELECT id FROM threads WHERE title='row 15';
            """)
        try fixture(home.appendingPathComponent(".codex-global-state.sqlite"), """
            CREATE TABLE settings(scope TEXT, key TEXT, value TEXT);
            INSERT INTO settings VALUES
              ('global','thread-project-assignments','{"00000000-0000-4000-8000-000000000004":{"projectId":"oldC"}}'),
              ('global','projectless-thread-ids','["00000000-0000-4000-8000-000000000005"]'),
              ('global','app-server-project-id-by-legacy-project-id-by-host','{"local":{"oldB":"B","oldC":"C"}}'),
              ('foreign','sidebar-custom-sections-v3','{"foreign":{"sections":[]}}'),
              ('foreign','unified-sidebar-pinned-order-v1','["codex:project:A"]'),
              ('local','sidebar-custom-sections-v3','{"owner":{"collapsedSectionIds":["custom:x"],"sectionOrder":["custom:x"],"sections":[{"id":"x","name":"分区","itemKeys":["codex:project:oldB","codex:project:oldC"]}]}}'),
              ('local','unified-sidebar-pinned-order-v1','["codex:project:oldC"]'),
              ('local','unified-sidebar-project-order-v1','["codex:project:A","codex:project:B"]');
            """)

        let data = try PaneCatalog.read(includeAllLocal: false, environment: env)
        try verify(data.projects.map(\.id) == ["/mock/c", "/mock/a/b", "/mock/a", ""], "project order")
        try verify(data.projects.map(\.sectionID) == ["pinned", "custom:x", "projects", ""], "sections")
        try verify(data.projects[1].sectionName == "分区" && data.projects[1].collapsed, "folded group")
        try verify(data.chats.map(\.projectID) == ["", "/mock/c", "/mock/a/b", "/mock/a", "/mock/a/b"], "mapped paths")
        try verify(data.chats.last?.title == "显示名" && data.chats.last?.id == anchor, "canonical ID and title")
        try verify(data.chats.first?.updatedAt.timeIntervalSince1970 == 1700000005, "seconds, newest first")
        try expectChoice(["CODEX_HOME": home.path])
        try expectChoice(["CODEX_HOME": home.path, "CODEX_THREAD_ID": "invalid"])
        let all = try PaneCatalog.read(includeAllLocal: true, environment: env)
        try verify(all.chats.count == 7 && !all.projects.contains { $0.sectionID.hasPrefix("custom:") }, "opt in")

        let legacy = home.appendingPathComponent("legacy")
        try fm.createDirectory(at: legacy, withIntermediateDirectories: false)
        try fixture(legacy.appendingPathComponent("state_5.sqlite"), """
            CREATE TABLE threads(id TEXT,title TEXT,cwd TEXT,updated_at INTEGER,source TEXT,archived INTEGER);
            INSERT INTO threads VALUES ('\(anchor)','Older','/sample/root',1650000000,'cli',0),
              ('00000000-0000-4000-8000-000000000002','Skip','/sample/child',1650000001,'subagent',0);
            """)
        let oldEnv = ["CODEX_HOME": legacy.path]
        try expectChoice(oldEnv)
        let old = try PaneCatalog.read(includeAllLocal: true, environment: oldEnv)
        try verify(old.projects.map(\.id) == ["/sample/root"] && old.chats.count == 1, "legacy schema")
        print("Catalog fixtures passed.")
    }
}
