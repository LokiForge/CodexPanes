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
const FAILED: &str = "归档未成功，可能有任务正在使用这条会话。请稍后重试。";
const UNCERTAIN: &str = "没有收到归档结果，请刷新列表核对。";
const TIMEOUT: Duration = Duration::from_secs(15);
type Result<T> = std::result::Result<T, &'static str>;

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
        return Err(UNAVAILABLE);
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
        .map_err(|_| UNAVAILABLE)
}

fn send(out: &mut impl Write, message: Value) -> Result<()> {
    writeln!(out, "{message}")
        .and_then(|_| out.flush())
        .map_err(|_| UNCERTAIN)
}

fn reply(reader: &mut impl BufRead, id: u64) -> Result<Value> {
    // Ignore unsolicited notifications. Bound the size of any one line;
    // never put protocol data or private error details into the panel.
    const MAX: u64 = 1024 * 1024;
    let mut line = Vec::new();
    loop {
        line.clear();
        if reader.take(MAX).read_until(b'\n', &mut line).is_err() || line.last() != Some(&b'\n') {
            return Err(UNCERTAIN);
        }
        let mut response: Value = serde_json::from_slice(&line).map_err(|_| UNCERTAIN)?;
        if response["id"].as_u64() != Some(id) || response.get("method").is_some() {
            continue;
        }
        if response.get("error").is_some() {
            return Err(FAILED);
        }
        if !response["result"].is_object() {
            return Err(UNCERTAIN);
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
            return Err(UNAVAILABLE);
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

// Called once per confirmed click on a worker thread. A blocked pipe must
// not stall the UI or leave an app-server process running indefinitely.
pub fn run(cli: &Path, target: catalog::Chat) -> Result<()> {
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
    let result = rx.recv_timeout(TIMEOUT).unwrap_or(Err(UNCERTAIN));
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
            Err(FAILED)
        );
        assert_eq!(
            reply(&mut &b"{\"id\":2,\"result\":{}}"[..], 2),
            Err(UNCERTAIN)
        );
        assert_eq!(
            reply(&mut &b"{\"id\":2,\"result\":null}\n"[..], 2),
            Err(UNCERTAIN)
        );
    }
}
