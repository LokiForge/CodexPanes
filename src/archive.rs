//! Archive via the installed desktop client's app-server. The pane never
//! edits the index, moves session files, or sends a new turn.
use crate::catalog;
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Read, Write},
    path::Path,
    process::{Child, Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

pub const UNAVAILABLE: &str = "未找到可用的 Codex 归档服务，请检查桌面客户端。";
const FAILED: &str = "Codex 拒绝了归档请求，请在原生客户端中核对会话。";
const BUSY: &str = "客户端仍在占用该会话或子会话，请在原生窗口中归档。";
const UNCERTAIN: &str = "没有收到归档结果，请刷新列表核对。";
const TIMEOUT: Duration = Duration::from_secs(15);
const RELEASE_WAIT: Duration = Duration::from_secs(70);

#[derive(Debug, PartialEq)]
enum Failure {
    Writer(uuid::Uuid),
    Report(String),
}
impl From<&str> for Failure {
    fn from(s: &str) -> Self {
        Self::Report(s.into())
    }
}
type Result<T> = std::result::Result<T, Failure>;

// Never expose a raw server error: it can include private paths or titles.
fn rejection(error: &Value) -> Failure {
    let code = error["code"].as_i64();
    let reason = error["message"].as_str().unwrap_or("").to_ascii_lowercase();
    if code == Some(-32600) {
        if let Some(id) = reason
            .strip_prefix("thread ")
            .and_then(|s| s.strip_suffix(" already has an active writer"))
            .and_then(|s| uuid::Uuid::parse_str(s).ok())
        {
            return Failure::Writer(id);
        }
    }
    let message = if reason.contains("writer") || reason.contains("sharing violation") {
        BUSY
    } else if reason.contains("not found")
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
        "会话索引暂时被占用，请稍后重试。"
    } else if code == Some(-32601) || reason.contains("unsupported") {
        "当前 Codex 版本不支持此归档操作，请更新客户端。"
    } else if reason.contains("metadata") || reason.contains("restore moved") {
        "会话索引与文件可能不同步，请先在原生客户端核对。"
    } else {
        FAILED
    };
    match code {
        Some(code) => Failure::Report(format!("{message}（{code}）")),
        None => message.into(),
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

fn start(bundled: &Path, home: &Path) -> Result<Child> {
    if !bundled.is_absolute() || !home.is_absolute() {
        return Err(UNAVAILABLE.into());
    }
    #[cfg(windows)]
    let copy = desktop_copy(bundled);
    #[cfg(windows)]
    let bundled = copy.as_ref().map_or(bundled, |(p, _)| p.as_path());
    let mut cmd = Command::new(bundled);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    cmd.args(["app-server", "--stdio"])
        .current_dir(home)
        .env("CODEX_HOME", home)
        .env_remove("CODEX_THREAD_ID")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| UNAVAILABLE.into())
}

fn send(out: &mut impl Write, message: Value) -> Result<()> {
    writeln!(out, "{message}")
        .and_then(|_| out.flush())
        .map_err(|_| UNCERTAIN.into())
}

fn reply(reader: &mut impl BufRead, id: u64) -> Result<Value> {
    // Ignore unsolicited notifications. Bound the size of any one line;
    // never put protocol data or private error details into the panel.
    const MAX: u64 = 1024 * 1024;
    let mut line = Vec::new();
    loop {
        line.clear();
        if reader.take(MAX).read_until(b'\n', &mut line).is_err() || line.last() != Some(&b'\n') {
            return Err(UNCERTAIN.into());
        }
        let mut response: Value = serde_json::from_slice(&line).map_err(|_| UNCERTAIN)?;
        if response["id"].as_u64() != Some(id) || response.get("method").is_some() {
            continue;
        }
        if let Some(error) = response.get("error") {
            return Err(rejection(error));
        }
        if !response["result"].is_object() {
            return Err(UNCERTAIN.into());
        }
        return Ok(response["result"].take());
    }
}

fn request(
    input: &mut impl BufRead,
    output: &mut impl Write,
    home: &Path,
    target: &catalog::Chat,
) -> Result<()> {
    send(
        output,
        json!({"id":1,"method":"initialize","params":{"clientInfo":{
            "name":"codex_panes","title":"Codex Panes","version":env!("CARGO_PKG_VERSION")
        }}}),
    )?;
    let init = reply(input, 1).map_err(|_| UNAVAILABLE)?;
    if let Some(actual) = init["codexHome"].as_str() {
        if Path::new(actual).canonicalize().map_err(|_| UNAVAILABLE)?
            != home.canonicalize().map_err(|_| UNAVAILABLE)?
        {
            return Err(UNAVAILABLE.into());
        }
    }
    send(output, json!({"method":"initialized","params":{}}))?;
    catalog::archive_ready(target)?;
    send(
        output,
        json!({"id":2,"method":"thread/archive","params":{"threadId":target.id}}),
    )?;
    reply(input, 2)?;
    Ok(())
}

// Do one attempt on a worker thread. A blocked pipe must
// not stall the UI or leave an app-server process running indefinitely.
fn attempt(cli: &Path, target: catalog::Chat) -> Result<()> {
    let home = catalog::home().ok_or(UNAVAILABLE)?;
    let mut child = start(cli, &home)?;
    let mut output = child.stdin.take().expect("piped stdin");
    let mut input = BufReader::new(child.stdout.take().expect("piped stdout"));
    let (tx, rx) = mpsc::channel();
    let id = target.id.clone();
    std::thread::spawn(move || {
        let result = request(&mut input, &mut output, &home, &target);
        drop(output);
        let _ = tx.send(result);
        let _ = std::io::copy(&mut input, &mut std::io::sink());
    });
    let result = rx.recv_timeout(TIMEOUT).unwrap_or(Err(UNCERTAIN.into()));
    let until = Instant::now() + Duration::from_millis(1200);
    while !matches!(child.try_wait(), Ok(Some(_))) {
        if Instant::now() >= until {
            let _ = child.kill();
            let _ = child.wait();
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    // A lost acknowledgement is not a reason to send a second mutation.
    if result.is_err() && catalog::archived(&id) == Some(true) {
        Ok(())
    } else {
        result
    }
}

pub fn run(
    cli: &Path,
    target: catalog::Chat,
    waiting: impl FnOnce(),
) -> std::result::Result<(), String> {
    let writer = match attempt(cli, target.clone()) {
        Ok(()) => return Ok(()),
        Err(Failure::Report(reason)) => return Err(reason),
        Err(Failure::Writer(id)) => id,
    };
    // Only a positive, pre-write conflict is safe to retry. Wait for Codex to
    // release its own marker. Never unlock, remove or edit a writer's files.
    let marker = catalog::home()
        .ok_or(UNAVAILABLE)?
        .join("thread-writer-locks")
        .join(format!("{writer}.lock"));
    let deadline = Instant::now() + RELEASE_WAIT;
    waiting();
    loop {
        std::thread::sleep(Duration::from_millis(500));
        if catalog::archived(&target.id) == Some(true) {
            return Ok(());
        }
        if !marker.try_exists().map_err(|_| BUSY)? {
            break;
        }
        if Instant::now() >= deadline {
            return Err(BUSY.into());
        }
    }
    // request() checks the same catalog entry, workspace and child activity
    // again immediately before dispatch. Never replay an uncertain response.
    attempt(cli, target).map_err(|e| match e {
        Failure::Writer(_) => BUSY.into(),
        Failure::Report(reason) => reason,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_matching_replies_complete_an_archive() {
        let text = concat!(
            "{\"id\":1,\"result\":{}}\n",
            "{\"method\":\"thread/archived\",\"params\":{}}\n",
            "{\"id\":2,\"method\":\"server/request\"}\n",
            "{\"id\":2,\"result\":{}}\n"
        );
        assert_eq!(reply(&mut text.as_bytes(), 2), Ok(json!({})));
        assert_eq!(
            reply(&mut &b"{\"id\":2,\"error\":{}}\n"[..], 2),
            Err(FAILED.into())
        );
        assert_eq!(
            reply(&mut &b"{\"id\":2,\"result\":{}}"[..], 2),
            Err(UNCERTAIN.into())
        );
        assert_eq!(
            reply(&mut &b"{\"id\":2,\"result\":null}\n"[..], 2),
            Err(UNCERTAIN.into())
        );
    }
    #[test]
    fn only_explicit_writer_conflicts_are_retryable() {
        let id = "00000000-0000-4000-8000-000000000001";
        let msg = format!("thread {id} already has an active writer");
        assert!(matches!(
            rejection(&json!({"code":-32600,"message":msg})),
            Failure::Writer(_)
        ));
        assert!(matches!(
            rejection(&json!({"code":-32603,"message":msg})),
            Failure::Report(_)
        ));
        assert!(matches!(
            rejection(
                &json!({"code":-32600,"message":"thread ../invalid already has an active writer"})
            ),
            Failure::Report(_)
        ));
        let Failure::Report(s) =
            rejection(&json!({"code":-32600,"message":"no rollout found /private/path"}))
        else {
            panic!()
        };
        assert!(s.contains("未找到") && s.contains("-32600") && !s.contains("private"));
    }
}
