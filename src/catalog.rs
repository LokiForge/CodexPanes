//! Local desktop metadata only. No credentials, rollout files or message bodies.
use rusqlite::{params_from_iter, Connection, OpenFlags, Result as SqlResult};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::env;
use std::path::{Path, PathBuf};
use std::time::Duration;
use uuid::Uuid;

pub mod activity;

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Catalog {
    pub projects: Vec<Project>,
    pub chats: Vec<Chat>,
    pub account_required: bool,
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

fn home() -> Option<PathBuf> {
    directory("CODEX_HOME").or_else(|| {
        directory(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(|p| p.join(".codex"))
    })
}

fn state_file(home: &Path) -> PathBuf {
    directory("CODEX_SQLITE_HOME")
        .unwrap_or_else(|| home.to_path_buf())
        .join("state_5.sqlite")
}

fn open(path: &Path, timeout_ms: u64) -> SqlResult<Connection> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.busy_timeout(Duration::from_millis(timeout_ms))?;
    Ok(db)
}

/// Check whether we can offer the most recent workspace to the user. Never
/// apply this thread anchor to a catalog query until the user selects it.
pub fn desktop_anchor() -> Option<String> {
    let home = home()?;
    let db = open(&state_file(&home), 500).ok()?;
    let prefs = open(&home.join(".codex-global-state.sqlite"), 500).ok()?;
    last_workspace(&db, &prefs).ok()?
}

fn last_workspace(db: &Connection, prefs: &Connection) -> SqlResult<Option<String>> {
    // Keep the statement open while reading the account's section metadata,
    // so both preferences come from one SQLite snapshot.
    if !columns(prefs, "settings")?.contains("scope") {
        return Ok(None);
    }
    let mut stmt = prefs
        .prepare("SELECT scope, value FROM settings WHERE key='desktop-last-route-v1' LIMIT 2")?;
    let mut rows = stmt.query([])?;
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

fn selected_thread(explicit_anchor: Option<&str>) -> Option<String> {
    explicit_anchor
        .map(str::to_owned)
        .or_else(|| env::var("CODEX_THREAD_ID").ok().filter(|id| !id.is_empty()))
}

pub fn read(all_local: bool, explicit_anchor: Option<&str>) -> Result<Catalog, String> {
    let home = home().ok_or("找不到 Codex 用户目录。")?;
    let db = open(&state_file(&home), 1000).map_err(|_| "无法打开本机索引，请先启动 Codex。")?;
    let prefs = open(&home.join(".codex-global-state.sqlite"), 500).ok();
    let thread = selected_thread(explicit_anchor);
    load(
        &db,
        prefs.as_ref(),
        thread.as_deref(),
        all_local && explicit_anchor.is_none(),
    )
    .map_err(|_| "无法读取 Codex 本机索引，请检查版本或稍后重试。".to_owned())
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
    let mut rows = stmt.query(params_from_iter(&args))?;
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

fn scoped_sections(prefs: &Connection, account: &str) -> SqlResult<Option<(String, Value)>> {
    let scope = scope_column(prefs)?;
    let mut stmt = prefs.prepare(&format!(
        "SELECT {scope}, value FROM settings WHERE key='sidebar-custom-sections-v3'"
    ))?;
    let mut rows = stmt.query([])?;
    let mut found = None;
    while let Some(row) = rows.next()? {
        let Ok(raw) = row.get::<_, String>(1) else {
            continue;
        };
        let Ok(json) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        if let Some(config) = json.get(account).filter(|v| v.is_object()) {
            if found.is_some() {
                return Ok(None);
            }
            found = Some((row.get(0)?, config.clone()));
        }
    }
    Ok(found)
}

pub fn sidebar_width(explicit_anchor: Option<&str>) -> Option<f64> {
    let home = home()?;
    let prefs = open(&home.join(".codex-global-state.sqlite"), 100).ok()?;
    width(&prefs, || {
        let thread = selected_thread(explicit_anchor)?;
        let current = valid_id(&thread)?;
        let db = open(&state_file(&home), 100).ok()?;
        let fields = columns(&db, "threads").ok()?;
        let [account, _] = owner(&db, &fields, Some(&current)).ok()??;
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

fn sidebar(prefs: &Connection, account: Option<&str>) -> SqlResult<Value> {
    let scope = scope_column(prefs)?;
    let current = match account {
        Some(id) => scoped_sections(prefs, id)?,
        None => None,
    };
    let mut stmt = prefs.prepare(&format!(
        "SELECT key, value FROM settings WHERE
         ({scope}='global' AND key IN ('projectless-thread-ids','thread-project-assignments',
           'app-server-project-id-by-legacy-project-id-by-host','local-projects',
           'pinned-project-ids','project-order'))
         OR ({scope}=? AND key IN ('unified-sidebar-pinned-order-v1','unified-sidebar-project-order-v1'))"
    ))?;
    let mut rows = stmt.query([current.as_ref().map(|(scope, _)| scope.as_str())])?;
    let mut settings = serde_json::json!({});
    while let Some(row) = rows.next()? {
        let Ok(raw) = row.get::<_, String>(1) else {
            continue;
        };
        if let Ok(json) = serde_json::from_str::<Value>(&raw) {
            let key: String = row.get(0)?;
            settings[key] = json;
        }
    }
    if let Some((_, config)) = current {
        settings["custom"] = config;
    }
    Ok(settings)
}

// Build SQL only from known column names, so older local indexes do not need
// a migration. Missing account columns still require explicit all-local access.
struct Thread {
    chat: Chat,
    cwd: String,
}

fn threads(
    db: &Connection,
    fields: &HashSet<String>,
    owner: Option<&Owner>,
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
    let mut filters = Vec::<String>::new();
    if owner.is_some() {
        filters.push("t.creator_account_id=? AND t.creator_user_id=?".into());
    }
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
        "SELECT t.id, coalesce({},''), {project}, {cwd}, coalesce({},0) AS activity, {rollout}
         FROM threads t WHERE {} ORDER BY activity DESC, {tie} t.id DESC",
        titles.join(","),
        times.join(","),
        filters.join(" AND ")
    );
    let mut stmt = db.prepare(&sql)?;
    let mut rows = stmt.query(params_from_iter(owner.into_iter().flatten()))?;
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
        results.push(Thread {
            chat: Chat {
                history_id: activity::history_id(&id, row.get_ref(5)?.as_str().ok()),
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

fn path_key(path: &str) -> String {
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

    fn read(
        db: &Connection,
        settings: &Value,
        threads: &[Thread],
        unassigned: &HashSet<&str>,
    ) -> SqlResult<Self> {
        let mut result = Self::default();
        let project = columns(db, "projects")?;
        let root = columns(db, "project_roots")?;
        if project.contains("id")
            && project.contains("name")
            && root.contains("project_id")
            && root.contains("path")
        {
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
            if result.projects.is_empty() {
                // Derive folders only from the validated, owner-filtered set.
                for row in threads {
                    if !unassigned.contains(row.chat.id.as_str()) {
                        result.add(&row.cwd, "", &row.cwd);
                    }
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
        Ok(result)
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
        let pins = &settings["unified-sidebar-pinned-order-v1"];
        let pinned: Vec<_> = if pins.is_array() {
            project_keys(pins).collect()
        } else {
            strings(&settings["pinned-project-ids"]).collect()
        };
        for index in pinned.into_iter().filter_map(show_index) {
            show(index, "pinned", "已置顶");
        }
        let sections = custom["sections"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(&[]);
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

fn load(
    db: &Connection,
    prefs: Option<&Connection>,
    thread: Option<&str>,
    all_local: bool,
) -> SqlResult<Catalog> {
    let fields = columns(db, "threads")?;
    if !fields.contains("id") {
        return Err(rusqlite::Error::InvalidQuery);
    }
    let identity = if all_local {
        None
    } else {
        let Some(pair) = owner(db, &fields, thread)? else {
            return Ok(Catalog {
                account_required: true,
                ..Catalog::default()
            });
        };
        Some(pair)
    };
    let account = identity.as_ref().map(|pair| pair[0].as_str());
    let settings = prefs
        .and_then(|db| sidebar(db, account).ok())
        .unwrap_or_default();
    let unassigned: HashSet<_> = strings(&settings["projectless-thread-ids"]).collect();
    let threads = threads(db, &fields, identity.as_ref())?;
    let index = Projects::read(db, &settings, &threads, &unassigned)?;
    let mut projects = index.ordered(&settings);
    let mut chats = Vec::with_capacity(threads.len());
    for thread in threads {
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
    if chats.iter().any(|chat| chat.project_id.is_empty()) {
        projects.push(Project {
            name: "无项目".into(),
            ..Project::default()
        });
    }
    Ok(Catalog {
        projects,
        chats,
        account_required: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ANCHOR: &str = "00000000-0000-4000-8000-000000000001";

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
    fn desktop_route_selects_only_the_matching_workspace() -> SqlResult<()> {
        let (db, _) = fixture()?;
        let route = format!("/local/{ANCHOR}");
        for saved in [json!(route), json!({"route": route, "row": 4})] {
            let prefs = routes(&[("target", saved)])?;
            let id = last_workspace(&db, &prefs)?;
            assert_eq!(id.as_deref(), Some(ANCHOR));
            let data = load(&db, Some(&prefs), id.as_deref(), false)?;
            assert!(!data.account_required);
            assert_eq!(data.chats.len(), 5);
        }
        Ok(())
    }

    #[test]
    fn ambiguous_or_unverified_routes_never_choose_an_account() -> SqlResult<()> {
        let (db, prefs) = fixture()?;
        assert!(last_workspace(&db, &prefs)?.is_none());
        let route = json!(format!("/local/{ANCHOR}"));
        let duplicate = routes(&[("target", route.clone()), ("other", route.clone())])?;
        assert!(last_workspace(&db, &duplicate)?.is_none());
        let mismatch = routes(&[("other", route)])?;
        assert!(last_workspace(&db, &mismatch)?.is_none());
        for saved in [
            json!(format!("/local/{ANCHOR}?extra")),
            json!(format!("/cloud/{ANCHOR}")),
            json!({"nested":{"route":format!("/local/{ANCHOR}")}}),
            json!("/local/00000000-0000-4000-8000-000000000007"), // incomplete owner
            json!("/local/00000000-0000-4000-8000-000000000099"), // missing thread
            json!("/local/not-an-id"),
            Value::Null,
        ] {
            assert!(last_workspace(&db, &routes(&[("target", saved)])?)?.is_none());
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
        assert!(last_workspace(&db, &prefs)?.is_none());
        assert!(owner(&db, &columns(&db, "threads")?, Some(""))?.is_none());
        Ok(())
    }

    #[test]
    fn native_projects_and_owner_scoped_chats() -> SqlResult<()> {
        let (db, prefs) = fixture()?;
        let data = load(&db, Some(&prefs), Some(ANCHOR), false)?;
        assert!(!data.account_required);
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
    fn ambiguous_ownership_requires_explicit_opt_in() -> SqlResult<()> {
        let (db, prefs) = fixture()?;
        for thread in [
            None,
            Some("not-an-id"),
            Some("00000000-0000-4000-8000-000000000007"),
        ] {
            let locked = load(&db, Some(&prefs), thread, false)?;
            assert!(
                locked.account_required && locked.chats.is_empty() && locked.projects.is_empty()
            );
        }
        let all = load(&db, Some(&prefs), None, true)?;
        assert_eq!(all.chats.len(), 8);
        assert!(!all
            .projects
            .iter()
            .any(|p| p.section_id.starts_with("custom:")));
        assert_eq!(width(&prefs, || None)?, None);
        assert_eq!(width(&prefs, || Some("primary".into()))?, Some(342.25));
        assert_eq!(width(&prefs, || Some("secondary".into()))?, Some(513.0));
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
        let data = load(&db, None, None, false)?;
        assert_eq!(data.chats.len(), 2);
        assert_eq!(data.chats[0].title, "Next");
        assert_eq!(data.chats[0].updated_at, 1700000000);
        assert_eq!(data.projects.len(), 1);
        assert_eq!(data.chats[0].project_id, data.chats[1].project_id);
        assert!(load(&db, None, Some("invalid"), false)?.account_required);
        Ok(())
    }

    #[test]
    fn legacy_schema_never_bypasses_consent() -> SqlResult<()> {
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
        assert!(load(&db, Some(&prefs), Some(ANCHOR), false)?.account_required);
        let data = load(&db, Some(&prefs), None, true)?;
        assert_eq!(data.chats.len(), 1);
        assert_eq!(data.projects[0].name, "Legacy");
        assert_eq!(data.chats[0].project_id, "/demo");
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
