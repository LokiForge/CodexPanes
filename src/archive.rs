//! Send exactly one UUID to the Codex client's native archive command.
//! The client chooses its server and manages the session, including its
//! descendants. The pane never edits the index, lock files or session logs.
use crate::catalog;
use std::{
    io::Read,
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

pub const UNAVAILABLE: &str = "未找到可用的 Codex 归档服务，请检查桌面客户端。";
const FAILED: &str = "Codex 未能归档这条会话。请在原生客户端中归档。";
const UNCERTAIN: &str = "未能确认归档结果，请刷新列表核对。";
const TIMEOUT: Duration = Duration::from_secs(12);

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
        "原生服务拒绝归档，请在持有这条会话的客户端中操作。"
    } else {
        FAILED
    }
}

pub fn run(bundled: &Path, target: catalog::Chat) -> Result<(), String> {
    let home = catalog::home().ok_or(UNAVAILABLE)?;
    #[cfg(windows)]
    let copy = desktop_copy(bundled);
    #[cfg(windows)]
    let bundled = copy.as_ref().map_or(bundled, |(p, _)| p.as_path());
    let mut cmd = command(bundled, &home, &target.id)?;
    catalog::archive_ready(&target)?;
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
    // A lost acknowledgement is never a reason for another mutation.
    let archived = catalog::archived(&target.id);
    if archived == Some(true) {
        return Ok(());
    }
    if status.is_none_or(|s| s.success()) {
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
