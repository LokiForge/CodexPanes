//! Send exactly one UUID to the Codex client's native archive command.
//! The client chooses its server and manages the session, including its
//! descendants. Codex moves the session files. If its old writer resets a
//! path, we can correct only the stale pointer to a verified moved file.
mod locks;
use crate::catalog;
use crate::catalog::archive_paths::{Location, Original};
use std::{
    collections::{HashMap, HashSet},
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use uuid::Uuid;

pub const UNAVAILABLE: &str = "未找到可用的 Codex 归档服务，请检查桌面客户端。";
const FAILED: &str = "Codex 未能归档这条会话。请在原生客户端中归档。";
const UNCERTAIN: &str = "未能确认归档结果，请刷新列表核对。";
const RECOVERY: &str = "部分写锁未能恢复。已保留备份，未覆盖新锁，请核对归档结果。";
const TIMEOUT: Duration = Duration::from_secs(12);

// A still-open writer may reset rollout_path after the native CLI exits.
// Recheck while the old writer is live, without replaying an archive.
#[derive(Clone, Default)]
pub struct ArchiveChecks(Arc<Mutex<HashMap<Uuid, Watch>>>);

struct Watch {
    backup: PathBuf,
    at: Option<i64>,
    original: Option<Original>,
}

impl ArchiveChecks {
    #[cfg(windows)]
    pub fn safe_to_restart(&self) -> bool {
        self.0.try_lock().is_ok_and(|items| items.is_empty())
    }

    pub fn pending(&self) -> bool {
        self.0.try_lock().is_ok_and(|items| !items.is_empty())
    }

    pub fn changed_path(&self) -> bool {
        let Ok(mut checks) = self.0.lock() else {
            return false;
        };
        if checks.is_empty() {
            return false;
        }
        let Some(paths) = catalog::archived_paths(checks.keys().copied()) else {
            return false;
        };
        Self::review(&mut checks, &paths)
    }

    fn review(checks: &mut HashMap<Uuid, Watch>, paths: &HashMap<Uuid, Location>) -> bool {
        let mut changed = false;
        checks.retain(|id, watch| {
            let Some(location) = paths.get(id) else {
                return false;
            };
            if location.at != watch.at {
                return false;
            }
            if location
                .path
                .parent()
                .and_then(Path::file_name)
                .is_none_or(|p| p != "archived_sessions")
                && watch
                    .original
                    .as_ref()
                    .and_then(|item| item.correct(location))
                    .is_none()
            {
                changed = true;
                return false;
            }
            // Stop watching when the original writer releases its old marker.
            // Never acquire a lock on the live thread's path.
            std::fs::File::open(&watch.backup).is_ok_and(|f| {
                matches!(f.try_lock_shared(), Err(std::fs::TryLockError::WouldBlock))
            })
        });
        changed
    }
}

#[cfg(windows)]
fn desktop_copy(bundled: &Path) -> Option<(std::path::PathBuf, std::fs::File)> {
    use std::{fs::File, os::windows::fs::OpenOptionsExt};
    // WindowsApps resources may be readable but not directly executable.
    // Only use a desktop-installed copy byte-identical to this host's CLI.
    // Keep it open against replacement through CreateProcess. Never use PATH.
    let root = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
        .join("OpenAI")
        .join("Codex")
        .join("bin");
    if !root.is_absolute() {
        return None;
    }
    let size = bundled.metadata().ok()?.len();
    let mut a = vec![0u8; 256 * 1024];
    let mut b = vec![0u8; a.len()];
    'candidate: for entry in root.read_dir().ok()?.flatten() {
        if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let path = entry.path().join("codex.exe");
        let Ok(meta) = path.symlink_metadata() else {
            continue;
        };
        if !meta.is_file() || meta.len() != size || size == 0 {
            continue;
        }
        let Ok(mut copy) = File::options().read(true).share_mode(1).open(&path) else {
            continue;
        };
        let mut original = File::open(bundled).ok()?;
        let mut remaining = size;
        while remaining > 0 {
            let n = remaining.min(a.len() as u64) as usize;
            original.read_exact(&mut a[..n]).ok()?;
            if copy.read_exact(&mut b[..n]).is_err() || a[..n] != b[..n] {
                continue 'candidate;
            }
            remaining -= n as u64;
        }
        return Some((path, copy));
    }
    None
}

fn command(cli: &Path, home: &Path, id: &str) -> Result<Command, &'static str> {
    // The CLI also accepts a session name. Never let this integration select
    // by title, partial ID, user-supplied option, or the current thread.
    if !cli.is_absolute() || !home.is_absolute() {
        return Err(UNAVAILABLE);
    }
    let uuid = uuid::Uuid::parse_str(id).map_err(|_| FAILED)?;
    if uuid.is_nil() || uuid.to_string() != id {
        return Err(FAILED);
    }
    let mut cmd = Command::new(cli);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    cmd.arg("archive")
        .arg(id)
        .current_dir(home)
        .env("CODEX_HOME", home)
        .env_remove("CODEX_THREAD_ID")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    Ok(cmd)
}

// Do not echo raw CLI output, which can include private titles or paths.
fn explain(bytes: &[u8]) -> &'static str {
    let reason = String::from_utf8_lossy(bytes).to_ascii_lowercase();
    if reason.contains("not found")
        || reason.contains("no rollout")
        || reason.contains("no such file")
    {
        "未找到该会话的本地记录，请刷新列表。"
    } else if reason.contains("permission denied")
        || reason.contains("access is denied")
        || reason.contains("os error 5)")
    {
        "Codex 无法访问会话文件，请检查目录权限。"
    } else if reason.contains("database is locked") || reason.contains("database is busy") {
        "Codex 无法更新会话索引，归档未完成。"
    } else if reason.contains("unrecognized subcommand") || reason.contains("unsupported") {
        "当前 Codex 版本不支持此归档操作，请更新客户端。"
    } else if reason.contains("active writer") || reason.contains("live local writer") {
        "归档期间出现写入冲突，原生服务拒绝了请求。"
    } else {
        FAILED
    }
}

pub fn run(bundled: &Path, target: catalog::Chat, checks: &ArchiveChecks) -> Result<(), String> {
    let home = catalog::home().ok_or(UNAVAILABLE)?;
    #[cfg(windows)]
    let copy = desktop_copy(bundled);
    #[cfg(windows)]
    let bundled = copy.as_ref().map_or(bundled, |(p, _)| p.as_path());
    let cmd = command(bundled, &home, &target.id)?;
    let ids = catalog::archive_targets(&target)?;
    let mut originals = catalog::archive_paths::capture(&home, &ids);
    let mut parked = locks::Parked::default();
    if parked.prepare(&home, &ids).is_err() {
        return Err(if parked.finish(&Default::default()) {
            "无法备份会话写锁，未提交归档。"
        } else {
            RECOVERY
        }
        .into());
    }
    let result = submit(cmd);
    // Never re-submit a mutation after an uncertain result. Only keep a
    // marker parked when its own thread is confirmed archived.
    let locations = catalog::archived_paths(ids.iter().copied()).unwrap_or_default();
    let mut confirmed = locations.keys().copied().collect::<HashSet<_>>();
    // If the parent did not archive, an archived descendant may simply
    // predate this request. Roll back every move in that case.
    if !confirmed.contains(&ids[0]) {
        confirmed.clear();
    } else if let Ok(mut watching) = checks.0.lock() {
        for (id, backup) in parked.backups() {
            if let Some(location) = locations.get(&id) {
                watching.insert(
                    id,
                    Watch {
                        backup,
                        at: location.at,
                        original: originals.remove(&id),
                    },
                );
            }
        }
    }
    if !parked.finish(&confirmed) {
        return Err(RECOVERY.into());
    }
    if confirmed.is_empty() {
        result?;
        return Err(UNCERTAIN.into());
    }
    if checks.changed_path() {
        return Err("已归档，但无法核实记录文件的位置，可能无法取消归档。".into());
    }
    if confirmed.len() != ids.len() {
        return Err("主会话已归档，部分子会话未确认归档。".into());
    }
    Ok(())
}

fn submit(mut cmd: Command) -> Result<(), String> {
    let mut child = cmd.spawn().map_err(|_| UNAVAILABLE)?;
    let mut stderr = child.stderr.take().expect("piped stderr");
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut line = Vec::new();
        let _ = stderr.by_ref().take(16384).read_to_end(&mut line);
        let _ = tx.send(explain(&line));
        let _ = std::io::copy(&mut stderr, &mut std::io::sink());
    });
    let until = Instant::now() + TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(done)) => break Some(done),
            Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    if status.is_some_and(|s| s.success()) {
        return Ok(());
    }
    if status.is_none() {
        return Err(UNCERTAIN.into());
    }
    let reason = rx
        .recv_timeout(Duration::from_millis(150))
        .unwrap_or(FAILED);
    if reason == FAILED {
        if let Some(code) = status.and_then(|s| s.code()) {
            return Err(format!("Codex 归档失败（退出码 {code}），会话已保留。"));
        }
    }
    Err(reason.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warns_once_if_a_late_write_reset_the_archived_path() {
        let home = tempfile::tempdir().unwrap();
        let backup = home.path().join("marker.bak");
        let writer = std::fs::File::create(&backup).unwrap();
        writer.try_lock().unwrap();
        let id = Uuid::from_u128(123);
        let watch = || Watch {
            backup: backup.clone(),
            at: Some(123),
            original: None,
        };
        let mut checks = HashMap::from([(id, watch())]);
        let mut paths = HashMap::from([(
            id,
            Location {
                path: PathBuf::from("home/archived_sessions/log.jsonl"),
                at: Some(123),
            },
        )]);
        assert!(!ArchiveChecks::review(&mut checks, &paths));
        assert!(checks.contains_key(&id));
        paths.get_mut(&id).unwrap().path = PathBuf::from("home/sessions/2027/01/01/log.jsonl");
        assert!(ArchiveChecks::review(&mut checks, &paths));
        assert!(!ArchiveChecks::review(&mut checks, &paths));
        checks.insert(id, watch());
        paths.get_mut(&id).unwrap().at = Some(124);
        assert!(!ArchiveChecks::review(&mut checks, &paths));
        assert!(checks.is_empty());
        checks.insert(id, watch());
        assert!(!ArchiveChecks::review(&mut checks, &HashMap::new()));
        assert!(checks.is_empty());
    }

    #[test]
    fn one_native_command_targets_only_the_selected_uuid() {
        let home = std::env::current_dir().unwrap();
        let exe = home.join("codex");
        let id = "00000000-0000-4000-8000-000000000001";
        let cmd = command(&exe, &home, id).unwrap();
        assert_eq!(cmd.get_args().collect::<Vec<_>>(), ["archive", id]);
        for invalid in [
            "",
            "--help",
            "a name",
            "00000000-0000-0000-0000-000000000000",
            "../escape",
            "00000000-0000-4000-8000-000000000001?query",
        ] {
            assert!(command(&exe, &home, invalid).is_err());
        }
    }

    #[test]
    fn failed_native_command_does_not_leak_output_or_guess_busy() {
        assert_eq!(explain(b"failed to archive session"), FAILED);
        assert!(!explain(b"no rollout found: /private/path").contains("private"));
        assert!(explain(b"thread xxx already has an active writer").contains("原生"));
    }
}
