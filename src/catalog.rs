//! Local desktop metadata only. Writes are limited to explicit renames
//! and verified stale path repairs after a user archive.
use rusqlite::{params_from_iter, Connection, OpenFlags, Result as SqlResult};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::env;
use std::path::{Path, PathBuf};
use std::time::Duration;
use uuid::Uuid;

pub mod activity;
pub(crate) mod archive_paths;

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Catalog {
    pub projects: Vec<Project>,
    pub chats: Vec<Chat>,
    pub waiting_for_workspace: bool,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub section_id: String,
    pub section_name: String,
    pub collapsed: bool,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Chat {
    pub id: String,
    // A local project can retain chats created under a previous user ID.
    // Project membership alone never grants history or editing access.
    pub project_only: bool,
    pub history_id: Option<String>,
    pub title: String,
    pub project_id: String,
    pub updated_at: i64,
}

fn directory(key: &str) -> Option<PathBuf> {
    env::var_os(key)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

pub(crate) fn home() -> Option<PathBuf> {
    directory("CODEX_HOME").or_else(|| {
        directory(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(|p| p.join(".codex"))
    })
}

fn state_file(home: &Path) -> PathBuf {
    directory("CODEX_SQLITE_HOME")
        .unwrap_or_else(|| home.to_path_buf())
        .join("state_5.sqlite")
}

// Confirm membership immediately before asking the client to archive. The
// native operation also visits spawned threads, which are hidden in the pane.
pub(crate) fn archive_targets(target: &Chat) -> Result<Vec<Uuid>, &'static str> {
    const CHANGED: &str = "会话或工作区已变化，请等列表自动刷新后重试。";
    const UNKNOWN: &str = "无法确认关联会话的归属，未提交归档。";
    if valid_id(&target.id).as_deref() != Some(target.id.as_str()) {
        return Err(CHANGED);
    }
    let visible = read().map_err(|_| CHANGED)?;
    // A rename, updated_at change or project move need not invalidate a click.
    // Resolve the current rollout in the freshly scoped catalog by stable ID.
    let target = visible.owned_chat(&target.id).ok_or(CHANGED)?;
    let db = open(&state_file(&home().ok_or(CHANGED)?), 250).map_err(|_| UNKNOWN)?;
    archive_tree(&db, &target.id).map_err(|_| UNKNOWN)
}

impl Catalog {
    pub fn project(&self, id: &str) -> Option<&Project> {
        self.projects.iter().find(|p| !id.is_empty() && p.id == id)
    }

    pub(crate) fn owned_chat(&self, id: &str) -> Option<&Chat> {
        if self.waiting_for_workspace {
            return None;
        }
        self.chats.iter().find(|c| c.id == id && !c.project_only)
    }
}

// The CLI locks all spawned descendants, including those already archived.
// Never enumerate lock files or use an arbitrary ID from a spawn edge as a path.
fn archive_tree(db: &Connection, root: &str) -> SqlResult<Vec<Uuid>> {
    let parse = |s: &str| {
        Uuid::parse_str(s)
            .ok()
            .filter(|id| !id.is_nil() && id.to_string() == s)
            .ok_or(rusqlite::Error::InvalidQuery)
    };
    let mut ids = vec![parse(root)?];
    if !columns(db, "thread_spawn_edges")?.contains("parent_thread_id") {
        return Ok(ids);
    }
    let mut stmt = db.prepare(
        "WITH RECURSIVE children(id) AS (
             SELECT child_thread_id FROM thread_spawn_edges WHERE parent_thread_id=?1
             UNION
             SELECT e.child_thread_id FROM thread_spawn_edges e JOIN children c ON c.id=e.parent_thread_id
         )
         SELECT t.id FROM threads t JOIN children c ON c.id=t.id
         JOIN threads root ON root.id=?1
         WHERE t.id<>?1 AND t.creator_account_id=root.creator_account_id
           AND t.creator_user_id=root.creator_user_id"
    )?;
    let mut rows = stmt.query([root])?;
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        ids.push(parse(&id)?);
    }
    Ok(ids)
}

pub(crate) fn archived_paths(
    ids: impl Iterator<Item = Uuid>,
) -> Option<HashMap<Uuid, archive_paths::Location>> {
    let mut db = open(&state_file(&home()?), 250).ok()?;
    let tx = db.transaction().ok()?;
    let mut stmt = tx
        .prepare("SELECT rollout_path,archived_at FROM threads WHERE id=?1 AND archived=1")
        .ok()?;
    let mut archived = HashMap::new();
    use rusqlite::OptionalExtension;
    for id in ids {
        if let Some(path) = stmt
            .query_row([id.to_string()], |r| {
                Ok(archive_paths::Location {
                    path: PathBuf::from(r.get::<_, String>(0)?),
                    at: r.get(1)?,
                })
            })
            .optional()
            .ok()?
        {
            archived.insert(id, path);
        }
    }
    Some(archived)
}

fn open(path: &Path, timeout_ms: u64) -> SqlResult<Connection> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.busy_timeout(Duration::from_millis(timeout_ms))?;
    Ok(db)
}

// A desktop route is usable only when its scope and the thread's owner agree.
fn last_workspace(
    db: &Connection,
    prefs: &Connection,
    active: Option<&str>,
) -> SqlResult<Option<String>> {
    // Keep the statement open while reading the account's section metadata,
    // so both preferences come from one SQLite snapshot.
    let mut stmt = prefs.prepare(
        "SELECT scope, value FROM settings WHERE key='desktop-last-route-v1'
         AND (?1 IS NULL OR scope=?1) LIMIT 2",
    )?;
    let mut rows = stmt.query([active])?;
    let Some(row) = rows.next()? else {
        return Ok(None);
    };
    let scope = row.get::<_, String>(0)?;
    let raw = row.get::<_, String>(1)?;
    if scope.trim().is_empty() || scope == "global" || scope.contains('\0') {
        return Ok(None);
    }
    let Ok(value) = serde_json::from_str::<Value>(&raw) else {
        return Ok(None);
    };
    let route = value.as_str().or_else(|| value.get("route")?.as_str());
    let Some(id) = route
        .and_then(|s| s.strip_prefix("/local/"))
        .and_then(valid_id)
    else {
        return Ok(None);
    };
    let Some([account, _]) = owner(db, &columns(db, "threads")?, Some(&id))? else {
        return Ok(None);
    };
    let Some((matching, _)) = scoped_sections(prefs, &account)? else {
        return Ok(None);
    };
    if matching != scope || rows.next()?.is_some() {
        return Ok(None);
    }
    Ok(Some(id))
}

fn launch_thread() -> Option<String> {
    env::var("CODEX_THREAD_ID").ok().filter(|id| !id.is_empty())
}

pub fn read() -> Result<Catalog, String> {
    let home = home().ok_or("找不到 Codex 用户目录。")?;
    let db = open(&state_file(&home), 1000).map_err(|_| "无法打开本机索引，请先启动 Codex。")?;
    read_snapshot(&db, &home)
}

fn read_snapshot(db: &Connection, home: &Path) -> Result<Catalog, String> {
    let prefs_path = home.join(".codex-global-state.sqlite");
    let prefs = match open(&prefs_path, 500) {
        Ok(conn) => Some(conn),
        Err(_) if !prefs_path.exists() => None,
        Err(_) => return Err("暂时无法读取项目分区，稍后自动重试。".into()),
    };
    // Keep route, section membership, pins and project order in one snapshot.
    let snapshot = prefs
        .as_ref()
        .map(Connection::unchecked_transaction)
        .transpose()
        .map_err(|_| "暂时无法读取项目分区，稍后自动重试。")?;
    load(db, snapshot.as_deref(), launch_thread().as_deref())
        .map_err(|_| "无法读取 Codex 本机索引，请检查版本或稍后重试。".to_owned())
}

pub(crate) fn rename(target: &Chat, name: &str) -> Result<(), String> {
    let home = home().ok_or("找不到 Codex 用户目录。")?;
    let mut db = Connection::open_with_flags(state_file(&home), OpenFlags::SQLITE_OPEN_READ_WRITE)
        .map_err(|_| "无法写入本机会话索引。")?;
    db.busy_timeout(Duration::from_millis(500))
        .map_err(|_| RENAME_FAILED)?;
    rename_in(&mut db, target, name, |db| read_snapshot(db, &home))
}

const RENAME_FAILED: &str = "无法保存名称，请稍后重试。";

fn rename_in(
    db: &mut Connection,
    target: &Chat,
    name: &str,
    read: impl FnOnce(&Connection) -> Result<Catalog, String>,
) -> Result<(), String> {
    // Use the same SQLite snapshot for the ownership/title check and update.
    // A competing writer invalidates a deferred transaction instead of being overwritten.
    let tx = db.transaction().map_err(|_| RENAME_FAILED)?;
    if target.project_only
        || !read(&tx)?
            .owned_chat(&target.id)
            .is_some_and(|c| c.title == target.title)
    {
        return Err("会话或名称已变化，请关闭后重试。".into());
    }
    if !columns(&tx, "threads")
        .map_err(|_| RENAME_FAILED)?
        .contains("name")
    {
        return Err("当前客户端的索引不支持重命名。".into());
    }
    // Never replace the original title or bump recency. Roll back ambiguous IDs.
    let changed = tx
        .execute("UPDATE threads SET name=?1 WHERE id=?2", [name, &target.id])
        .map_err(|_| RENAME_FAILED)?;
    if changed != 1 {
        return Err(RENAME_FAILED.into());
    }
    tx.commit().map_err(|_| RENAME_FAILED.into())
}

fn columns(db: &Connection, table: &str) -> SqlResult<HashSet<String>> {
    let mut stmt = db.prepare("SELECT name FROM pragma_table_info(?)")?;
    let names = stmt.query_map([table], |row| row.get(0))?;
    names.collect()
}

fn valid_id(raw: &str) -> Option<String> {
    if raw.len() != 36 {
        return None;
    }
    let id = Uuid::parse_str(raw).ok()?;
    let normalized = id.to_string();
    (!id.is_nil() && normalized.eq_ignore_ascii_case(raw)).then_some(normalized)
}

// Both columns matter: one user can have multiple accounts, and one workspace
// can contain multiple users. Never guess an account from a recently active chat.
type Owner = [String; 2];

fn owner(
    db: &Connection,
    fields: &HashSet<String>,
    thread: Option<&str>,
) -> SqlResult<Option<Owner>> {
    if !fields.contains("creator_account_id") || !fields.contains("creator_user_id") {
        return Ok(None);
    }
    let mut args = Vec::new();
    let sql = if let Some(raw) = thread {
        let Some(id) = valid_id(raw) else {
            return Ok(None);
        };
        args.push(id);
        // Even two rows with the same owner are ambiguous for an explicit ID.
        "SELECT creator_account_id, creator_user_id FROM threads WHERE id=? LIMIT 2"
    } else {
        "SELECT DISTINCT creator_account_id, creator_user_id FROM threads
         WHERE length(trim(creator_account_id))>0 AND length(trim(creator_user_id))>0 LIMIT 2"
    };
    let mut stmt = db.prepare(sql)?;
    let rows = stmt.query(params_from_iter(&args))?;
    unique_owner(rows)
}

fn unique_owner(mut rows: rusqlite::Rows<'_>) -> SqlResult<Option<Owner>> {
    let Some(row) = rows.next()? else {
        return Ok(None);
    };
    let (Some(account), Some(user)) = (
        row.get::<_, Option<String>>(0)?,
        row.get::<_, Option<String>>(1)?,
    ) else {
        return Ok(None);
    };
    let candidate = [account, user];
    if rows.next()?.is_some()
        || candidate
            .iter()
            .any(|id| id.trim().is_empty() || id.contains('\0'))
    {
        return Ok(None);
    }
    Ok(Some(candidate))
}

fn scope_column(prefs: &Connection) -> SqlResult<&'static str> {
    Ok(if columns(prefs, "settings")?.contains("scope") {
        "scope"
    } else {
        "'global'"
    })
}

fn section_configs(prefs: &Connection) -> SqlResult<Vec<(String, String, Value)>> {
    let scope = scope_column(prefs)?;
    let mut stmt = prefs.prepare(&format!(
        "SELECT {scope}, value FROM settings WHERE key='sidebar-custom-sections-v3'"
    ))?;
    let mut rows = stmt.query([])?;
    let mut configs = Vec::new();
    while let Some(row) = rows.next()? {
        let Ok(raw) = row.get::<_, String>(1) else {
            continue;
        };
        let Ok(json) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        if let Value::Object(accounts) = json {
            for (account, config) in accounts {
                if !account.trim().is_empty() && config.is_object() {
                    configs.push((account, row.get(0)?, config));
                }
            }
        }
    }
    Ok(configs)
}

fn scoped_sections(prefs: &Connection, account: &str) -> SqlResult<Option<(String, Value)>> {
    let mut matches = section_configs(prefs)?
        .into_iter()
        .filter(|(id, _, _)| id == account);
    let first = matches.next();
    Ok(if matches.next().is_none() {
        first.map(|(_, scope, config)| (scope, config))
    } else {
        None
    })
}

// An unsent composer has no desktop-last-route-v1. The renderer still has a
// scoped map of client threads to local thread IDs. Resolve only the owner
// pair here; the normal title query and archive checks keep their own filters.
fn bound_owner(db: &Connection, prefs: &Connection, scope: &str) -> SqlResult<Option<Owner>> {
    let mut stmt = prefs.prepare(
        "SELECT value FROM settings WHERE scope=? AND key='client-thread-bindings-v1' LIMIT 2",
    )?;
    let mut rows = stmt.query([scope])?;
    let Some(row) = rows.next()? else {
        return Ok(None);
    };
    let Some(Value::Object(bindings)) = row
        .get_ref(0)?
        .as_str()
        .ok()
        .and_then(|s| serde_json::from_str(s).ok())
    else {
        return Ok(None);
    };
    if rows.next()?.is_some() {
        return Ok(None);
    }
    let ids: Vec<_> = bindings
        .values()
        .filter_map(Value::as_str)
        .filter_map(valid_id)
        .collect();
    if ids.is_empty() {
        return Ok(None);
    }
    // Use one parameter even for large workspaces. Old bindings may outlive
    // their threads; multiple distinct accounts or users are ambiguous.
    let mut query = db.prepare(
        "SELECT DISTINCT creator_account_id, creator_user_id FROM threads
         WHERE id IN (SELECT value FROM json_each(?1))
           AND length(trim(creator_account_id))>0 AND length(trim(creator_user_id))>0 LIMIT 2",
    )?;
    let rows = query.query([serde_json::json!(ids).to_string()])?;
    let Some(pair) = unique_owner(rows)? else {
        return Ok(None);
    };
    let configs = section_configs(prefs)?;
    if configs.iter().any(|(_, s, _)| s == scope)
        && !configs
            .iter()
            .any(|(id, s, _)| s == scope && id == &pair[0])
    {
        return Ok(None);
    }
    Ok(Some(pair))
}

// Re-read the native scope on every refresh, including during a draft. Never
// fall back to a different launch thread when the renderer has an active owner.
fn workspace_owner(
    db: &Connection,
    fields: &HashSet<String>,
    prefs: Option<&Connection>,
    thread: Option<&str>,
) -> SqlResult<Option<Owner>> {
    let Some(prefs) = prefs else {
        return owner(db, fields, thread);
    };
    if !columns(prefs, "settings")?.contains("scope") {
        return owner(db, fields, thread);
    }
    let mut stmt = prefs.prepare(
        "SELECT value FROM settings WHERE scope='global' AND key='electron-renderer-content-owner' LIMIT 2",
    )?;
    let mut rows = stmt.query([])?;
    let Some(row) = rows.next()? else {
        // Legacy desktops have no renderer marker.
        let route = last_workspace(db, prefs, None)?;
        return owner(db, fields, route.as_deref().or(thread));
    };
    let Some(token) = row
        .get_ref(0)?
        .as_str()
        .ok()
        .and_then(|s| serde_json::from_str::<String>(s).ok())
    else {
        return Ok(None);
    };
    if token.trim().is_empty()
        || token.contains('\0')
        || rows.next()?.is_some()
        || !fields.contains("creator_account_id")
        || !fields.contains("creator_user_id")
    {
        return Ok(None);
    }
    let scope = format!("electron-owner-atoms:{token}");
    let bound = bound_owner(db, prefs, &scope)?;
    if let Some(id) = last_workspace(db, prefs, Some(&scope))? {
        let route = owner(db, fields, Some(&id))?;
        // Opening a project chat created by another user must not switch the
        // active user, expose their standalone chats, or unlock their archives.
        if let (Some(active), Some(selected)) = (&bound, &route) {
            if active[0] == selected[0] {
                return Ok(bound);
            }
        }
        return Ok(route);
    }
    Ok(bound)
}

pub fn sidebar_width() -> Option<f64> {
    let home = home()?;
    let prefs = open(&home.join(".codex-global-state.sqlite"), 100).ok()?;
    width(&prefs, || {
        let db = open(&state_file(&home), 100).ok()?;
        let fields = columns(&db, "threads").ok()?;
        let [account, _] =
            workspace_owner(&db, &fields, Some(&prefs), launch_thread().as_deref()).ok()??;
        Some(account)
    })
    .ok()?
}

// Width is in logical units. A single layout may live outside the account scope.
fn width(
    prefs: &Connection,
    current_account: impl FnOnce() -> Option<String>,
) -> SqlResult<Option<f64>> {
    let scope = scope_column(prefs)?;
    let mut stmt = prefs.prepare(&format!(
        "SELECT DISTINCT {scope}, CAST(value AS TEXT) FROM settings
         WHERE key='sidebar-width' AND length(value) BETWEEN 1 AND 32"
    ))?;
    let rows = stmt.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    let widths = rows.collect::<SqlResult<Vec<_>>>()?;
    let unique = |scope: Option<&str>| -> Option<f64> {
        let mut result = None;
        for (key, raw) in &widths {
            if scope.is_some_and(|s| s != key.as_str()) {
                continue;
            }
            let value = raw.trim().parse::<f64>().ok()?;
            if !(160.0..=1600.0).contains(&value) || result.is_some_and(|w| w != value) {
                return None;
            }
            result = Some(value);
        }
        result
    };
    let shared = unique(None);
    if shared.is_some() || widths.len() < 2 {
        return Ok(shared);
    }
    let Some(account) = current_account() else {
        return Ok(None);
    };
    let Some((id, _)) = scoped_sections(prefs, &account)? else {
        return Ok(None);
    };
    Ok(unique(Some(&id)))
}

fn strings(value: &Value) -> impl Iterator<Item = &str> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
}

fn items(value: &Value) -> impl Iterator<Item = (&String, &Value)> {
    value.as_object().into_iter().flatten()
}

fn project_keys(value: &Value) -> impl Iterator<Item = &str> {
    strings(value)
        .filter_map(|s| s.strip_prefix("codex:project:"))
        .filter(|s| !s.is_empty())
}

fn shared_sidebar(prefs: &Connection) -> SqlResult<Value> {
    let scope = scope_column(prefs)?;
    let mut stmt = prefs.prepare(&format!(
        "SELECT key, value FROM settings WHERE {scope}='global' AND key IN (
           'projectless-thread-ids','thread-project-assignments','thread-project-membership-host-ids',
           'app-server-project-id-by-legacy-project-id-by-host','local-projects',
           'pinned-project-ids','project-order')"
    ))?;
    let rows = stmt.query([])?;
    let mut settings = serde_json::json!({});
    merge_settings(&mut settings, rows)?;
    Ok(settings)
}

fn merge_settings(settings: &mut Value, mut rows: rusqlite::Rows<'_>) -> SqlResult<()> {
    while let Some(row) = rows.next()? {
        let Ok(raw) = row.get::<_, String>(1) else {
            continue;
        };
        if let Ok(json) = serde_json::from_str::<Value>(&raw) {
            let key: String = row.get(0)?;
            settings[key] = json;
        }
    }
    Ok(())
}

// Build SQL only from known column names, so older local indexes do not need
// a migration. Never issue a title query without an owner predicate.
struct Thread {
    chat: Chat,
    cwd: String,
}

fn threads(
    db: &Connection,
    fields: &HashSet<String>,
    owner: &Owner,
    local_ids: &[&str],
) -> SqlResult<Vec<Thread>> {
    let mut titles = Vec::new();
    for key in ["name", "title"] {
        if fields.contains(key) {
            titles.push(format!("nullif(trim(t.{key}),'')"));
        }
    }
    let mut times = Vec::new();
    for key in ["recency_at", "updated_at", "created_at"] {
        if fields.contains(key) {
            times.push(format!("nullif(t.{key},0)"));
        } else if fields.contains(&format!("{key}_ms")) {
            times.push(format!("nullif(t.{key}_ms,0)/1000.0"));
        }
    }
    if titles.is_empty()
        || times.is_empty()
        || !(fields.contains("archived") || fields.contains("archived_at"))
    {
        return Err(rusqlite::Error::InvalidQuery);
    }
    let mut filters = vec![String::from(
        "t.creator_account_id=?1 AND (t.creator_user_id=?2 OR
           (length(trim(t.creator_user_id))>0 AND t.id IN (SELECT value FROM json_each(?3))))",
    )];
    if fields.contains("archived") {
        filters.push("t.archived=0".into());
    }
    for key in [
        "archived_at",
        "attached_thread_parent_id",
        "agent_path",
        "agent_role",
    ] {
        if fields.contains(key) {
            filters.push(format!("t.{key} IS NULL"));
        }
    }
    if fields.contains("thread_source") {
        filters.push("t.thread_source='user'".into());
    } else if fields.contains("source") {
        filters.push("t.source IN ('cli','vscode','appServer','app_server')".into());
    } else {
        return Err(rusqlite::Error::InvalidQuery);
    }
    if fields.contains("history_mode") {
        filters.push("t.history_mode IN ('paginated','full')".into());
    }
    if columns(db, "thread_spawn_edges")?.contains("child_thread_id") {
        filters.push(
            "NOT EXISTS (SELECT 1 FROM thread_spawn_edges e WHERE e.child_thread_id=t.id)".into(),
        );
    }
    let project = if fields.contains("project_id") {
        "coalesce(t.project_id,'')"
    } else {
        "''"
    };
    let cwd = if fields.contains("cwd") {
        "coalesce(t.cwd,'')"
    } else {
        "''"
    };
    let rollout = if fields.contains("rollout_path") {
        "t.rollout_path"
    } else {
        "NULL"
    };
    let tie = if fields.contains("recency_at_ms") {
        "t.recency_at_ms DESC,"
    } else {
        ""
    };
    let sql = format!(
        "SELECT t.id, coalesce({},''), {project}, {cwd}, coalesce({},0) AS activity, {rollout}, t.creator_user_id<>?2
         FROM threads t WHERE {} ORDER BY activity DESC, {tie} t.id DESC",
        titles.join(","),
        times.join(","),
        filters.join(" AND ")
    );
    let mut stmt = db.prepare(&sql)?;
    let mut rows = stmt.query(rusqlite::params![
        owner[0],
        owner[1],
        serde_json::json!(local_ids).to_string()
    ])?;
    let mut seen = HashSet::new();
    let mut results = Vec::new();
    while let Some(row) = rows.next()? {
        let Some(id) = valid_id(row.get_ref(0)?.as_str().unwrap_or("")) else {
            continue;
        };
        let title = row.get::<_, String>(1)?.trim().to_owned();
        let seconds: f64 = row.get(4)?;
        if title.is_empty() || !(1.0..253402300799.0).contains(&seconds) || !seen.insert(id.clone())
        {
            continue;
        }
        let project_only: bool = row.get(6)?;
        results.push(Thread {
            chat: Chat {
                project_only,
                history_id: if project_only {
                    None
                } else {
                    activity::history_id(&id, row.get_ref(5)?.as_str().ok())
                },
                id,
                title,
                project_id: row.get(2)?,
                updated_at: seconds as i64,
            },
            cwd: row.get(3)?,
        });
    }
    Ok(results)
}

// Normalize lexically, without probing the project directory or resolving links.
// The stored Windows paths often include a verbatim prefix that project roots lack.
fn folder(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.contains('\0') {
        return None;
    }
    let unix = raw.starts_with('/') && !raw.starts_with("//");
    let normalized = if unix {
        raw.to_owned()
    } else {
        raw.replace('\\', "/")
    };
    let value = normalized.strip_prefix("//?/").unwrap_or(&normalized);
    let (base, rest) = if unix {
        ("/".to_owned(), value)
    } else if value.as_bytes().first()?.is_ascii_alphabetic() && value.get(1..3) == Some(":/") {
        (value[..3].to_owned(), &value[3..])
    } else {
        let network = value.strip_prefix("//").or_else(|| {
            (value.len() != normalized.len() && value.get(..4)?.eq_ignore_ascii_case("UNC/"))
                .then(|| &value[4..])
        })?;
        let mut parts = network.splitn(3, '/');
        let (server, share) = (parts.next()?, parts.next()?);
        if [server, share]
            .iter()
            .any(|v| matches!(*v, "" | "." | ".." | "?"))
        {
            return None;
        }
        (format!("//{server}/{share}/"), parts.next().unwrap_or(""))
    };
    let mut parts = Vec::new();
    for part in rest.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            _ => parts.push(part),
        }
    }
    let path = base + &parts.join("/");
    Some(if unix { path } else { path.replace('/', "\\") })
}

pub(crate) fn path_key(path: &str) -> String {
    if path.starts_with('/') {
        path.to_owned()
    } else {
        path.replace('\\', "/").to_lowercase()
    }
}

#[derive(Default)]
struct Projects {
    projects: Vec<Project>,
    by_key: HashMap<String, usize>,
    by_path: HashMap<String, usize>,
}

impl Projects {
    fn add(&mut self, key: &str, name: &str, raw: &str) {
        let Some(path) = folder(raw) else { return };
        let lookup = path_key(&path);
        let index = self
            .by_key
            .get(key)
            .or_else(|| self.by_path.get(&lookup))
            .copied();
        let index = index.unwrap_or_else(|| {
            let label = if name.trim().is_empty() {
                let separator = if path.starts_with('/') { '/' } else { '\\' };
                path.rsplit(separator)
                    .next()
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&path)
            } else {
                name.trim()
            };
            let name = label.to_owned();
            self.projects.push(Project {
                id: path,
                name,
                ..Project::default()
            });
            self.projects.len() - 1
        });
        self.by_key.insert(key.to_owned(), index);
        self.by_path.entry(lookup).or_insert(index);
    }

    // The native index can retain rows after "Remove project". Prefer the
    // desktop roster when its membership and order agree in one snapshot.
    // A partial migration or malformed row must not hide native projects.
    fn desktop_roster(settings: &Value) -> bool {
        let Some(local) = settings["local-projects"].as_object() else {
            return false;
        };
        let Some(order) = settings["project-order"].as_array() else {
            return false;
        };
        let ids: HashSet<_> = strings(&settings["project-order"]).collect();
        !local.is_empty()
            && ids.len() == order.len()
            && ids.len() == local.len()
            && local.iter().all(|(key, project)| {
                !key.is_empty()
                    && ids.contains(key.as_str())
                    && project["id"] == key.as_str()
                    && project["rootPaths"].as_array().is_some_and(|paths| {
                        !paths.is_empty()
                            && paths.iter().all(|p| p.as_str().and_then(folder).is_some())
                    })
            })
    }

    fn read(db: &Connection, settings: &Value) -> SqlResult<(Self, bool)> {
        let mut result = Self::default();
        let project = columns(db, "projects")?;
        let root = columns(db, "project_roots")?;
        let native = project.contains("id")
            && project.contains("name")
            && root.contains("project_id")
            && root.contains("path");
        if native && !Self::desktop_roster(settings) {
            let p = if project.contains("position") {
                "p.position,"
            } else {
                ""
            };
            let r = if root.contains("position") {
                "r.position"
            } else {
                "r.path"
            };
            let mut stmt = db.prepare(&format!(
                "SELECT p.id, coalesce(p.name,''), r.path FROM projects p JOIN project_roots r
                 ON p.id=r.project_id WHERE r.path IS NOT NULL ORDER BY {p} p.id, {r}"
            ))?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                result.add(
                    &row.get::<_, String>(0)?,
                    &row.get::<_, String>(1)?,
                    &row.get::<_, String>(2)?,
                );
            }
        } else {
            for (key, project) in items(&settings["local-projects"]) {
                for path in strings(&project["rootPaths"]) {
                    result.add(key, project["name"].as_str().unwrap_or(""), path);
                }
            }
        }
        for (host, mappings) in
            items(&settings["app-server-project-id-by-legacy-project-id-by-host"])
        {
            if host != "local" && !host.starts_with("local:") {
                continue;
            }
            for (legacy, current) in items(mappings) {
                let Some(current) = current.as_str() else {
                    continue;
                };
                if let Some(&index) = result.by_key.get(current) {
                    result.by_key.entry(legacy.clone()).or_insert(index);
                } else if let Some(&index) = result.by_key.get(legacy) {
                    result.by_key.insert(current.to_owned(), index);
                }
            }
        }
        Ok((result, native))
    }

    // Only an explicit assignment to a known local project qualifies. Older
    // assignments may lack a host ID. Never infer shared membership from cwd.
    fn local_assignments<'a>(
        &self,
        settings: &'a Value,
        unassigned: &HashSet<&str>,
    ) -> Vec<&'a str> {
        let hosts = &settings["thread-project-membership-host-ids"];
        items(&settings["thread-project-assignments"])
            .filter(|(id, assignment)| {
                assignment["projectKind"] == "local"
                    && assignment["projectId"]
                        .as_str()
                        .is_some_and(|key| self.by_key.contains_key(key))
                    && !unassigned.contains(id.as_str())
                    && hosts.get(id.as_str()).is_none_or(|host| host == "local")
                    && valid_id(id).is_some()
            })
            .map(|(id, _)| id.as_str())
            .collect()
    }

    fn resolve(
        &self,
        thread: &Thread,
        assigned: &Value,
        unassigned: &HashSet<&str>,
    ) -> Option<usize> {
        if let Some(index) = self.by_key.get(&thread.chat.project_id) {
            return Some(*index);
        }
        if unassigned.contains(thread.chat.id.as_str()) {
            return None;
        }
        if let Some(index) = assigned[&thread.chat.id]["projectId"]
            .as_str()
            .and_then(|key| self.by_key.get(key))
        {
            return Some(*index);
        }
        let path = path_key(&folder(&thread.cwd)?);
        self.by_path
            .iter()
            .filter(|(root, _)| {
                path.strip_prefix(root.as_str()).is_some_and(|tail| {
                    tail.is_empty() || root.ends_with('/') || tail.starts_with('/')
                })
            })
            .max_by_key(|(root, _)| root.len())
            .map(|(_, index)| *index)
    }

    // Projects are local to this computer. A workspace with an empty section
    // store must not wipe out the one usable layout for these same projects.
    // Resolve project aliases first, ignore chat-only or stale sections, and
    // never concatenate independent layouts or use them to select chat titles.
    fn apply_layout(
        &self,
        prefs: &Connection,
        account: Option<&str>,
        settings: &mut Value,
    ) -> SqlResult<()> {
        let configs = section_configs(prefs)?;
        let current = account.and_then(|id| {
            let mut matches = configs.iter().filter(|(key, _, _)| key == id);
            let first = matches.next()?;
            matches.next().is_none().then_some(first)
        });
        let usable = |config: &Value| {
            config["sections"].as_array().is_some_and(|sections| {
                sections.iter().any(|section| {
                    section["id"].as_str().is_some_and(|id| !id.is_empty())
                        && project_keys(&section["itemKeys"])
                            .any(|key| self.by_key.contains_key(key))
                })
            })
        };
        let mut candidates = configs.iter().filter(|(_, _, config)| usable(config));
        let unique = candidates.next().filter(|_| candidates.next().is_none());
        let Some((_, scope, config)) = current.filter(|(_, _, v)| usable(v)).or(unique).or(current)
        else {
            return Ok(());
        };
        let column = scope_column(prefs)?;
        let mut stmt = prefs.prepare(&format!(
            "SELECT key, value FROM settings WHERE {column}=? AND key IN
            ('unified-sidebar-pinned-order-v1','unified-sidebar-project-order-v1')"
        ))?;
        merge_settings(settings, stmt.query([scope])?)?;
        settings["custom"] = config.clone();
        Ok(())
    }

    fn ordered(&self, settings: &Value) -> Vec<Project> {
        let custom = &settings["custom"];
        let folded: HashSet<_> = strings(&custom["collapsedSectionIds"]).collect();
        let mut shown = HashSet::new();
        let mut projects = Vec::new();
        let mut show = |index: usize, section: &str, name: &str| {
            if shown.insert(index) {
                let mut project = self.projects[index].clone();
                project.section_id = section.to_owned();
                project.section_name = name.to_owned();
                project.collapsed = folded.contains(section)
                    || section
                        .strip_prefix("custom:")
                        .is_some_and(|id| folded.contains(id));
                projects.push(project);
            }
        };
        let show_index = |key: &str| self.by_key.get(key).copied();
        let sections = custom["sections"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        // Membership and display order are separate. The scoped order can be
        // empty, mention just chats, or omit a recently pinned local project.
        // Resolve both lists to project indices before comparing legacy IDs.
        let membership = &settings["pinned-project-ids"];
        let pinned: Vec<_> = strings(membership).filter_map(show_index).collect();
        let order = project_keys(&settings["unified-sidebar-pinned-order-v1"]);
        for index in order.filter_map(show_index) {
            if !membership.is_array() || pinned.contains(&index) {
                show(index, "pinned", "已置顶");
            }
        }
        // An old global pin alone must not steal an explicitly grouped item.
        let grouped: HashSet<_> = sections
            .iter()
            .filter(|s| s["id"].as_str().is_some_and(|id| !id.is_empty()))
            .flat_map(|s| project_keys(&s["itemKeys"]))
            .filter_map(show_index)
            .collect();
        for index in pinned {
            if !grouped.contains(&index) {
                show(index, "pinned", "已置顶");
            }
        }
        let section_ids = sections.iter().filter_map(|v| v["id"].as_str());
        let mut visited = HashSet::new();
        for key in strings(&custom["sectionOrder"]).chain(section_ids) {
            let id = key.strip_prefix("custom:").unwrap_or(key);
            if id.is_empty() || !visited.insert(id) {
                continue;
            }
            let Some(section) = sections.iter().find(|s| s["id"].as_str() == Some(id)) else {
                continue;
            };
            let name = section["name"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("自定义分区");
            let group = format!("custom:{id}");
            for index in project_keys(&section["itemKeys"]).filter_map(show_index) {
                show(index, &group, name);
            }
        }
        let normal = project_keys(&settings["unified-sidebar-project-order-v1"])
            .chain(strings(&settings["project-order"]));
        for index in normal.filter_map(show_index).chain(0..self.projects.len()) {
            show(index, "projects", "项目");
        }
        projects
    }
}

fn load(db: &Connection, prefs: Option<&Connection>, thread: Option<&str>) -> SqlResult<Catalog> {
    let fields = columns(db, "threads")?;
    if !fields.contains("id") {
        return Err(rusqlite::Error::InvalidQuery);
    }
    let identity = workspace_owner(db, &fields, prefs, thread)?;
    let mut settings = prefs.map(shared_sidebar).transpose()?.unwrap_or_default();
    let unassigned: HashSet<_> = strings(&settings["projectless-thread-ids"]).collect();
    let (mut index, native) = Projects::read(db, &settings)?;
    let threads = match identity.as_ref() {
        Some(pair) => threads(
            db,
            &fields,
            pair,
            &index.local_assignments(&settings, &unassigned),
        )?,
        None => Vec::new(),
    };
    let account = identity.as_ref().map(|pair| pair[0].as_str());
    if !native && index.projects.is_empty() {
        for row in &threads {
            if !unassigned.contains(row.chat.id.as_str()) {
                index.add(&row.cwd, "", &row.cwd);
            }
        }
    }
    let mut chats = Vec::with_capacity(threads.len());
    for thread in threads {
        if thread.chat.project_only && !thread.chat.project_id.is_empty() {
            let assigned =
                settings["thread-project-assignments"][&thread.chat.id]["projectId"].as_str();
            if index.by_key.get(&thread.chat.project_id)
                != assigned.and_then(|id| index.by_key.get(id))
            {
                continue;
            }
        }
        let project = index.resolve(
            &thread,
            &settings["thread-project-assignments"],
            &unassigned,
        );
        let mut chat = thread.chat;
        chat.project_id = project
            .map(|i| index.projects[i].id.clone())
            .unwrap_or_default();
        chats.push(chat);
    }
    if let Some(prefs) = prefs {
        index.apply_layout(prefs, account, &mut settings)?;
    }
    let mut projects = index.ordered(&settings);
    if chats.iter().any(|chat| chat.project_id.is_empty()) {
        projects.push(Project {
            name: "无项目".into(),
            ..Project::default()
        });
    }
    Ok(Catalog {
        projects,
        chats,
        waiting_for_workspace: identity.is_none(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ANCHOR: &str = "00000000-0000-4000-8000-000000000001";

    #[test]
    fn rename_preserves_original_title_order_and_other_threads() -> Result<(), String> {
        let (mut db, prefs) = fixture().unwrap();
        db.execute_batch("PRAGMA query_only=OFF").unwrap();
        let read =
            |db: &Connection| load(db, Some(&prefs), Some(ANCHOR)).map_err(|e| e.to_string());
        let mut expected = read(&db)?;
        let target = expected.owned_chat(ANCHOR).unwrap().clone();
        let name = "设计 'v2' 📝";
        rename_in(&mut db, &target, name, read)?;
        expected
            .chats
            .iter_mut()
            .find(|c| c.id == ANCHOR)
            .unwrap()
            .title = name.into();
        assert_eq!(read(&db)?, expected);
        assert_eq!(
            db.query_row("SELECT title FROM threads WHERE id=?1", [ANCHOR], |row| row
                .get::<_, String>(0))
                .unwrap(),
            "sample 1"
        );
        assert!(rename_in(&mut db, &target, "stale", read).is_err());
        assert_eq!(read(&db)?, expected);
        Ok(())
    }

    #[test]
    fn rename_rechecks_workspace_and_rolls_back_ambiguous_ids() -> SqlResult<()> {
        let (mut db, prefs) = fixture()?;
        db.execute_batch("PRAGMA query_only=OFF")?;
        let target = load(&db, Some(&prefs), Some(ANCHOR))?
            .owned_chat(ANCHOR)
            .unwrap()
            .clone();
        let other = "00000000-0000-4000-8000-000000000006";
        let read = |db: &Connection| load(db, None, Some(other)).map_err(|e| e.to_string());
        assert!(rename_in(&mut db, &target, "wrong owner", read).is_err());
        let read = |db: &Connection| {
            load(db, None, Some("00000000-0000-4000-8000-000000000002")).map_err(|e| e.to_string())
        };
        db.execute("UPDATE threads SET archived=1 WHERE id=?1", [ANCHOR])?;
        assert!(rename_in(&mut db, &target, "archived", read).is_err());
        db.execute("UPDATE threads SET archived=0 WHERE id=?1", [ANCHOR])?;
        db.execute(
            "INSERT INTO threads SELECT * FROM threads WHERE id=?1",
            [ANCHOR],
        )?;
        assert!(rename_in(&mut db, &target, "duplicate", read).is_err());
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM threads WHERE name='显示名'",
                [],
                |r| r.get::<_, i64>(0)
            )?,
            2
        );
        Ok(())
    }

    #[test]
    fn archive_resolves_latest_rollout_in_current_workspace_by_id() {
        let mut visible = Catalog {
            chats: vec![Chat {
                id: ANCHOR.into(),
                title: "new title".into(),
                history_id: Some("latest".into()),
                updated_at: 100,
                ..Chat::default()
            }],
            ..Catalog::default()
        };
        assert_eq!(
            visible.owned_chat(ANCHOR).unwrap().history_id.as_deref(),
            Some("latest")
        );
        assert!(visible.owned_chat("new title").is_none());
        visible.waiting_for_workspace = true;
        assert!(visible.owned_chat(ANCHOR).is_none());
    }

    #[test]
    fn archive_checks_only_the_selected_tree_and_handles_duplicate_edges() -> SqlResult<()> {
        let db = Connection::open_in_memory()?;
        let ids = (1..=6).map(Uuid::from_u128).collect::<Vec<_>>();
        db.execute_batch(
            "CREATE TABLE threads(id TEXT PRIMARY KEY, creator_account_id TEXT, creator_user_id TEXT, archived INTEGER);
            CREATE TABLE thread_spawn_edges(parent_thread_id TEXT,child_thread_id TEXT);",
        )?;
        for (i, id) in ids.iter().enumerate() {
            db.execute(
                "INSERT INTO threads VALUES (?1,?2,'user',?3)",
                rusqlite::params![
                    id.to_string(),
                    if i == 5 { "other" } else { "account" },
                    i == 3
                ],
            )?;
        }
        for (a, b) in [(0, 1), (0, 1), (1, 2), (1, 3), (2, 1), (0, 5)] {
            db.execute(
                "INSERT INTO thread_spawn_edges VALUES(?1,?2)",
                [ids[a].to_string(), ids[b].to_string()],
            )?;
        }
        db.execute_batch("PRAGMA query_only=ON;")?;
        let mut tree = archive_tree(&db, &ids[0].to_string())?;
        tree.sort();
        assert_eq!(tree, ids[..4]);
        assert!(archive_tree(&db, "../escape").is_err());
        assert!(archive_targets(&Chat::default()).is_err());
        Ok(())
    }

    fn fixture() -> SqlResult<(Connection, Connection)> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE projects(id TEXT, name TEXT, position INTEGER);
             INSERT INTO projects VALUES ('A','Root',0),('B','Nested',1),('C','Pinned',2),('D','Duplicate',3);
             CREATE TABLE project_roots(project_id TEXT, path TEXT, position INTEGER);
             INSERT INTO project_roots VALUES ('A','/example/a',0),('B','/example/a/b',0),
               ('B','/extra',1),('C','/pinned',0),('D','/example/a/',0);
             CREATE TABLE threads(
                id TEXT, title TEXT, cwd TEXT, recency_at INTEGER, creator_account_id TEXT, creator_user_id TEXT,
                name TEXT, project_id TEXT, archived INTEGER DEFAULT 0, archived_at INTEGER,
                thread_source TEXT DEFAULT 'user', agent_path TEXT, agent_role TEXT, attached_thread_parent_id TEXT,
                history_mode TEXT DEFAULT 'paginated', recency_at_ms INTEGER);
             WITH RECURSIVE nums(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM nums WHERE n<16)
             INSERT INTO threads(id,title,cwd,recency_at,creator_account_id,creator_user_id)
               SELECT printf('00000000-0000-4000-8000-%012d',n),'sample '||n,'/example/a/b/work',1700000000+n,'primary','user' FROM nums;
             UPDATE threads SET name='显示名' WHERE title='sample 1';
             UPDATE threads SET cwd='/example/a/beta' WHERE title='sample 2';
             UPDATE threads SET cwd='/extra' WHERE title='sample 3';
             UPDATE threads SET creator_account_id='secondary' WHERE title='sample 6';
             UPDATE threads SET creator_user_id=NULL WHERE title='sample 7';
             UPDATE threads SET archived=1 WHERE title='sample 8';
             UPDATE threads SET agent_role='worker' WHERE title='sample 9';
             UPDATE threads SET attached_thread_parent_id='parent' WHERE title='sample 10';
             UPDATE threads SET thread_source='subagent' WHERE title='sample 11';
             UPDATE threads SET history_mode='temporary' WHERE title='sample 12';
             UPDATE threads SET id='invalid' WHERE title='sample 13';
             UPDATE threads SET title='  ' WHERE title='sample 14';
             UPDATE threads SET creator_user_id='different-user' WHERE title='sample 16';
             CREATE TABLE thread_spawn_edges(child_thread_id TEXT);
             INSERT INTO thread_spawn_edges SELECT id FROM threads WHERE title='sample 15';
             PRAGMA query_only=ON;",
        )?;

        let prefs = Connection::open_in_memory()?;
        prefs.execute_batch("CREATE TABLE settings(scope TEXT,key TEXT,value TEXT);")?;
        let values = [
            (
                "global",
                "thread-project-assignments",
                json!({
                    "00000000-0000-4000-8000-000000000004": {"projectId":"oldC"}
                }),
            ),
            (
                "global",
                "projectless-thread-ids",
                json!(["00000000-0000-4000-8000-000000000005"]),
            ),
            (
                "global",
                "app-server-project-id-by-legacy-project-id-by-host",
                json!({
                    "local":{"oldB":"B","oldC":"C"}, "remote":{"oldB":"A"}
                }),
            ),
            ("other", "projectless-thread-ids", json!([ANCHOR])),
            (
                "other",
                "sidebar-custom-sections-v3",
                json!({"secondary": {}}),
            ),
            (
                "other",
                "unified-sidebar-pinned-order-v1",
                json!(["codex:project:A"]),
            ),
            ("other", "sidebar-width", json!(513)),
            ("target", "sidebar-width", json!(342.25)),
            (
                "target",
                "sidebar-custom-sections-v3",
                json!({"primary":{
                    "collapsedSectionIds":["custom:x"],"sectionOrder":["custom:x"],
                    "sections":[{"id":"x","name":"分区","itemKeys":["codex:project:oldB",null,"codex:project:oldC"]}]
                }}),
            ),
            (
                "target",
                "unified-sidebar-pinned-order-v1",
                json!(["codex:project:oldC"]),
            ),
            (
                "target",
                "unified-sidebar-project-order-v1",
                json!(["codex:project:A", "codex:project:B"]),
            ),
        ];
        for (scope, key, value) in values {
            prefs.execute(
                "INSERT INTO settings VALUES(?,?,?)",
                [scope, key, &value.to_string()],
            )?;
        }
        prefs.execute_batch(
            "INSERT INTO settings VALUES('global','local-projects','{malformed');
             PRAGMA query_only=ON;",
        )?;
        Ok((db, prefs))
    }

    fn routes(entries: &[(&str, Value)]) -> SqlResult<Connection> {
        let prefs = Connection::open_in_memory()?;
        prefs.execute_batch(
            r#"CREATE TABLE settings(scope TEXT,key TEXT,value TEXT);
               INSERT INTO settings VALUES('target','sidebar-custom-sections-v3','{"primary":{}}'),
                  ('other','sidebar-custom-sections-v3','{"secondary":{}}');"#,
        )?;
        for (scope, route) in entries {
            prefs.execute(
                "INSERT INTO settings VALUES(?,'desktop-last-route-v1',?)",
                [*scope, &route.to_string()],
            )?;
        }
        prefs.execute_batch("PRAGMA query_only=ON;")?;
        Ok(prefs)
    }

    #[test]
    fn unsent_new_chat_keeps_the_active_workspace_until_the_next_route() -> SqlResult<()> {
        let (db, prefs) = fixture()?;
        let second = "00000000-0000-4000-8000-000000000006";
        prefs.execute_batch(
            r#"PRAGMA query_only=OFF;
            UPDATE settings SET scope='electron-owner-atoms:first' WHERE scope='target';
            UPDATE settings SET scope='electron-owner-atoms:second' WHERE scope='other';
            INSERT INTO settings VALUES('global','electron-renderer-content-owner','"first"');"#,
        )?;
        for (scope, id) in [("first", ANCHOR), ("second", second)] {
            prefs.execute(
                "INSERT INTO settings VALUES(?, 'client-thread-bindings-v1', ?)",
                [
                    format!("electron-owner-atoms:{scope}"),
                    json!({"client":id}).to_string(),
                ],
            )?;
        }
        prefs.execute(
            "INSERT INTO settings VALUES('electron-owner-atoms:first','desktop-last-route-v1',?)",
            [json!({"route":format!("/local/{ANCHOR}")}).to_string()],
        )?;
        let before = load(&db, Some(&prefs), None)?;
        assert_eq!(before.chats.len(), 5);
        // The native composer removes the last route until the first message.
        prefs.execute("DELETE FROM settings WHERE key='desktop-last-route-v1'", [])?;
        for _ in 0..3 {
            let draft = load(&db, Some(&prefs), None)?;
            assert!(!draft.waiting_for_workspace);
            assert_eq!(draft, before);
            assert!(draft.owned_chat(second).is_none());
        }
        // Keep reading the live index, not a frozen copy of the previous list.
        db.execute_batch(
            "PRAGMA query_only=OFF; UPDATE threads SET name='Updated' WHERE title='sample 1';",
        )?;
        let refreshed = load(&db, Some(&prefs), Some(second))?;
        assert_eq!(refreshed.owned_chat(ANCHOR).unwrap().title, "Updated");
        // An inactive renderer can still have a saved route from before a switch.
        prefs.execute(
            "INSERT INTO settings VALUES('electron-owner-atoms:first','desktop-last-route-v1',?)",
            [json!(format!("/local/{ANCHOR}")).to_string()],
        )?;
        prefs.execute_batch(
            r#"UPDATE settings SET value='"second"' WHERE key='electron-renderer-content-owner';"#,
        )?;
        let switched = load(&db, Some(&prefs), Some(ANCHOR))?;
        assert_eq!(switched.chats.len(), 1);
        assert_eq!(switched.chats[0].id, second);
        assert!(switched.owned_chat(ANCHOR).is_none());
        Ok(())
    }

    #[test]
    fn draft_never_inherits_an_unverified_or_mixed_owner() -> SqlResult<()> {
        let (db, prefs) = fixture()?;
        prefs.execute_batch(
            r#"PRAGMA query_only=OFF;
            UPDATE settings SET scope='electron-owner-atoms:first' WHERE scope='target';
            INSERT INTO settings VALUES('global','electron-renderer-content-owner','"first"'),
                ('electron-owner-atoms:first','client-thread-bindings-v1','{}');"#,
        )?;
        let other_account = "00000000-0000-4000-8000-000000000006";
        let same_account_other_user = "00000000-0000-4000-8000-000000000016";
        let check_hidden = || -> SqlResult<()> {
            let data = load(&db, Some(&prefs), Some(ANCHOR))?;
            assert!(data.waiting_for_workspace && data.chats.is_empty());
            assert!(data.owned_chat(ANCHOR).is_none());
            Ok(())
        };
        for bindings in [
            "{}".to_string(),
            "{malformed".to_string(),
            json!({"x":"not-a-thread"}).to_string(),
            json!({"x":other_account}).to_string(),
            json!({"x":ANCHOR,"y":other_account}).to_string(),
            json!({"x":ANCHOR,"y":same_account_other_user}).to_string(),
        ] {
            prefs.execute(
                "UPDATE settings SET value=? WHERE key='client-thread-bindings-v1'",
                [bindings],
            )?;
            check_hidden()?;
        }
        prefs.execute(
            "UPDATE settings SET value=? WHERE key='client-thread-bindings-v1'",
            [json!({"x": ANCHOR}).to_string()],
        )?;
        for marker in ["null", "{}", r#""""#, r#""missing""#] {
            prefs.execute(
                "UPDATE settings SET value=? WHERE key='electron-renderer-content-owner'",
                [marker],
            )?;
            check_hidden()?;
        }
        prefs.execute_batch(
            r#"INSERT INTO settings VALUES('global','electron-renderer-content-owner','"first"');"#,
        )?;
        check_hidden()?;
        Ok(())
    }

    #[test]
    fn desktop_route_selects_only_the_matching_workspace() -> SqlResult<()> {
        let (db, _) = fixture()?;
        let route = format!("/local/{ANCHOR}");
        for saved in [json!(route), json!({"route": route, "row": 4})] {
            let prefs = routes(&[("target", saved)])?;
            let id = last_workspace(&db, &prefs, None)?;
            assert_eq!(id.as_deref(), Some(ANCHOR));
            let data = load(&db, Some(&prefs), None)?;
            assert!(!data.waiting_for_workspace);
            assert_eq!(data.chats.len(), 5);
        }
        Ok(())
    }

    #[test]
    fn ambiguous_or_unverified_routes_never_choose_an_account() -> SqlResult<()> {
        let (db, prefs) = fixture()?;
        assert!(last_workspace(&db, &prefs, None)?.is_none());
        let route = json!(format!("/local/{ANCHOR}"));
        let duplicate = routes(&[("target", route.clone()), ("other", route.clone())])?;
        assert!(last_workspace(&db, &duplicate, None)?.is_none());
        let mismatch = routes(&[("other", route)])?;
        assert!(last_workspace(&db, &mismatch, None)?.is_none());
        for saved in [
            json!(format!("/local/{ANCHOR}?extra")),
            json!(format!("/cloud/{ANCHOR}")),
            json!({"nested":{"route":format!("/local/{ANCHOR}")}}),
            json!("/local/00000000-0000-4000-8000-000000000007"), // incomplete owner
            json!("/local/00000000-0000-4000-8000-000000000099"), // missing thread
            json!("/local/not-an-id"),
            Value::Null,
        ] {
            assert!(last_workspace(&db, &routes(&[("target", saved)])?, None)?.is_none());
        }
        Ok(())
    }

    #[test]
    fn route_needs_a_unique_thread_even_if_the_owner_matches() -> SqlResult<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE threads(id TEXT, creator_account_id TEXT, creator_user_id TEXT);",
        )?;
        for _ in 0..2 {
            db.execute("INSERT INTO threads VALUES(?,'primary','user')", [ANCHOR])?;
        }
        db.execute_batch("PRAGMA query_only=ON")?;
        let prefs = routes(&[("target", json!(format!("/local/{ANCHOR}")))])?;
        assert!(last_workspace(&db, &prefs, None)?.is_none());
        assert!(owner(&db, &columns(&db, "threads")?, Some(""))?.is_none());
        Ok(())
    }

    #[test]
    fn native_projects_and_owner_scoped_chats() -> SqlResult<()> {
        let (db, prefs) = fixture()?;
        let data = load(&db, Some(&prefs), Some(ANCHOR))?;
        assert!(!data.waiting_for_workspace);
        let order: Vec<_> = data
            .projects
            .iter()
            .map(|p| (p.id.as_str(), p.section_id.as_str()))
            .collect();
        assert_eq!(
            order,
            [
                ("/pinned", "pinned"),
                ("/example/a/b", "custom:x"),
                ("/example/a", "projects"),
                ("", "")
            ]
        );
        assert_eq!(data.projects[1].section_name, "分区");
        assert!(data.projects[1].collapsed);
        let paths: Vec<_> = data.chats.iter().map(|c| c.project_id.as_str()).collect();
        assert_eq!(
            paths,
            ["", "/pinned", "/example/a/b", "/example/a", "/example/a/b"]
        );
        assert_eq!(data.chats[4].title, "显示名");
        assert_eq!(data.chats[4].id, ANCHOR);
        assert_eq!(data.chats[0].updated_at, 1700000005);
        Ok(())
    }

    #[test]
    fn removed_project_stays_out_of_the_desktop_roster() -> SqlResult<()> {
        let (db, prefs) = fixture()?;
        prefs.execute_batch(r#"PRAGMA query_only=OFF;
            UPDATE settings SET value='{"oldB":{"id":"oldB","name":"Nested","rootPaths":["/example/a/b"]},
                "oldC":{"id":"oldC","name":"Pinned","rootPaths":["/pinned"]}}' WHERE key='local-projects';
            INSERT INTO settings VALUES('global','project-order','["oldB","oldC"]');"#)?;
        let read = || load(&db, Some(&prefs), Some(ANCHOR));
        let data = read()?;
        assert_eq!(data.projects.iter().filter(|p| !p.id.is_empty()).count(), 2);
        assert!(!data.projects.iter().any(|p| p.id == "/example/a"));
        assert_eq!(data.chats.len(), 5);
        assert!(data
            .chats
            .iter()
            .find(|t| t.title == "sample 2")
            .unwrap()
            .project_id
            .is_empty());
        // When desktop metadata is incomplete, fall back to the index.
        for order in [r#"["oldB"]"#, r#"["oldB","oldB"]"#, r#"["oldB",null]"#] {
            prefs.execute(
                "UPDATE settings SET value=? WHERE key='project-order'",
                [order],
            )?;
            assert!(read()?.projects.iter().any(|p| p.id == "/example/a"));
        }
        Ok(())
    }

    #[test]
    fn opening_a_project_chat_does_not_change_the_renderer_user() -> SqlResult<()> {
        let (db, prefs) = fixture()?;
        let id = "00000000-0000-4000-8000-000000000016";
        prefs.execute_batch(
            r#"PRAGMA query_only=OFF;
            UPDATE settings SET scope='electron-owner-atoms:first' WHERE scope='target';
            INSERT INTO settings VALUES('global','electron-renderer-content-owner','"first"');"#,
        )?;
        prefs.execute("INSERT INTO settings VALUES('electron-owner-atoms:first','client-thread-bindings-v1',?),
            ('electron-owner-atoms:first','desktop-last-route-v1',?)",
            [json!({"x":ANCHOR}).to_string(),json!(format!("/local/{id}")).to_string()])?;
        prefs.execute(
            "UPDATE settings SET value=? WHERE key='thread-project-assignments'",
            [json!({(id):{"projectKind":"local","projectId":"A"}}).to_string()],
        )?;
        let data = load(&db, Some(&prefs), None)?;
        assert_eq!(data.chats.len(), 6);
        assert!(data.owned_chat(id).is_none());
        assert!(data.owned_chat(ANCHOR).is_some());
        Ok(())
    }

    #[test]
    fn explicit_local_project_membership_is_scoped_and_read_only() -> SqlResult<()> {
        let (db, prefs) = fixture()?;
        let id = "00000000-0000-4000-8000-000000000016";
        prefs.execute_batch("PRAGMA query_only=OFF;")?;
        let assign = |kind: &str, project: &str| -> SqlResult<()> {
            let mut assignments = json!({});
            // Also assign an unrelated account, an unknown owner, archived,
            // attached and spawned chats. None can bypass their own filters.
            for n in [6, 7, 8, 10, 11, 15, 16] {
                assignments[format!("00000000-0000-4000-8000-{n:012}")] =
                    json!({"projectKind":kind, "projectId":project});
            }
            prefs.execute(
                "UPDATE settings SET value=? WHERE key='thread-project-assignments'",
                [assignments.to_string()],
            )?;
            Ok(())
        };
        let read = || load(&db, Some(&prefs), Some(ANCHOR));
        for (kind, project) in [("remote", "B"), ("local", "missing"), ("", "B")] {
            assign(kind, project)?;
            assert_eq!(read()?.chats.len(), 5);
        }
        assign("local", "oldC")?;
        let catalog = read()?;
        assert_eq!(catalog.chats.len(), 6);
        let chat = &catalog.chats[0];
        assert_eq!(chat.id, id);
        assert_eq!(chat.project_id, "/pinned");
        assert!(chat.project_only && chat.history_id.is_none());
        assert!(catalog.owned_chat(id).is_none());
        assert!(catalog.owned_chat(ANCHOR).is_some());
        assert!(load(&db, Some(&prefs), None)?.chats.is_empty());
        prefs.execute(
            "INSERT INTO settings VALUES('global','thread-project-membership-host-ids',?)",
            [json!({(id): "remote"}).to_string()],
        )?;
        assert_eq!(read()?.chats.len(), 5);
        prefs.execute(
            "UPDATE settings SET value=? WHERE key='thread-project-membership-host-ids'",
            [json!({(id): "local"}).to_string()],
        )?;
        assert_eq!(read()?.chats.len(), 6);
        db.execute_batch(
            "PRAGMA query_only=OFF; UPDATE threads SET project_id='A' WHERE title='sample 16';",
        )?;
        assert_eq!(read()?.chats.len(), 5);
        db.execute_batch("UPDATE threads SET project_id=NULL WHERE title='sample 16';")?;
        prefs.execute(
            "UPDATE settings SET value=? WHERE key='projectless-thread-ids'",
            [json!([id]).to_string()],
        )?;
        assert_eq!(read()?.chats.len(), 5);
        Ok(())
    }

    #[test]
    fn ambiguous_owner_still_shows_local_projects_and_unambiguous_groups() -> SqlResult<()> {
        let (db, prefs) = fixture()?;
        for thread in [
            None,
            Some("not-an-id"),
            Some("00000000-0000-4000-8000-000000000007"),
        ] {
            let locked = load(&db, Some(&prefs), thread)?;
            assert!(locked.waiting_for_workspace && locked.chats.is_empty());
            assert_eq!(locked.projects.len(), 3);
            assert_eq!(locked.projects[0].section_id, "pinned");
            assert_eq!(locked.projects[1].section_id, "custom:x");
            assert!(locked.projects[1].collapsed);
            assert_eq!(locked.projects[2].section_id, "projects");
        }
        assert_eq!(width(&prefs, || None)?, None);
        assert_eq!(width(&prefs, || Some("primary".into()))?, Some(342.25));
        assert_eq!(width(&prefs, || Some("secondary".into()))?, Some(513.0));
        Ok(())
    }

    #[test]
    fn pinned_projects_survive_empty_chat_only_and_partial_orders() -> SqlResult<()> {
        let (db, prefs) = fixture()?;
        prefs.execute_batch(r#"PRAGMA query_only=OFF;
            INSERT INTO settings VALUES ('global','pinned-project-ids','["A","oldC","C"]');
            UPDATE settings SET value='{"primary":{"sections":[{"id":"x","name":"Custom","itemKeys":["codex:project:oldB"]}]}}'
            WHERE key='sidebar-custom-sections-v3' AND scope='target';"#)?;
        for (order, expected) in [
            (json!([]), ["/example/a", "/pinned"]),
            (json!(["codex:thread:test"]), ["/example/a", "/pinned"]),
            (
                json!(["codex:project:C", "codex:project:missing"]),
                ["/pinned", "/example/a"],
            ),
            (
                json!(["codex:project:oldC", "codex:project:C", "codex:project:A"]),
                ["/pinned", "/example/a"],
            ),
        ] {
            prefs.execute("UPDATE settings SET value=? WHERE scope='target' AND key='unified-sidebar-pinned-order-v1'",
                [order.to_string()])?;
            for thread in [None, Some(ANCHOR)] {
                let data = load(&db, Some(&prefs), thread)?;
                let pinned: Vec<_> = data
                    .projects
                    .iter()
                    .filter(|p| p.section_id == "pinned")
                    .map(|p| p.id.as_str())
                    .collect();
                assert_eq!(pinned, expected);
                assert_eq!(data.projects[2].section_id, "custom:x");
            }
        }
        prefs.execute(
            "UPDATE settings SET value='[]' WHERE key='pinned-project-ids'",
            [],
        )?;
        let data = load(&db, Some(&prefs), Some(ANCHOR))?;
        assert!(data.projects.iter().all(|p| p.section_id != "pinned"));
        Ok(())
    }

    #[test]
    fn a_legacy_global_pin_cannot_hide_a_newer_local_section() -> SqlResult<()> {
        let (db, prefs) = fixture()?;
        prefs.execute_batch(
            r#"PRAGMA query_only=OFF;
            DELETE FROM settings WHERE key='unified-sidebar-pinned-order-v1';
            INSERT INTO settings VALUES ('global','pinned-project-ids','["A","B","oldC"]');
            PRAGMA query_only=ON;"#,
        )?;
        let data = load(&db, Some(&prefs), None)?;
        assert_eq!(
            data.projects
                .iter()
                .filter(|p| p.section_id == "pinned")
                .count(),
            1
        );
        assert_eq!(
            data.projects
                .iter()
                .filter(|p| p.section_id == "custom:x")
                .count(),
            2
        );
        assert!(data.chats.is_empty());
        Ok(())
    }

    #[test]
    fn standalone_keeps_project_groups_while_switching_chat_owners() -> SqlResult<()> {
        let (db, prefs) = fixture()?;
        let second = "00000000-0000-4000-8000-000000000006";
        let original = load(&db, Some(&prefs), Some(ANCHOR))?;
        prefs.execute_batch("PRAGMA query_only=OFF;")?;
        prefs.execute(
            "INSERT INTO settings VALUES('target','desktop-last-route-v1',?)",
            [json!(format!("/local/{ANCHOR}")).to_string()],
        )?;
        assert_eq!(load(&db, Some(&prefs), None)?, original);
        prefs.execute(
            "UPDATE settings SET scope='other',value=? WHERE key='desktop-last-route-v1'",
            [json!(format!("/local/{second}")).to_string()],
        )?;
        let switched = load(&db, Some(&prefs), Some(ANCHOR))?;
        assert_eq!(switched.chats.len(), 1);
        assert_eq!(switched.chats[0].id, second);
        assert_eq!(&switched.projects[..3], &original.projects[..3]);
        Ok(())
    }

    #[test]
    fn conflicting_layouts_do_not_merge_and_stale_or_chat_only_sections_do_not_win() -> SqlResult<()>
    {
        let (db, prefs) = fixture()?;
        prefs.execute_batch("PRAGMA query_only=OFF;")?;
        for (key, conflict) in [
            ("codex:thread:test", false),
            ("codex:project:missing", false),
            ("codex:project:A", true),
        ] {
            let alternate =
                json!({"secondary":{"sections":[{"id":"y","name":"Other","itemKeys":[key]}]}});
            prefs.execute("UPDATE settings SET value=? WHERE scope='other' AND key='sidebar-custom-sections-v3'",
                [alternate.to_string()])?;
            let unknown = load(&db, Some(&prefs), None)?;
            assert!(unknown.chats.is_empty());
            assert_eq!(
                unknown.projects.iter().any(|p| p.section_id == "custom:x"),
                !conflict
            );
            assert!(!unknown.projects.iter().any(|p| p.section_id == "custom:y"));
            let known = load(&db, Some(&prefs), Some(ANCHOR))?;
            assert!(known.projects.iter().any(|p| p.section_id == "custom:x"));
            assert!(!known.projects.iter().any(|p| p.section_id == "custom:y"));
        }
        Ok(())
    }

    #[test]
    fn single_owner_and_verbatim_windows_roots() -> SqlResult<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(r"CREATE TABLE threads(id TEXT, name TEXT, cwd TEXT, updated_at_ms INTEGER,
            creator_account_id TEXT, creator_user_id TEXT, source TEXT, archived INTEGER);
            INSERT INTO threads VALUES
            ('00000000-0000-4000-8000-000000000001','First','\\?\D:\Demo\app\',1700000000123,'one','user','vscode',0),
            ('00000000-0000-4000-8000-000000000002','Next','d:/demo/APP',1700000000999,'one','user','cli',0),
            ('00000000-0000-4000-8000-000000000003','Hidden','D:/other',1700000001000,NULL,NULL,'cli',0);
            PRAGMA query_only=ON;")?;
        let data = load(&db, None, None)?;
        assert_eq!(data.chats.len(), 2);
        assert_eq!(data.chats[0].title, "Next");
        assert_eq!(data.chats[0].updated_at, 1700000000);
        assert_eq!(data.projects.len(), 1);
        assert_eq!(data.chats[0].project_id, data.chats[1].project_id);
        assert!(load(&db, None, Some("invalid"))?.waiting_for_workspace);
        Ok(())
    }

    #[test]
    fn legacy_schema_shows_known_project_directories_without_leaking_chats() -> SqlResult<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch("CREATE TABLE threads(id TEXT,title TEXT,cwd TEXT,updated_at INTEGER,source TEXT,archived INTEGER);
            INSERT INTO threads VALUES
            ('00000000-0000-4000-8000-000000000001','Kept','/demo/app',1650000000,'cli',0),
            ('00000000-0000-4000-8000-000000000002','Skip','/child',1650000001,'subagent',0);
            PRAGMA query_only=ON;")?;
        let prefs = Connection::open_in_memory()?;
        prefs.execute_batch(r#"CREATE TABLE settings(key TEXT,value TEXT);
            INSERT INTO settings VALUES ('local-projects','{"key":{"name":"Legacy","rootPaths":["/demo"]}}'),
              ('sidebar-width','280.5');
            PRAGMA query_only=ON;"#)?;
        let data = load(&db, Some(&prefs), None)?;
        assert!(data.waiting_for_workspace && data.chats.is_empty());
        assert_eq!(data.projects[0].name, "Legacy");
        assert_eq!(data.projects[0].id, "/demo");
        assert_eq!(width(&prefs, || panic!("no account needed"))?, Some(280.5));
        Ok(())
    }

    #[test]
    fn absolute_paths_and_deep_link_validation() {
        assert_eq!(
            folder(r"\\?\UNC\host\share\test\..\folder").as_deref(),
            Some(r"\\host\share\folder")
        );
        assert_eq!(
            folder(r"\\?\D:\Test\.\dir\..\").as_deref(),
            Some(r"D:\Test")
        );
        assert_eq!(folder("/demo/../work/x/").as_deref(), Some("/work/x"));
        assert_eq!(folder("/").as_deref(), Some("/"));
        assert!(folder("relative").is_none());
        assert!(folder(r"D:relative").is_none());
        assert!(folder(r"\\.\device\file").is_none());
        assert!(valid_id("00000000-0000-0000-0000-000000000000").is_none());
        assert!(valid_id(&format!("{ANCHOR}?redirect=invalid")).is_none());
    }
}
