using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Runtime.InteropServices;
using System.Text.Json;

namespace CodexPanes;

public sealed record ProjectRow(string Path, string Name, ProjectSection? Section = null);
public sealed record ChatRow(string Id, string Title, string ProjectPath, long UpdatedAt);
public sealed record CatalogSnapshot(IReadOnlyList<ProjectRow> Projects, IReadOnlyList<ChatRow> Chats);
public sealed class AccountChoiceRequiredException : Exception
{
    public AccountChoiceRequiredException() : base("无法确认当前 Codex 账号。请从 Codex 中启动，或选择查看本机全部索引。") { }
}

/// <summary>Read only local desktop metadata. Never open rollouts or the credentials store.</summary>
public static class SessionCatalog
{
    public static CatalogSnapshot Read(bool includeAllLocal = false)
    {
        string home = Environment.GetEnvironmentVariable("CODEX_HOME") is string h && !string.IsNullOrWhiteSpace(h)
            ? h : Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile), ".codex");
        string state = Environment.GetEnvironmentVariable("CODEX_SQLITE_HOME") is string s && !string.IsNullOrWhiteSpace(s)
            ? s : home;
        using var db = new Database(Path.Combine(state, "state_5.sqlite"));
        string? anchor = null;
        if (!includeAllLocal)
        {
            var thread = Environment.GetEnvironmentVariable("CODEX_THREAD_ID");
            if (!string.IsNullOrEmpty(thread))
            {
                if (!Guid.TryParseExact(thread, "D", out var anchorId) || anchorId == Guid.Empty ||
                    !db.Query("SELECT 1 FROM threads WHERE id=? AND length(creator_user_id)>0 AND length(creator_account_id)>0",
                              anchorId.ToString("D")).Any())
                    throw new AccountChoiceRequiredException();
                anchor = anchorId.ToString("D");
            }
            else
            {
                var known = db.Query("""
                    SELECT min(id) FROM threads WHERE length(creator_user_id)>0 AND length(creator_account_id)>0
                    GROUP BY creator_user_id, creator_account_id LIMIT 2
                    """).ToArray();
                if (known.Length != 1) throw new AccountChoiceRequiredException();
                anchor = known[0][0];
            }
        }
        var account = anchor == null ? null :
            db.Query("SELECT creator_account_id FROM threads WHERE id=?",anchor).FirstOrDefault()?[0];
        var prefs = ReadAssignments(Path.Combine(home, ".codex-global-state.sqlite"), account);

        var projects = new List<ProjectRow>();
        var roots = new Dictionary<string, ProjectRow>(StringComparer.OrdinalIgnoreCase);
        var byId = new Dictionary<string, ProjectRow>(StringComparer.Ordinal);
        foreach (var row in db.Query("""
            SELECT p.id, p.name, r.path
            FROM projects p JOIN project_roots r ON r.project_id = p.id
            ORDER BY p.position, p.id, r.position
            """))
        {
            string root = Normalize(row[2]);
            if (root.Length == 0) continue;
            if (!byId.TryGetValue(row[0], out var project))
            {
                if (!roots.TryGetValue(root, out project))
                {
                    var label = row[1].Trim();
                    if (label.Length == 0) label = Path.GetFileName(root);
                    project = new ProjectRow(root, label.Length > 0 ? label : root);
                    projects.Add(project);
                }
                byId.Add(row[0], project);
            }
            // A project with several workspaces is still one sidebar row.
            roots.TryAdd(root, project);
        }
        // Sidebar keys predate the current app-server IDs. Keep one canonical
        // project object even when several historical keys point to it.
        foreach (var (legacy,current) in prefs.Legacy)
            if (byId.TryGetValue(current,out var mapped)) byId.TryAdd(legacy,mapped);
        var ordered = new List<ProjectRow>();
        var shown = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        foreach (var (key, section) in prefs.Order)
            if (byId.TryGetValue(key,out var row) && shown.Add(row.Path))
                ordered.Add(row with { Section = section });
        foreach (var row in projects)
            if(shown.Add(row.Path)) ordered.Add(row with { Section = prefs.DefaultSection });
        projects = ordered;
        var longestFirst = roots.Keys.OrderByDescending(k => k.Length).ToArray();
        string Resolve(string id, string projectId, string dir)
        {
            if (byId.TryGetValue(projectId, out var p)) return p.Path;
            if (prefs.Projectless.Contains(id)) return "";
            if (prefs.Assigned.TryGetValue(id, out var assigned) && byId.TryGetValue(assigned, out p)) return p.Path;
            var path = Normalize(dir);
            foreach (var root in longestFirst)
                if (path.StartsWith(root, StringComparison.OrdinalIgnoreCase) &&
                    (path.Length == root.Length || root.EndsWith('\\') || path[root.Length] == '\\'))
                    return roots[root].Path;
            return "";
        }

        // Keep unknown ownership and other accounts out of the result, even before reading titles.
        // has_user_event is often 0 for ordinary desktop chats. Use thread_source instead.
        var chats = new List<ChatRow>();
        var seen = new HashSet<Guid>();
        string scope = includeAllLocal ? "" : """
            JOIN threads owner ON owner.id = ?
                AND t.creator_account_id = owner.creator_account_id AND t.creator_user_id = owner.creator_user_id
            """;
        foreach (var row in db.Query($"""
            SELECT t.id, coalesce(nullif(trim(t.name),''),trim(t.title)), t.project_id, t.cwd,
                   coalesce(nullif(t.recency_at,0),nullif(t.updated_at,0),t.created_at) AS activity
            FROM threads t {scope}
            WHERE t.archived = 0 AND t.archived_at IS NULL AND t.thread_source = 'user'
                AND t.attached_thread_parent_id IS NULL AND t.agent_path IS NULL AND t.agent_role IS NULL
                AND t.history_mode IN ('paginated','full')
                AND NOT EXISTS (SELECT 1 FROM thread_spawn_edges e WHERE e.child_thread_id=t.id)
            ORDER BY activity DESC, t.recency_at_ms DESC, t.id DESC
            """, anchor))
        {
            if (!Guid.TryParseExact(row[0], "D", out var id) || id == Guid.Empty ||
                string.IsNullOrWhiteSpace(row[1]) || !long.TryParse(row[4], NumberStyles.None, CultureInfo.InvariantCulture, out var time) ||
                time <= 0 || time >= 253402300799L || !seen.Add(id)) continue;
            chats.Add(new ChatRow(id.ToString("D"), row[1].Trim(), Resolve(row[0], row[2], row[3]), time));
        }
        if (chats.Any(chat => chat.ProjectPath == "")) projects.Add(new ProjectRow("", "无项目"));
        return new CatalogSnapshot(projects, chats);
    }

    private static string Normalize(string path)
    {
        path = path.Replace('/', '\\');
        if (path.StartsWith(@"\\?\UNC\", StringComparison.OrdinalIgnoreCase)) path = @"\\" + path[8..];
        else if (path.StartsWith(@"\\?\", StringComparison.Ordinal)) path = path[4..];
        if (!Path.IsPathFullyQualified(path)) return "";
        try { return Path.TrimEndingDirectorySeparator(Path.GetFullPath(path)); }
        catch (Exception ex) when (ex is ArgumentException or NotSupportedException or PathTooLongException) { return ""; }
    }

    private sealed class Assignments
    {
        public readonly HashSet<string> Projectless = new();
        public readonly Dictionary<string, string> Assigned = new();
        public readonly Dictionary<string, string> Legacy = new();
        public List<(string Key, ProjectSection Section)> Order = new();
        public ProjectSection DefaultSection = SidebarOrder.General;
    }

    private static Assignments ReadAssignments(string file, string? account)
    {
        var result = new Assignments();
        if (!File.Exists(file)) return result;
        using var db = new Database(file);
        var legacy = result.Legacy;
        foreach (var row in db.Query("""
            SELECT key, value FROM settings WHERE key IN
            ('projectless-thread-ids','app-server-project-id-by-legacy-project-id-by-host',
             'thread-project-assignments')
            """))
        {
            using var doc = JsonDocument.Parse(row[1]);
            var value = doc.RootElement;
            switch (row[0])
            {
                case "projectless-thread-ids" when value.ValueKind == JsonValueKind.Array:
                    foreach (var id in value.EnumerateArray())
                        if (id.ValueKind == JsonValueKind.String) result.Projectless.Add(id.GetString()!);
                    break;
                case "thread-project-assignments" when value.ValueKind == JsonValueKind.Object:
                    foreach (var entry in value.EnumerateObject())
                        if (entry.Value.ValueKind == JsonValueKind.Object &&
                            entry.Value.TryGetProperty("projectId", out var project) && project.ValueKind == JsonValueKind.String)
                            result.Assigned[entry.Name] = project.GetString()!;
                    break;
                case "app-server-project-id-by-legacy-project-id-by-host" when value.ValueKind == JsonValueKind.Object:
                    foreach (var host in value.EnumerateObject())
                        if ((host.Name=="local" || host.Name.StartsWith("local:",StringComparison.OrdinalIgnoreCase))
                            && host.Value.ValueKind == JsonValueKind.Object)
                            foreach (var pair in host.Value.EnumerateObject())
                                if (pair.Value.ValueKind == JsonValueKind.String) legacy[pair.Name] = pair.Value.GetString()!;
                    break;
            }
        }
        // Optional desktop metadata may be absent on older versions. An ordering
        // change must not prevent loading the underlying list of local sessions.
        try
        {
            var settings = db.Query("""
                SELECT scope, key, value FROM settings WHERE key IN
                ('sidebar-custom-sections-v3','unified-sidebar-project-order-v1',
                 'unified-sidebar-pinned-order-v1','project-order','pinned-project-ids')
                """).ToArray();
            (result.Order, result.DefaultSection) = SidebarOrder.ReadWithSections(settings, account);
        }
        catch (IOException) { /* Preserve project table order when unsupported. */ }
        return result;
    }

    // No SQL command API. SQLITE_OPEN_READONLY and static SELECT statements only.
    private sealed class Database : IDisposable
    {
        private const string Lib = "winsqlite3.dll";
        private const CallingConvention C = CallingConvention.Cdecl;
        private const UnmanagedType Utf8 = UnmanagedType.LPUTF8Str;
        private readonly IntPtr handle;

        public Database(string path)
        {
            const int ReadOnly = 1;
            int rc = sqlite3_open_v2(path, out handle, ReadOnly, IntPtr.Zero);
            if (rc != 0)
            {
                if (handle != IntPtr.Zero) sqlite3_close(handle);
                throw new IOException($"无法只读打开 Codex 本机索引（SQLite {rc}）。");
            }
            sqlite3_busy_timeout(handle, 1000);
        }

        public IEnumerable<string[]> Query(string sql, string? parameter = null)
        {
            int rc = sqlite3_prepare_v2(handle, sql, -1, out var stmt, IntPtr.Zero);
            if (rc != 0) throw new IOException($"Codex 索引结构不兼容（SQLite {rc}）。");
            try
            {
                if (parameter != null && sqlite3_bind_text(stmt, 1, parameter, -1, new IntPtr(-1)) != 0)
                    throw new IOException("无法识别会话编号。");
                int n = sqlite3_column_count(stmt);
                while ((rc = sqlite3_step(stmt)) == 100)
                {
                    var row = new string[n];
                    for (int i = 0; i < n; ++i)
                        row[i] = Marshal.PtrToStringUTF8(sqlite3_column_text(stmt, i)) ?? "";
                    yield return row;
                }
                if (rc != 101) throw new IOException($"Codex 索引读取失败（SQLite {rc}）。");
            }
            finally { sqlite3_finalize(stmt); }
        }

        public void Dispose() => sqlite3_close(handle);
        [DllImport(Lib, CallingConvention=C)] private static extern int sqlite3_open_v2([MarshalAs(Utf8)]string file, out IntPtr db, int flags, IntPtr vfs);
        [DllImport(Lib, CallingConvention=C)] private static extern int sqlite3_close(IntPtr db);
        [DllImport(Lib, CallingConvention=C)] private static extern int sqlite3_busy_timeout(IntPtr db, int delay);
        [DllImport(Lib, CallingConvention=C)] private static extern int sqlite3_prepare_v2(IntPtr db, [MarshalAs(Utf8)]string sql, int bytes, out IntPtr stmt, IntPtr tail);
        [DllImport(Lib, CallingConvention=C)] private static extern int sqlite3_bind_text(IntPtr stmt, int index, [MarshalAs(Utf8)]string value, int bytes, IntPtr free);
        [DllImport(Lib, CallingConvention=C)] private static extern int sqlite3_column_count(IntPtr stmt);
        [DllImport(Lib, CallingConvention=C)] private static extern IntPtr sqlite3_column_text(IntPtr stmt, int column);
        [DllImport(Lib, CallingConvention=C)] private static extern int sqlite3_step(IntPtr stmt);
        [DllImport(Lib, CallingConvention=C)] private static extern int sqlite3_finalize(IntPtr stmt);
    }
}
